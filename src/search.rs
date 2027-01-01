//! `SearchWikiPages` (W9; plan, Design "Chunks and search"; ADR-1679,
//! ADR-1638): BM25 over the chunk rows of each page's current version, one hit
//! per page.
//!
//! ```sql
//! -- q = to_bm25query($text, 'wiki_page_chunk_bm25')
//! SELECT ... FROM (
//!   SELECT DISTINCT ON (c.page_id) ..., -(c.search_text <@> q) AS score
//!   FROM wiki_page_chunk c
//!   JOIN (SELECT id, version, title, tags FROM wiki_page
//!         WHERE <read predicate> [AND exclude_ids] [AND require_tags]) p
//!     ON p.id = c.page_id AND p.version = c.version
//!   WHERE (c.search_text <@> q) < 0
//!   ORDER BY c.page_id, c.search_text <@> q, c.ordinal) best
//! ORDER BY score DESC, id LIMIT k
//! ```
//!
//! - **THE READ PREDICATE IS IN A SUBSELECT ON `wiki_page` ALONE**
//!   ([`Readable::push`], as `history` does): it names its columns
//!   unqualified, and the chunk table shares `version`. A chunk of a page out
//!   of reach is never scored, so no readable page is lost behind unreadable
//!   better-scored chunks.
//! - **ONLY HEAD-VERSION CHUNKS**: `p.version = c.version`.
//! - **ONE HIT PER PAGE, ITS BEST CHUNK**, picked before the outer `LIMIT`:
//!   `DISTINCT ON (page_id)` keeps each page's lowest `<@>` (pg_textsearch's
//!   `<@>` is negative for a match and lower for a better one), ties by the
//!   earlier chunk.
//! - The score is `-(<@>)`: above 0, higher is better (wiki.proto). Ties sort
//!   by id ascending, so the order is stable.
//! - The guard `< 0` keeps a non-matching chunk out whatever plan the planner
//!   picks, as memory-db's SearchMemories (ADR-1825).
//! - The snippet is the chunk's own text, never the page prefix (ADR-1679),
//!   cut at [`SNIPPET_BYTES`] on a character boundary; a chunk is never longer.
//!
//! **REFUSALS ARE wiki.proto's ONLY** (ADR-1621): an unstated
//! `owner_reads_own_record` and a negative `limit`, each INVALID_ARGUMENT, and
//! U+0000 in any string (the file header). An empty or blank `query_text`
//! matches nothing and reads nothing.
//!
//! A read: nothing is written.
//!
//! [`Readable::push`]: crate::sql::Readable::push

use sqlx::types::Json;
use sqlx::Row as _;
use tonic::Status;
use yadgar_dial::Deadline;

use crate::pb::yadgar::tag::v1::TagIdSet;
use crate::pb::yadgar::wiki::v1::*;
use crate::service::WikiDb;
use crate::sql::{fetch_all, internal, no_nul, scope_of, Builder, Reach, Readable};

/// Migration 5's index: `to_bm25query` names the index it scores against.
pub const BM25_INDEX: &str = "wiki_page_chunk_bm25";

/// The bounds wiki.proto states on `SearchWikiPagesRequest.limit`.
const DEFAULT_LIMIT: i32 = 20; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
const MAX_LIMIT: i32 = 200; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// `WikiHit.snippet`: at most this many BYTES, cut on a char boundary.
const SNIPPET_BYTES: usize = 1024; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.

impl WikiDb {
    pub(crate) async fn search(
        &self,
        req: SearchWikiPagesRequest,
        deadline: Deadline,
    ) -> Result<SearchWikiPagesResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("query_text", &req.query_text)?;
        for id in &req.exclude_ids {
            no_nul("exclude_ids", id)?;
        }
        tag_sets(&req.require_tags)?;
        let limit = limit(req.limit)?;
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;
        if req.query_text.trim().is_empty() {
            return Ok(SearchWikiPagesResponse::default());
        }

        let make = || statement(&readable, &req, limit);
        let found = fetch_all(&self.pool, deadline, make).await?;
        let hits = found.iter().map(hit).collect::<Result<Vec<_>, _>>()?;
        Ok(SearchWikiPagesResponse { hits })
    }
}

