//! wiki-db's two sweeps (wiki plan W11; ADR-1619, ADR-1719, ADR-1721,
//! ADR-1841): the statements and the specs, and nothing else.
//!
//! The loop, the isolation, the error policy, the metrics and the shutdown are
//! the shared `yadgar-sweep` crate's (ADR-1721 BGQ8), on its PostgreSQL arm.
//! This file supplies what the crate cannot know: the tables, the windows and
//! the page cap. It holds no loop, no wait and no retry of its own, and it
//! builds no gRPC client (ADR-1619: "No separate module reaches into another
//! module's tables.").
//!
//! **THE CLAIM SWEEP.** A `wiki_write` claim whose `created_at` is older than
//! `retention.claimDays` is deleted, whatever its RPC, so a retry of that key
//! after the window is a new write (ADR-1841). A claim inside the window still
//! replays, a delete's included: the tombstone erase leaves claims to this
//! sweep.
//!
//! **THE TOMBSTONE SWEEP.** A page whose `deleted_at` is older than
//! `retention.tombstoneDays` is erased, seeded or not (WO7 (a)): its version
//! rows first, then its chunk rows, then the page row (plan, Schema 2). The
//! erase is final: every read then answers as for an id no row has.
//!
//! - A tombstone whose `forget_enqueued_at` is NULL is not picked (WO10 (f2)):
//!   graph still holds its excerpt. The first pass after `wiki` records the
//!   marker picks it.
//! - The first batch that touches a page sets `erase_started_at` under the
//!   page's row lock. A started erase is picked before any other, and is
//!   picked whatever its marker, so it always finishes. SD-W2's sync restore
//!   matches only rows whose `erase_started_at` is NULL (plan, "A restore
//!   racing an erase"), so no reader sees a page revived with part of its
//!   history.
//! - A page with more version rows than one batch spans batches, and passes.
//!   The page row stays, with `deleted_at` set, until its last child is gone,
//!   so every read of it answers `NOT_FOUND` throughout.
//!
//! **THE UNIT IS A ROW.** A tombstone batch fills itself: it erases a page's
//! version rows, its chunk rows and the page row, then goes on to the next
//! expired page, until it has deleted `limit` rows. It returns fewer only when
//! no expired page it may lock is left, or when the pass has erased `N` pages
//! (below). So the crate's `yadgar_wiki_db_tombstones_deleted_total` counts
//! rows: pages, version rows and chunk rows.
//!
//! **THE PAGE CAP `N`.** `tombstoneSweep.pagesPerPass` bounds the pages one
//! pass erases. It is not a crate input: the crate caps rows per batch and
//! batches per pass. The background plan ("Cross-plan effects", wiki) names
//! this mapping: the batch function counts pages itself and returns a short
//! batch after the `N`-th page, which ends the pass. The count is kept per
//! pass, keyed on the pass's cutoff, which the crate reads once per pass. A
//! pass erases exactly `min(N, expired)` pages, where `expired` counts the
//! tombstones the sweep may erase.
//!
//! **EVERY REPLICA SWEEPS**, with no lease (ADR-1722 BGQ10). A page is picked
//! `FOR UPDATE SKIP LOCKED`, and PostgreSQL re-checks the `WHERE` on the
//! locked row, so a peer's batch skips a page this one holds, a page a peer
//! erased is not found, and two replicas never erase one page twice.

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use sqlx::{PgConnection, PgPool};
use tokio::task::JoinHandle;
use yadgar_sweep::pg::{Batch, Cutoff};
use yadgar_sweep::{BatchFuture, SpecError, SweepSpec};

use crate::boot::Retention;

/// The `module` that names the metrics, with the two `kind`s:
/// `yadgar_wiki_db_claims_deleted_total`,
/// `yadgar_wiki_db_claim_sweep_total{outcome}`,
/// `yadgar_wiki_db_claim_sweep_last_success_timestamp_seconds`, and the same
/// three for `tombstone`.
pub const MODULE: &str = "wiki_db";
pub const CLAIM: &str = "claim";
pub const TOMBSTONE: &str = "tombstone";

/// Rows one batch deletes at most.
pub const BATCH_SIZE: u32 = 1000; // ADR-0569-EXCEPTION(CB): background B1's contract constant, as task-db's and memory-db's.
/// Batches one pass runs at most; the next pass resumes.
pub const BATCH_CAP: u32 = 100; // ADR-0569-EXCEPTION(CB): background B1's contract constant, as task-db's and memory-db's.
/// The wait between the end of one pass and the start of the next.
pub const INTERVAL: Duration = Duration::from_secs(3600); // ADR-0569-EXCEPTION(CB): background B1's contract constant, as task-db's and memory-db's.

