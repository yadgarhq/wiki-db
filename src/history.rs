//! `ListWikiPageVersions` and `GetWikiPageVersion` (plan, Behaviour
//! "History").
//!
//! **GATED ON THE CURRENT PAGE, IN THE SAME STATEMENT.** Both reads put the
//! page's read predicate ([`Readable::push`], the one every W3 read uses) in
//! a subselect on `wiki_page` alone, and read the version rows only through
//! it. A version is therefore readable exactly when the page is, judged from
//! one snapshot: no second statement can see the page deleted or out of reach
//! after the first said yes. The subselect matters for a second reason: the
//! predicate names its columns unqualified, and `wiki_page_version` shares
//! some of those names.
//!
//! **ONE `NOT_FOUND` TEXT** ([`NOT_FOUND`]) for an unknown page, a deleted
//! page, a page out of reach, and a version the page never had, so a history
//! read is no existence oracle. It is the text `GetWikiPage` answers too.
//!
//! **THE META OF AN OLD VERSION** is the page's: the owner, project,
//! visibility and team never change after create, and neither does
//! `created_at`. `version`, `updated_by` and `updated_at` are the version
//! row's, so the current version reads exactly as `GetWikiPage` reads the
//! page.
//!
//! [`Readable::push`]: crate::sql::Readable::push

use sqlx::types::Json;
use sqlx::Row as _;
use tonic::Status;
use yadgar_dial::Deadline;

use crate::pb::yadgar::common::v1::Meta;
use crate::pb::yadgar::wiki::v1::*;
use crate::read::{page_size, NOT_FOUND};
use crate::rows::timestamp;
use crate::service::WikiDb;
use crate::sql::{fetch_all, fetch_optional, internal, no_nul, scope_of, Builder, Reach};

/// The page columns an old version's `Meta` takes from the page row.
const PAGE_META: &str = "id, project_id, owner_user_id, team_id, visibility, created_by, \
     (EXTRACT(EPOCH FROM created_at) * 1000000)::BIGINT AS created_us";

impl WikiDb {
    pub(crate) async fn list_versions(
        &self,
        req: ListWikiPageVersionsRequest,
        deadline: Deadline,
    ) -> Result<ListWikiPageVersionsResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("id", &req.id)?;
        let limit = page_size(req.page_size)?;
        let before = token(&req.page_token)?;
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;

        // The page row alone decides NOT_FOUND: no row is no readable page.
        // A row whose version columns are NULL is a readable page with no
        // version past the token, which is an empty page, not NOT_FOUND.
        let make = || {
            let mut query = Builder::new(
                "SELECT v.version, v.title, v.updated_by, v.content_bytes, v.created_us \
                 FROM (SELECT id FROM wiki_page WHERE id = ",
            );
            query.push_bind(req.id.clone());
            query.push(" AND ");
            readable.push(&mut query);
            query.push(
                ") p LEFT JOIN LATERAL (SELECT version, title, updated_by, content_bytes, \
                 (EXTRACT(EPOCH FROM created_at) * 1000000)::BIGINT AS created_us \
                 FROM wiki_page_version WHERE page_id = p.id",
            );
            if let Some(before) = before {
                query.push(" AND version < ");
                query.push_bind(before);
            }
            // Newest first, and one more than asked for, to learn whether a
            // next page exists.
            query.push(" ORDER BY version DESC LIMIT ");
            query.push_bind(i64::from(limit) + 1);
            query.push(") v ON true ORDER BY v.version DESC");
            query
        };
        let found = fetch_all(&self.pool, deadline, make).await?;
        if found.is_empty() {
            return Err(Status::not_found(NOT_FOUND));
        }
        let mut versions = Vec::with_capacity(found.len());
        for row in &found {
            let Some(version) = row.try_get::<Option<i64>, _>("version").map_err(internal)? else {
                continue;
            };
            let bytes: i32 = row.try_get("content_bytes").map_err(internal)?;
            versions.push(WikiPageVersionSummary {
                version: unsigned(version)?,
                title: row.try_get("title").map_err(internal)?,
                updated_by: row.try_get("updated_by").map_err(internal)?,
                created_at: Some(timestamp(row.try_get("created_us").map_err(internal)?)),
                content_bytes: u64::try_from(bytes)
                    .map_err(|_| Status::internal("storage error"))?,
            });
        }
        let more = versions.len() > limit as usize;
        versions.truncate(limit as usize);
        let next_page_token = match versions.last() {
            Some(last) if more => last.version.to_string(),
            _ => String::new(),
        };
        Ok(ListWikiPageVersionsResponse {
            versions,
            next_page_token,
        })
    }

    pub(crate) async fn get_version(
        &self,
        req: GetWikiPageVersionRequest,
        deadline: Deadline,
    ) -> Result<GetWikiPageVersionResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("id", &req.id)?;
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;
        // Version 0 and a version past BIGINT are versions no page has: the
        // same answer as any other, after every refusal a request can earn.
        let version = match i64::try_from(req.version) {
            Ok(v) if v >= 1 => v,
            _ => return Err(Status::not_found(NOT_FOUND)),
        };

        let make = || {
            let mut query = Builder::new(format!(
                "SELECT p.*, v.version, v.name, v.title, v.content, v.category, v.tags, \
                 v.links, v.updated_by, \
                 (EXTRACT(EPOCH FROM v.created_at) * 1000000)::BIGINT AS updated_us \
                 FROM (SELECT {PAGE_META} FROM wiki_page WHERE id = "
            ));
            query.push_bind(req.id.clone());
            query.push(" AND ");
            readable.push(&mut query);
            query.push(") p JOIN wiki_page_version v ON v.page_id = p.id AND v.version = ");
            query.push_bind(version);
            query
        };
        let row = fetch_optional(&self.pool, deadline, make)
            .await?
            .ok_or_else(|| Status::not_found(NOT_FOUND))?;
        Ok(GetWikiPageVersionResponse {
            page: Some(version_page(&row)?),
        })
    }
}

