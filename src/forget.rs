//! The forget marker (wiki plan WO10 (f2), ADR-1918, yaadgaar #1505):
//! `ListPendingForgets` and `RecordForgetEnqueued`.
//!
//! **WHY A MARKER.** `wiki` enqueues `GRAPH_FORGET` after a committed delete
//! (ADR-1723 GQ4). A deleted page has no next write, so a lost enqueue would
//! leave the page's excerpt in graph for ever. So every delete leaves
//! `forget_enqueued_at` NULL (`crate::write::cas`), `wiki`'s forget loop lists
//! the tombstones whose marker is NULL and enqueues each again, and records the
//! marker here once the enqueue succeeded, or at once when it runs with graph
//! enqueueing off (mark-only). W11's sweep erases no tombstone whose marker is
//! NULL.
//!
//! **NO SCOPE, AND A CALLER GATE INSTEAD.** The loop is a timer with no request
//! and no user, so there is no Scope to attest (ADR-0511), and the list reads
//! across projects. Both verbs admit the client leaf [`WIKI_CALLER`] and no
//! other, as heat-db admits `heat-caller` (`yadgar.wiki.v1` states it).
//! The ADR-1921 `scope_of` check does not apply to them.
//!
//! **IDEMPOTENT BY CONVERGENCE.** The record only moves a marker from NULL to
//! set, for the version it names, so a repeat changes nothing and needs no D9
//! claim.

use sqlx::Row as _;
use tonic::Status;
use yadgar_dial::Deadline;

use crate::pb::yadgar::wiki::v1::{
    ListPendingForgetsRequest, ListPendingForgetsResponse, PendingForget,
    RecordForgetEnqueuedRequest, RecordForgetEnqueuedResponse,
};
use crate::read::page_size;
use crate::service::{admit_wiki, WikiDb};
use crate::sql::{engine, fetch_all, internal, no_nul, retrying, Builder, Failure};
use crate::txn;

/// The `FAILED_PRECONDITION` text for a live page or another version.
pub const NOT_A_PENDING_TOMBSTONE: &str =
    "the page is not a tombstone at that version, so its forget marker is not recorded";

/// The `NOT_FOUND` text for an id that names no row.
pub const NO_SUCH_ROW: &str = "no such wiki page: never created, or already erased";

impl WikiDb {
    /// `ListPendingForgets`, with the caller's leaf common name as the
    /// handler read it off the TLS session.
    pub async fn pending_forgets(
        &self,
        caller: Option<&str>,
        req: ListPendingForgetsRequest,
        deadline: Deadline,
    ) -> Result<ListPendingForgetsResponse, Status> {
        admit_wiki(caller)?;
        let limit = page_size(req.page_size)?;
        no_nul("page_token", &req.page_token)?;

        let make = || {
            let mut query = Builder::new(
                "SELECT id, version FROM wiki_page \
                 WHERE deleted_at IS NOT NULL AND forget_enqueued_at IS NULL",
            );
            if !req.page_token.is_empty() {
                // Keyset on `id`, `COLLATE "C"`, as `ListWikiPages`.
                query.push(" AND id > ");
                query.push_bind(req.page_token.clone());
            }
            query.push(" ORDER BY id LIMIT ");
            query.push_bind(i64::from(limit) + 1);
            query
        };
        let mut found = fetch_all(&self.pool, deadline, make).await?;
        let more = found.len() > limit as usize;
        found.truncate(limit as usize);
        let pages = found
            .iter()
            .map(|row| {
                let version: i64 = row.try_get("version").map_err(internal)?;
                Ok(PendingForget {
                    id: row.try_get("id").map_err(internal)?,
                    version: u64::try_from(version)
                        .map_err(|_| Status::internal("storage error"))?,
                })
            })
            .collect::<Result<Vec<_>, Status>>()?;
        let next_page_token = match pages.last() {
            Some(last) if more => last.id.clone(),
            _ => String::new(),
        };
        Ok(ListPendingForgetsResponse {
            pages,
            next_page_token,
        })
    }

    /// `RecordForgetEnqueued`, with the caller's leaf common name.
    pub async fn record_forget(
        &self,
        caller: Option<&str>,
        req: RecordForgetEnqueuedRequest,
        deadline: Deadline,
    ) -> Result<RecordForgetEnqueuedResponse, Status> {
        admit_wiki(caller)?;
        if req.id.is_empty() {
            return Err(Status::invalid_argument("id is required"));
        }
        no_nul("id", &req.id)?;
        if req.version == 0 {
            return Err(Status::invalid_argument("version must be 1 or more"));
        }
        // A version past BIGINT names no row at that version.
        let Ok(version) = i64::try_from(req.version) else {
            return Err(Status::failed_precondition(NOT_A_PENDING_TOMBSTONE));
        };
        retrying(deadline, || self.record_once(&req.id, version, deadline)).await
    }

    /// One attempt: set the marker where it is NULL on that tombstone at that
    /// version, then, if nothing matched, read the row once to say why.
    async fn record_once(
        &self,
        id: &str,
        version: i64,
        deadline: Deadline,
    ) -> Result<RecordForgetEnqueuedResponse, Failure> {
        let mut held = txn::acquire(&self.pool, deadline).await?;
        let mut tx = held.begin_write(deadline).await?;
        let done = sqlx::query(
            "UPDATE wiki_page SET forget_enqueued_at = now() \
             WHERE id = $1 AND version = $2 AND deleted_at IS NOT NULL \
             AND forget_enqueued_at IS NULL",
        )
        .bind(id)
        .bind(version)
        .execute(&mut *tx)
        .await
        .map_err(engine)?;
        if done.rows_affected() == 1 {
            tx.commit().await.map_err(engine)?;
            return Ok(RecordForgetEnqueuedResponse {});
        }
        let row = sqlx::query(
            "SELECT version, deleted_at IS NOT NULL AS gone, \
             forget_enqueued_at IS NOT NULL AS marked FROM wiki_page WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(engine)?;
        tx.rollback().await.map_err(engine)?;
        let Some(row) = row else {
            return Err(Failure::Status(Status::not_found(NO_SUCH_ROW)));
        };
        let get = |e: sqlx::Error| Failure::Status(internal(e));
        let stored: i64 = row.try_get("version").map_err(get)?;
        let gone: bool = row.try_get("gone").map_err(get)?;
        let marked: bool = row.try_get("marked").map_err(get)?;
        if gone && stored == version && marked {
            // Already recorded: the first time stands.
            return Ok(RecordForgetEnqueuedResponse {});
        }
        Err(Failure::Status(Status::failed_precondition(
            NOT_A_PENDING_TOMBSTONE,
        )))
    }
}