/// The one statement: each readable page's best head-version chunk, best
/// first, at most `limit`.
fn statement(readable: &Readable<'_>, req: &SearchWikiPagesRequest, limit: i32) -> Builder {
    let mut query = Builder::new(
        "SELECT id, title, tags, version, anchor, heading_path, snippet, score FROM (\
         SELECT DISTINCT ON (c.page_id) c.page_id AS id, p.title, p.tags, c.version, \
         c.anchor, c.heading_path, c.text AS snippet, -(c.search_text <@> ",
    );
    bm25(&mut query, &req.query_text);
    query.push(
        ")::float8 AS score FROM wiki_page_chunk c \
         JOIN (SELECT id, version, title, tags FROM wiki_page WHERE ",
    );
    readable.push(&mut query);
    filters(&mut query, req);
    query.push(") p ON p.id = c.page_id AND p.version = c.version WHERE (c.search_text <@> ");
    bm25(&mut query, &req.query_text);
    query.push(") < 0 ORDER BY c.page_id, c.search_text <@> ");
    bm25(&mut query, &req.query_text);
    query.push(", c.ordinal) best ORDER BY score DESC, id LIMIT ");
    query.push_bind(i64::from(limit));
    query
}

/// `exclude_ids` and `require_tags`, inside the page subselect.
fn filters(query: &mut Builder, req: &SearchWikiPagesRequest) {
    if !req.exclude_ids.is_empty() {
        query.push(" AND id <> ALL(");
        query.push_bind(req.exclude_ids.clone());
        query.push(")");
    }
    // One `?|` per set: the stored tags hold at least one id of EVERY set
    // (ADR-1799), as ListWikiPages reads it. An empty set matches nothing.
    for set in &req.require_tags {
        query.push(" AND tags ?| ");
        query.push_bind(set.ids.clone());
        query.push("::text[]");
    }
}

/// `to_bm25query($n, 'wiki_page_chunk_bm25')`, the query text bound once per
/// use: PostgreSQL numbers each placeholder as it is bound.
fn bm25(query: &mut Builder, text: &str) {
    query.push("to_bm25query(");
    query.push_bind(text.to_string());
    query.push(format!(", '{BM25_INDEX}')"));
}

fn hit(row: &sqlx::postgres::PgRow) -> Result<WikiHit, Status> {
    let tags: Json<Vec<String>> = row.try_get("tags").map_err(internal)?;
    let path: Json<Vec<String>> = row.try_get("heading_path").map_err(internal)?;
    let version: i64 = row.try_get("version").map_err(internal)?;
    let text: String = row.try_get("snippet").map_err(internal)?;
    Ok(WikiHit {
        id: row.try_get("id").map_err(internal)?,
        snippet: snippet(&text).to_string(),
        score: row.try_get("score").map_err(internal)?,
        tags: tags.0,
        title: row.try_get("title").map_err(internal)?,
        anchor: row.try_get("anchor").map_err(internal)?,
        heading_path: path.0,
        version: u64::try_from(version).map_err(|_| Status::internal("storage error"))?,
    })
}

/// 0 is 20, above 200 is 200, a negative limit is refused (wiki.proto).
pub(crate) fn limit(requested: i32) -> Result<i32, Status> {
    match requested {
        n if n < 0 => Err(Status::invalid_argument(format!(
            "limit is {n}; it must be 0 or more"
        ))),
        0 => Ok(DEFAULT_LIMIT),
        n if n > MAX_LIMIT => Ok(MAX_LIMIT),
        n => Ok(n),
    }
}

/// The longest prefix of `text` of at most [`SNIPPET_BYTES`] bytes that ends
/// on a character boundary.
fn snippet(text: &str) -> &str {
    if text.len() <= SNIPPET_BYTES {
        return text;
    }
    let mut end = SNIPPET_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// No NUL in any tag id: PostgreSQL cannot bind one into `text[]`.
fn tag_sets(sets: &[TagIdSet]) -> Result<(), Status> {
    sets.iter()
        .flat_map(|s| &s.ids)
        .try_for_each(|id| no_nul("require_tags", id))
}

#[cfg(test)]
mod tests {
    use super::{limit, snippet, SNIPPET_BYTES};

    #[test]
    fn limits() {
        assert_eq!(limit(0).ok(), Some(20));
        assert_eq!(limit(1).ok(), Some(1));
        assert_eq!(limit(200).ok(), Some(200));
        assert_eq!(limit(500).ok(), Some(200));
        assert_eq!(limit(-1).unwrap_err().code(), tonic::Code::InvalidArgument);
    }

    #[test]
    fn a_snippet_is_cut_on_a_character_boundary() {
        let text = "€".repeat(400); // 1,200 bytes; byte 1,024 is inside a character
        let cut = snippet(&text);
        assert!(cut.len() <= SNIPPET_BYTES);
        assert_eq!(cut.len(), 1023);
        assert_eq!(snippet("short"), "short");
    }
}
