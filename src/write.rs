//! `CreateWikiPage`. `UpdateWikiPage` and `DeleteWikiPage` are in `cas`.
//! Ported from memory-db's `src/write.rs`.
//!
//! One RPC is one transaction (D5), at READ COMMITTED (plan, "Transactions and
//! lock order"). Its statements run in the plan's order:
//!
//! 1. the D9 claim, taken with `yadgar-store`'s ADR-1620 unit on PostgreSQL
//!    (`idem::pg`): an `INSERT ... ON CONFLICT DO NOTHING` with no read before
//!    it, so a write and the record that it happened commit together or not
//!    at all. wiki-db copies none of the claim code (WO14);
//! 2. the page row, at version 1;
//! 3. version row 1, copied from the page row by `INSERT ... SELECT`, which
//!    sees this transaction's own insert. No `MAX(version)` read exists;
//! 4. from W9, the chunk rows of the new head version replace the page's old
//!    ones ([`replace_chunks`]; plan, "Transactions" 4). Same transaction, so a
//!    chunk row always carries its page's version, and a reader sees either
//!    the old version's rows or the new one's, never a mix.
//!
//! No plain read precedes a lock: the claim insert is the first statement
//! after `SET LOCAL lock_timeout`.

use prost::Message as _;
use sqlx::types::Json;
use sqlx::{Postgres, Transaction};
use tonic::Status;
use yadgar_dial::Deadline;
use yadgar_store::idem::pg::ClaimWithinError;
use yadgar_store::idem::{self, Claim, ClaimTable, Claimed, IdemError};

use crate::pb::yadgar::common::v1::{Meta, Scope};
use crate::pb::yadgar::wiki::v1::*;
use crate::rows::timestamp;
use crate::service::WikiDb;
use crate::sql::{engine, internal, retrying, scope_of, Failure};
use crate::txn;

/// `UpdateWikiPage` and `DeleteWikiPage` (W4).
mod cas;
pub mod mask;
mod payload;
#[cfg(test)]
mod tests;
pub mod validate;

use validate::Insert;

/// The claim table migration 3 creates.
pub(crate) const CLAIMS: &str = "wiki_write";
/// The `rpc` each write's claim records; another RPC reusing the key is
/// refused. ONE spelling each, because `LookupWrite` maps a `WriteRpc` onto the
/// same column the writes fill.
pub(crate) const CREATE_WIKI_PAGE: &str = "CreateWikiPage";
pub(crate) const UPDATE_WIKI_PAGE: &str = "UpdateWikiPage";
pub(crate) const DELETE_WIKI_PAGE: &str = "DeleteWikiPage";