/// The page as it was at the row's version: the page's `Meta` with the
/// version row's `version`, `updated_by` and `updated_at`.
fn version_page(row: &sqlx::postgres::PgRow) -> Result<WikiPage, Status> {
    let tags: Json<Vec<String>> = row.try_get("tags").map_err(internal)?;
    let links: Json<Vec<String>> = row.try_get("links").map_err(internal)?;
    Ok(WikiPage {
        meta: Some(Meta {
            id: row.try_get("id").map_err(internal)?,
            version: unsigned(row.try_get("version").map_err(internal)?)?,
            project_id: row.try_get("project_id").map_err(internal)?,
            owner_user_id: row.try_get("owner_user_id").map_err(internal)?,
            team_id: row.try_get("team_id").map_err(internal)?,
            visibility: i32::from(row.try_get::<i16, _>("visibility").map_err(internal)?),
            created_by: row.try_get("created_by").map_err(internal)?,
            updated_by: row.try_get("updated_by").map_err(internal)?,
            created_at: Some(timestamp(row.try_get("created_us").map_err(internal)?)),
            updated_at: Some(timestamp(row.try_get("updated_us").map_err(internal)?)),
            // The read predicate filters `deleted_at IS NULL`.
            deleted_at: None,
            derived_from: Vec::new(),
        }),
        name: row.try_get("name").map_err(internal)?,
        title: row.try_get("title").map_err(internal)?,
        content: row.try_get("content").map_err(internal)?,
        category: row.try_get("category").map_err(internal)?,
        tags: tags.0,
        links: links.0,
    })
}

/// A stored version as the proto's `uint64`. The column's CHECK holds it at 1
/// or more.
fn unsigned(version: i64) -> Result<u64, Status> {
    u64::try_from(version).map_err(|_| Status::internal("storage error"))
}

/// The keyset token: the version the previous page ended on, in decimal, as
/// this module writes it. Empty is the first page. Anything else this module
/// never wrote is refused: `wiki.proto` states no refusal for it, and a token
/// read as "from the start" would repeat rows silently (errata #1232).
fn token(page_token: &str) -> Result<Option<i64>, Status> {
    if page_token.is_empty() {
        return Ok(None);
    }
    match page_token.parse::<i64>() {
        Ok(v) if v >= 1 && page_token.bytes().all(|b| b.is_ascii_digit()) => Ok(Some(v)),
        _ => Err(Status::invalid_argument(format!(
            "page_token {page_token:?} is not a token ListWikiPageVersions returned"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::token;

    #[test]
    fn a_token_is_a_positive_decimal_version() {
        assert_eq!(token("").ok(), Some(None));
        assert_eq!(token("1").ok(), Some(Some(1)));
        assert_eq!(token("42").ok(), Some(Some(42)));
        for bad in ["0", "-1", "+1", " 1", "x", "1.5", "99999999999999999999"] {
            let err = token(bad).unwrap_err();
            assert_eq!(err.code(), tonic::Code::InvalidArgument, "{bad:?}");
        }
    }
}