/// Up to `$2` claims older than `$1`, locked and skipped past when a peer
/// holds them. `ctid` names the row for the outer `DELETE`.
pub const CLAIM_STATEMENT: &str = "DELETE FROM wiki_write WHERE ctid IN (\
     SELECT ctid FROM wiki_write WHERE created_at < $1 \
     LIMIT $2 FOR UPDATE SKIP LOCKED)";

/// The next page to erase: a started erase first, then any tombstone past the
/// window whose forget marker is set. Locked, and skipped past when a peer
/// holds it.
pub const PICK_STATEMENT: &str = "SELECT id FROM wiki_page \
     WHERE deleted_at < $1 \
       AND (erase_started_at IS NOT NULL OR forget_enqueued_at IS NOT NULL) \
     ORDER BY erase_started_at NULLS LAST \
     LIMIT 1 FOR UPDATE OF wiki_page SKIP LOCKED";

/// Mark the page's erase as started, once; a later batch keeps the first time.
pub const START_STATEMENT: &str = "UPDATE wiki_page \
     SET erase_started_at = COALESCE(erase_started_at, now()) WHERE id = $1";

/// Up to `$2` version rows of the page `$1`.
pub const VERSIONS_STATEMENT: &str = "DELETE FROM wiki_page_version WHERE ctid IN (\
     SELECT ctid FROM wiki_page_version WHERE page_id = $1 LIMIT $2)";

/// Up to `$2` chunk rows of the page `$1`.
pub const CHUNKS_STATEMENT: &str = "DELETE FROM wiki_page_chunk WHERE ctid IN (\
     SELECT ctid FROM wiki_page_chunk WHERE page_id = $1 LIMIT $2)";

/// The page row, last.
pub const PAGE_STATEMENT: &str = "DELETE FROM wiki_page WHERE id = $1";

/// The claim sweep's spec, with the window from `retention.claimDays`.
pub fn claim_spec(retention_days: u32) -> Result<SweepSpec, SpecError> {
    SweepSpec::new(
        MODULE,
        CLAIM,
        retention_days,
        BATCH_SIZE,
        BATCH_CAP,
        INTERVAL,
    )
}

/// The tombstone sweep's spec, with the window from `retention.tombstoneDays`.
pub fn tombstone_spec(retention_days: u32) -> Result<SweepSpec, SpecError> {
    SweepSpec::new(
        MODULE,
        TOMBSTONE,
        retention_days,
        BATCH_SIZE,
        BATCH_CAP,
        INTERVAL,
    )
}

/// One batch: delete up to `limit` claims older than the cutoff.
///
/// ONE STATEMENT FILLS THE BATCH. `SKIP LOCKED` skips a locked row without
/// counting it toward the `LIMIT`, so the statement returns fewer than `limit`
/// only when fewer than `limit` unlocked old claims exist.
pub struct ClaimBatch;

impl Batch for ClaimBatch {
    fn run<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        cutoff: &'a Cutoff,
        limit: u32,
    ) -> BatchFuture<'a> {
        Box::pin(async move {
            Ok(sqlx::query(CLAIM_STATEMENT)
                .bind(cutoff)
                .bind(i64::from(limit))
                .execute(conn)
                .await?
                .rows_affected())
        })
    }
}

/// One batch of the tombstone erase, with the pass's page count.
pub struct TombstoneBatch {
    pages_per_pass: u32,
    /// The pass the count belongs to (its cutoff, in epoch microseconds) and
    /// the pages that pass has erased in batches that returned `Ok`.
    pass: Mutex<(i64, u32)>,
}

impl TombstoneBatch {
    /// A batch that erases at most `pages_per_pass` pages in one pass.
    pub fn new(pages_per_pass: u32) -> Self {
        Self {
            pages_per_pass,
            pass: Mutex::new((i64::MIN, 0)),
        }
    }

    /// The pages this pass may still erase. A new cutoff starts a new count.
    fn pages_left(&self, cutoff: &Cutoff) -> u32 {
        let mut pass = self.pass.lock().unwrap_or_else(|e| e.into_inner());
        if pass.0 != cutoff.epoch_micros() {
            *pass = (cutoff.epoch_micros(), 0);
        }
        self.pages_per_pass.saturating_sub(pass.1)
    }