impl WikiDb {
    pub(crate) async fn create(
        &self,
        req: CreateWikiPageRequest,
        deadline: Deadline,
    ) -> Result<CreateWikiPageResponse, Status> {
        let scope = scope_of(&req.scope)?;
        let page = req
            .page
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("page is required"))?;
        let key = validate::key(req.idempotency.as_ref())?;
        // VALIDATION RUNS BEFORE THE CLAIM LOOKUP. A same-key retry whose
        // scope changed in between (the caller left the team it names) is
        // therefore refused by the team rule, not replayed.
        let insert = validate::create(scope, page)?;
        let table = ClaimTable::new(CLAIMS).map_err(idem_error)?;
        let claim = Claim {
            project_id: &scope.project_id,
            user_id: &scope.user_id,
            key,
            rpc: CREATE_WIKI_PAGE,
            caller: None,
        };
        // ADR-1616: a deadlock retries the WHOLE transaction. The claim and the
        // rows share it, so a rolled-back attempt leaves no claim for the next
        // attempt to see as a replay, and each attempt mints its own id.
        retrying(deadline, || {
            self.create_once(scope, page, &insert, &table, &claim, deadline)
        })
        .await
    }

    async fn create_once(
        &self,
        scope: &Scope,
        page: &WikiPage,
        insert: &Insert,
        table: &ClaimTable,
        claim: &Claim<'_>,
        deadline: Deadline,
    ) -> Result<CreateWikiPageResponse, Failure> {
        let mut held = txn::acquire(&self.pool, deadline).await?;
        let ceiling = held.ceiling();
        let mut tx = held.begin_write(deadline).await?;
        // A REPLAY CAN WAIT TWICE: on another session's uncommitted claim, then
        // on the stored row. `claim_within` re-arms `lock_timeout` between the
        // two from what is left (ADR-1919 (3)).
        match idem::pg::claim_within(&mut tx, table, claim, &payload::create(page), || {
            deadline.bound(ceiling)
        })
        .await
        .map_err(claim_failure)?
        {
            Claimed::Fresh => {}
            Claimed::Replay(original) => {
                tx.rollback().await.map_err(engine)?;
                return Ok(
                    CreateWikiPageResponse::decode(original.as_slice()).map_err(|e| {
                        tracing::error!(error = %e, "wiki-db stored a claim it cannot decode");
                        Status::internal("storage error")
                    })?,
                );
            }
            Claimed::Differs => {
                return Err(Status::invalid_argument(idem::DIFFERENT_REQUEST).into())
            }
            Claimed::DifferentOperation => {
                return Err(Status::invalid_argument(idem::DIFFERENT_OPERATION).into())
            }
        }

        // UUIDv7: time-ordered, so the keyset on `id` is creation order (D42).
        let id = format!("yadgar:wiki:{}", uuid::Uuid::now_v7());
        let created = insert_page(&mut tx, &id, scope, page, insert).await?;
        insert_version(&mut tx, &id).await?;
        replace_chunks(&mut tx, &id, 1, &page.title, &page.content)
            .await
            .map_err(engine)?;
        let response = CreateWikiPageResponse {
            meta: Some(Meta {
                id,
                version: 1,
                project_id: scope.project_id.clone(),
                owner_user_id: scope.user_id.clone(),
                team_id: insert.team_id.clone(),
                visibility: insert.visibility as i32,
                created_by: scope.user_id.clone(),
                updated_by: scope.user_id.clone(),
                created_at: Some(timestamp(created)),
                updated_at: Some(timestamp(created)),
                deleted_at: None,
                derived_from: Vec::new(),
            }),
        };
        idem::pg::record(&mut tx, table, claim, &response.encode_to_vec())
            .await
            .map_err(idem_failure)?;
        tx.commit().await.map_err(engine)?;
        Ok(response)
    }
}

/// The page row, with what wiki-db assigns: version 1, and the owner and
/// author from `Scope`. Returns `created_at` in microseconds.
async fn insert_page(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    scope: &Scope,
    page: &WikiPage,
    insert: &Insert,
) -> Result<i64, Failure> {
    sqlx::query_scalar(
        "INSERT INTO wiki_page (id, version, project_id, owner_user_id, team_id, visibility,
                               created_by, updated_by, created_at, updated_at, name, title,
                               content, category, tags, links, content_bytes)
         VALUES ($1, 1, $2, $3, $4, $5, $3, $3, now(), now(), $6, $7, $8, $9, $10, $11, $12)
         RETURNING (EXTRACT(EPOCH FROM created_at) * 1000000)::BIGINT",
    )
    .bind(id)
    .bind(&scope.project_id)
    .bind(&scope.user_id)
    .bind(&insert.team_id)
    .bind(insert.visibility as i16)
    .bind(&page.name)
    .bind(&page.title)
    .bind(&page.content)
    .bind(&page.category)
    .bind(Json(&page.tags))
    .bind(Json(&page.links))
    .bind(insert.content_bytes)
    .fetch_one(&mut **tx)
    .await
    .map_err(engine)
}

/// The version row of the page's current version, copied from the page row as
/// this transaction left it (plan, "Transactions" 3): the full state of the
/// page AT that version (ADR-1668). Version 1 on create; on update, the
/// version the CAS just wrote, read under the row lock it took.
async fn insert_version(tx: &mut Transaction<'_, Postgres>, id: &str) -> Result<(), Failure> {
    sqlx::query(
        "INSERT INTO wiki_page_version (page_id, version, name, title, content, content_bytes,
                                       category, tags, links, updated_by, created_at)
         SELECT id, version, name, title, content, content_bytes, category, tags, links,
                updated_by, updated_at
         FROM wiki_page WHERE id = $1",
    )
    .bind(id)
    .execute(&mut **tx)
    .await
    .map_err(engine)?;
    Ok(())
}

