//! The chunk backfill (W9; plan, Design "Chunks and search"): the chunk rows of
//! every page written before migration 4, or whose rows are otherwise missing
//! at its current version.
//!
//! `main` spawns [`run`] after the metrics exporter is installed and before the
//! server listens, and does not wait for it: a large store chunks while the
//! service answers, and a search meanwhile misses only the pages not chunked
//! yet. The gauge [`UNCHUNKED_PAGES`] says how many remain.
//!
//! **BOUNDED BATCHES, EACH ONE TRANSACTION.** A batch locks at most
//! `batch` live pages that have no chunk row at their current version, with
//! `FOR UPDATE SKIP LOCKED`, and replaces their chunk rows under that lock
//! ([`crate::write::replace_chunks`], the write path's own step). So a write
//! that races the backfill cannot be overwritten by stale chunks:
//!
//! - a page an update holds is skipped, and the update writes its own chunks;
//! - an update that comes after the backfill's lock waits for it, then
//!   replaces the rows with its own version's;
//! - a page already chunked at its current version is never selected.
//!
//! A deleted page is not chunked: no read returns it (D26), and W11's erasure
//! deletes whatever rows it has.
//!
//! **ON AN ENGINE ERROR THE BACKFILL STOPS**, logs the error, and leaves the
//! gauge where it stood, so the gap is visible. The next boot resumes it: the
//! selection is stateless.

use sqlx::{PgPool, Row as _};

use crate::service::SERVICE;
use crate::write::replace_chunks;

/// The gauge of live pages with no chunk row at their current version.
pub const UNCHUNKED_PAGES: &str = "yadgar_wiki_db_unchunked_pages";

/// The pages one batch chunks, at most. A page holds at most 1,048,576 bytes
/// (ADR-1679), so one batch holds at most 16 MiB of content in memory.
pub const BATCH_PAGES: i64 = 16; // ADR-0569-EXCEPTION(CB): a memory bound derived from ADR-1679's page cap, not a knob.

/// How many live pages have no chunk row at their current version.
const COUNT: &str = "SELECT count(*) FROM wiki_page p WHERE p.deleted_at IS NULL AND NOT EXISTS \
     (SELECT 1 FROM wiki_page_chunk c WHERE c.page_id = p.id AND c.version = p.version)";

/// At most `$1` of them, locked, skipping any another writer holds. The
/// predicate is [`COUNT`]'s.
const BATCH: &str = "SELECT p.id, p.version, p.title, p.content FROM wiki_page p \
     WHERE p.deleted_at IS NULL AND NOT EXISTS \
     (SELECT 1 FROM wiki_page_chunk c WHERE c.page_id = p.id AND c.version = p.version) \
     ORDER BY p.id LIMIT $1 FOR UPDATE SKIP LOCKED";

/// Chunk every unchunked page in batches of at most `batch`, reporting the
/// number left to `report` before the first batch and after each one. Returns
/// how many pages it chunked.
///
/// The count is read once at the start and once at the end; between them it
/// is counted down by each batch, so the backfill never scans the whole table
/// per batch.
pub async fn run(pool: &PgPool, batch: i64, report: impl Fn(u64)) -> Result<u64, sqlx::Error> {
    let mut left = unchunked(pool).await?;
    report(left);
    let mut chunked = 0;
    loop {
        let done = one_batch(pool, batch).await?;
        if done == 0 {
            break;
        }
        chunked += done;
        left = left.saturating_sub(done);
        report(left);
    }
    report(unchunked(pool).await?);
    Ok(chunked)
}

/// [`run`] as `main` spawns it: [`BATCH_PAGES`], the gauge, and a log line at
/// the end or on an error.
pub async fn on_boot(pool: PgPool) {
    let gauge = metrics::gauge!(UNCHUNKED_PAGES, "service" => SERVICE);
    match run(&pool, BATCH_PAGES, |left| gauge.set(left as f64)).await {
        Ok(chunked) => tracing::info!(chunked, "wiki-db chunk backfill finished"),
        Err(e) => tracing::error!(
            error = %e,
            "wiki-db chunk backfill stopped on an engine error; the next boot resumes it"
        ),
    }
}

async fn unchunked(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let n: i64 = sqlx::query_scalar(COUNT).fetch_one(pool).await?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// One batch, one transaction: lock, replace, commit. Returns the pages it
/// chunked; 0 when none is left that no other writer holds.
async fn one_batch(pool: &PgPool, batch: i64) -> Result<u64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(BATCH).bind(batch).fetch_all(&mut *tx).await?;
    for row in &rows {
        let id: String = row.try_get("id")?;
        let version: i64 = row.try_get("version")?;
        let title: String = row.try_get("title")?;
        let content: String = row.try_get("content")?;
        replace_chunks(&mut tx, &id, version, &title, &content).await?;
    }
    tx.commit().await?;
    Ok(rows.len() as u64)
}