    /// Count `pages` toward this pass, once the batch that erased them
    /// returns `Ok`: an `Err` rolls the batch back whole.
    fn count(&self, pages: u32) {
        let mut pass = self.pass.lock().unwrap_or_else(|e| e.into_inner());
        pass.1 = pass.1.saturating_add(pages);
    }
}

/// How far one batch got: the rows it deleted and the pages it erased.
struct Erased {
    rows: u64,
    pages: u32,
}

/// Delete up to `limit` rows of the page `id` with `statement`.
async fn children(
    conn: &mut PgConnection,
    statement: &'static str,
    id: &str,
    limit: u64,
) -> Result<u64, sqlx::Error> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    Ok(sqlx::query(statement)
        .bind(id)
        .bind(limit)
        .execute(conn)
        .await?
        .rows_affected())
}

/// Erase pages until `limit` rows are deleted, `pages_left` pages are erased,
/// or no page is left to pick.
async fn erase(
    conn: &mut PgConnection,
    cutoff: &Cutoff,
    limit: u64,
    pages_left: u32,
) -> Result<Erased, sqlx::Error> {
    let mut done = Erased { rows: 0, pages: 0 };
    while done.rows < limit && done.pages < pages_left {
        let picked: Option<String> = sqlx::query_scalar(PICK_STATEMENT)
            .bind(cutoff)
            .fetch_optional(&mut *conn)
            .await?;
        let Some(id) = picked else { break };
        sqlx::query(START_STATEMENT)
            .bind(&id)
            .execute(&mut *conn)
            .await?;
        for statement in [VERSIONS_STATEMENT, CHUNKS_STATEMENT] {
            done.rows += children(conn, statement, &id, limit - done.rows).await?;
            if done.rows == limit {
                // Full. The page row stays, locked until the commit, and the
                // next batch picks this page first.
                return Ok(done);
            }
        }
        done.rows += sqlx::query(PAGE_STATEMENT)
            .bind(&id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        done.pages += 1;
    }
    Ok(done)
}

impl Batch for TombstoneBatch {
    fn run<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        cutoff: &'a Cutoff,
        limit: u32,
    ) -> BatchFuture<'a> {
        Box::pin(async move {
            let left = self.pages_left(cutoff);
            let done = erase(conn, cutoff, u64::from(limit), left).await?;
            self.count(done.pages);
            Ok(done.rows)
        })
    }
}

/// Hand the claim spec and batch to the crate's loop. Call it after the
/// migrations and the metrics exporter: the first pass starts at once, and the
/// loop ends when `shutdown` completes.
pub fn start_claims<S>(
    pool: PgPool,
    retention_days: u32,
    shutdown: S,
) -> Result<JoinHandle<()>, SpecError>
where
    S: Future<Output = ()> + Send + 'static,
{
    Ok(yadgar_sweep::pg::spawn(
        pool,
        claim_spec(retention_days)?,
        ClaimBatch,
        shutdown,
    ))
}

/// The same for the tombstone sweep, with the page cap.
pub fn start_tombstones<S>(
    pool: PgPool,
    retention_days: u32,
    pages_per_pass: u32,
    shutdown: S,
) -> Result<JoinHandle<()>, SpecError>
where
    S: Future<Output = ()> + Send + 'static,
{
    Ok(yadgar_sweep::pg::spawn(
        pool,
        tombstone_spec(retention_days)?,
        TombstoneBatch::new(pages_per_pass),
        shutdown,
    ))
}

/// Start both sweeps, each with its own shutdown signal, and log the knobs.
pub fn start(
    pool: &PgPool,
    retention: &Retention,
) -> Result<Vec<JoinHandle<()>>, Box<dyn std::error::Error>> {
    let claims = start_claims(pool.clone(), retention.claim_days, crate::boot::shutdown()?)?;
    let tombstones = start_tombstones(
        pool.clone(),
        retention.tombstone_days,
        retention.pages_per_pass,
        crate::boot::shutdown()?,
    )?;
    tracing::info!(
        retention.claimDays = retention.claim_days,
        retention.tombstoneDays = retention.tombstone_days,
        tombstoneSweep.pagesPerPass = retention.pages_per_pass,
        "claim sweep and tombstone sweep started"
    );
    Ok(vec![claims, tombstones])
}