/// The chunk rows of page `id` at `version` (plan, Design "Chunks and
/// search"): the page's old rows are deleted and the splitter's chunks of
/// `content` inserted, in the caller's transaction. Each row's `search_text`
/// is the title, the heading path and the chunk text, one per line, so a
/// title-only match finds the page; `text_sha256` is the engine's SHA-256 of
/// the text's UTF-8 bytes.
///
/// The caller holds the page row's lock (the CAS, the create's insert or the
/// backfill's `FOR UPDATE`), so no other writer replaces the rows between the
/// delete and the insert.
pub(crate) async fn replace_chunks(
    conn: &mut sqlx::PgConnection,
    id: &str,
    version: i64,
    title: &str,
    content: &str,
) -> Result<(), sqlx::Error> {
    let chunks = crate::chunk::split(content);
    let mut ordinals = Vec::with_capacity(chunks.len());
    let mut levels = Vec::with_capacity(chunks.len());
    let mut paths = Vec::with_capacity(chunks.len());
    let mut anchors = Vec::with_capacity(chunks.len());
    let mut texts = Vec::with_capacity(chunks.len());
    let mut searches = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        ordinals.push(chunk.ordinal as i32);
        levels.push(i16::from(chunk.heading_level));
        paths.push(Json(chunk.heading_path.clone()));
        searches.push(format!(
            "{title}\n{}\n{}",
            chunk.heading_path.join(" "),
            chunk.text
        ));
        anchors.push(chunk.anchor);
        texts.push(chunk.text);
    }
    sqlx::query("DELETE FROM wiki_page_chunk WHERE page_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO wiki_page_chunk (page_id, version, ordinal, heading_level, heading_path,
                                     anchor, text, text_sha256, search_text)
         SELECT $1, $2, t.ordinal, t.level, t.path, t.anchor, t.text,
                sha256(convert_to(t.text, 'UTF8')), t.search
         FROM UNNEST($3::int4[], $4::int2[], $5::jsonb[], $6::text[], $7::text[], $8::text[])
              AS t(ordinal, level, path, anchor, text, search)",
    )
    .bind(id)
    .bind(version)
    .bind(ordinals)
    .bind(levels)
    .bind(paths)
    .bind(anchors)
    .bind(texts)
    .bind(searches)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// An idempotency-unit error as a [`Failure`]: an engine error is classified
/// under ADR-1616, anything else is a status.
pub(crate) fn idem_failure(e: IdemError) -> Failure {
    match e {
        IdemError::Database(e) => engine(e),
        other => Failure::Status(idem_error(other)),
    }
}

/// A `claim_within` error as a [`Failure`] (ADR-1919 (3), yaadgaar 1526).
///
/// A deadline spent before the replay's second lock wait is the caller's
/// `DEADLINE_EXCEEDED`, as a status so it is never retried. An idempotency-unit
/// error maps as [`idem_failure`] maps it, so a `55P03` on the replay's
/// `FOR UPDATE` is classified under ADR-1616 (`UNAVAILABLE`, no retry).
pub(crate) fn claim_failure(e: ClaimWithinError) -> Failure {
    match e {
        ClaimWithinError::DeadlineSpent => Failure::Status(Status::deadline_exceeded(
            "the caller's deadline passed before the wait on the stored claim",
        )),
        ClaimWithinError::Idem(e) => idem_failure(e),
        other => {
            tracing::error!(error = %other, "wiki-db met an unknown claim error");
            Failure::Status(Status::internal("storage error"))
        }
    }
}

fn idem_error(e: IdemError) -> Status {
    match e {
        IdemError::Database(e) => internal(e),
        IdemError::InvalidTable(name) => {
            tracing::error!(table = %name, "wiki-db names an invalid claim table");
            Status::internal("storage error")
        }
    }
}
