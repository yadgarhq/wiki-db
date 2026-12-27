//! Every refusal `CreateWikiPage` makes, before a connection is taken. Ported
//! from memory-db's `src/write/validate.rs`; the page field bounds are in
//! [`crate::bounds`], shared with W4's update.
//!
//! **NOTHING HERE TOUCHES THE ENGINE.** A refusal that reached a statement
//! would answer whatever the engine said — a CHECK or a NUL byte surfaces as
//! `INTERNAL` — and would hold a pooled connection to say it. Each refusal is
//! `INVALID_ARGUMENT` naming the field (ADR-1621, `wiki.proto`).

use tonic::Status;

use crate::bounds::{self, width};
use crate::pb::yadgar::common::v1::{Idempotency, Meta, Scope, ScopeProjectClass, Visibility};
use crate::pb::yadgar::wiki::v1::WikiPage;
use crate::sql::no_nul;

/// The longest idempotency key, in characters (plan, Schema 3).
const MAX_KEY_CHARS: usize = 255; // ADR-0569-EXCEPTION(CB): the claim column's width, a contract bound.

/// What the insert writes, decided before the transaction.
pub struct Insert {
    pub visibility: Visibility,
    pub team_id: String,
    /// The UTF-8 length of `content`, the `content_bytes` column (D48).
    pub content_bytes: i32,
}

/// The caller's key, checked: at most 255 characters, no NUL. Empty is
/// allowed and records no claim.
pub fn key(idempotency: Option<&Idempotency>) -> Result<&str, Status> {
    let key = idempotency.map(|i| i.key.as_str()).unwrap_or("");
    if key.chars().count() > MAX_KEY_CHARS {
        return Err(Status::invalid_argument(format!(
            "idempotency.key is {} characters; at most {MAX_KEY_CHARS} are allowed",
            key.chars().count()
        )));
    }
    no_nul("idempotency.key", key)?;
    Ok(key)
}

/// A caller fingerprint as received (ADR-1051 rule 4), as task-db reads it.
/// EMPTY MEANS ABSENT: proto3 `bytes` has no presence bit. Present, it is
/// exactly 32 bytes or refused.
pub fn caller_fingerprint(bytes: &[u8]) -> Result<Option<[u8; 32]>, Status> {
    if bytes.is_empty() {
        return Ok(None);
    }
    <[u8; 32]>::try_from(bytes).map(Some).map_err(|_| {
        Status::invalid_argument(format!(
            "caller_fingerprint must be empty or exactly 32 bytes, not {}",
            bytes.len()
        ))
    })
}

/// Check a create and resolve what it stores.
pub fn create(scope: &Scope, page: &WikiPage) -> Result<Insert, Status> {
    let meta = page.meta.clone().unwrap_or_default();
    assigned_by_wiki_db(&meta)?;
    bounds::page(page)?;
    no_nul("page.meta.team_id", &meta.team_id)?;
    width("page.meta.team_id", &meta.team_id, 64)?;
    scope_widths(scope)?;
    let visibility = visibility(scope, meta.visibility)?;
    team_rule(scope, visibility, &meta.team_id)?;
    Ok(Insert {
        visibility,
        team_id: meta.team_id,
        // `bounds::content` holds it at 1,048,576 or less.
        content_bytes: i32::try_from(page.content.len())
            .map_err(|_| Status::invalid_argument("page.content is too long"))?,
    })
}

/// The `Meta` fields wiki-db assigns. `id`, `version` and the two timestamps
/// are IGNORED on input, as `CreateWikiPageRequest.page` says; every other
/// assigned field is refused when non-empty (ADR-1621).
fn assigned_by_wiki_db(meta: &Meta) -> Result<(), Status> {
    let refused = |field: &str| {
        Err(Status::invalid_argument(format!(
            "page.meta.{field} is assigned by wiki-db and must be empty on CreateWikiPage"
        )))
    };
    if !meta.project_id.is_empty() {
        return refused("project_id");
    }
    if !meta.owner_user_id.is_empty() {
        return refused("owner_user_id");
    }
    if !meta.created_by.is_empty() {
        return refused("created_by");
    }
    if !meta.updated_by.is_empty() {
        return refused("updated_by");
    }
    if meta.deleted_at.is_some() {
        return refused("deleted_at");
    }
    if !meta.derived_from.is_empty() {
        return refused("derived_from");
    }
    Ok(())
}

/// The scope strings every write stores or claims under, against their
/// columns' widths: an oversize value would otherwise reach the claim table
/// and answer `INTERNAL`. W4's update and delete run it too.
pub fn scope_widths(scope: &Scope) -> Result<(), Status> {
    width("scope.user_id", &scope.user_id, 64)?;
    width("scope.project_id", &scope.project_id, 255)
}

/// The visibility to store.
///
/// **UNSET IS NEVER STORED** (`VISIBILITY_UNSPECIFIED` is never persisted).
/// It resolves by the project's class alone (ADR-1818, ADR-1672): PROJECT in
/// an org project, PRIVATE in every other case — an owned project, no
/// project, `SCOPE_PROJECT_CLASS_UNSPECIFIED`, or a class number this build
/// does not know. Nothing reads `project_id` to decide it (ADR-1781).
///
/// An explicit PROJECT is stored as sent, with or without a project:
/// `wiki.proto` lists no refusal for it, and the read arm needs a project, so
/// with none the page reads as owner-only.
///
/// An explicit number outside the enum is refused rather than stored: a
/// reader would treat it as PRIVATE, which is not what the caller asked for.
/// memory-db refuses it the same way; `wiki.proto` does not list it yet
/// (errata #1232).
pub fn visibility(scope: &Scope, requested: i32) -> Result<Visibility, Status> {
    match Visibility::try_from(requested) {
        Ok(Visibility::Unspecified) => Ok(default_visibility(scope)),
        Ok(chosen) => Ok(chosen),
        Err(_) => Err(Status::invalid_argument(format!(
            "page.meta.visibility {requested} is not a Visibility"
        ))),
    }
}

/// ADR-1818's default. An org class with no project is still PRIVATE: the
/// class describes `project_id`, and there is none.
pub fn default_visibility(scope: &Scope) -> Visibility {
    let org = ScopeProjectClass::try_from(scope.project_class) == Ok(ScopeProjectClass::Org);
    if org && !scope.project_id.is_empty() {
        Visibility::Project
    } else {
        Visibility::Private
    }
}

/// TEAM needs a team the caller is in; every other visibility needs none.
fn team_rule(scope: &Scope, visibility: Visibility, team_id: &str) -> Result<(), Status> {
    match visibility {
        Visibility::Team if team_id.is_empty() => Err(Status::invalid_argument(
            "page.meta.team_id is required when page.meta.visibility is TEAM",
        )),
        Visibility::Team if !scope.team_ids.iter().any(|t| t == team_id) => {
            Err(Status::invalid_argument(format!(
                "page.meta.team_id {team_id} is not one of the caller's teams"
            )))
        }
        Visibility::Team => Ok(()),
        _ if !team_id.is_empty() => Err(Status::invalid_argument(format!(
            "page.meta.team_id must be empty unless page.meta.visibility is TEAM; \
             it is {team_id} with visibility {}",
            visibility.as_str_name()
        ))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
