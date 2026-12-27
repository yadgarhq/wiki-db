//! `GetWikiPage`, `BatchGetWikiPages` and `ListWikiPages`. Ported from
//! memory-db's `src/read.rs`.
//!
//! Every read builds its statement on [`Readable::push`], so every read gets
//! the same predicate: the project axis, the D12 ladder with the PROJECT arm,
//! ADR-0522's arm, and the tombstone filter. A read whose
//! `owner_reads_own_record` states nothing is refused before a connection is
//! taken.
//!
//! [`Readable::push`]: crate::sql::Readable::push

use std::collections::HashMap;

use prost::Message as _;
use sqlx::Row as _;
use tonic::Status;
use yadgar_dial::Deadline;

use crate::pb::yadgar::tag::v1::TagIdSet;
use crate::pb::yadgar::wiki::v1::*;
use crate::rows::{self, COLUMNS, SUMMARY_COLUMNS};
use crate::service::WikiDb;
use crate::sql::{fetch_all, fetch_optional, internal, no_nul, scope_of, Builder, Reach};

/// D56 bounds reads. The same numbers as task-db, and the proto states them.
const MAX_PAGE: i32 = 500; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
const DEFAULT_PAGE: i32 = 50; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// D56's sanity cap: one list page fits one batch.
const MAX_BATCH: usize = 500; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// tonic's default DECODING limit, which the receiving client (`wiki`) keeps.
/// tonic's server-side encoding limit is unbounded by default, so wiki-db
/// measures the response itself (D56).
const MAX_RESPONSE_BYTES: usize = 4_194_304; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.

/// The one `NOT_FOUND` text: `GetWikiPage` and both history reads answer it
/// for an unknown, deleted or out-of-reach page, and a history read for a
/// version the page never had, so no read is an existence oracle.
pub const NOT_FOUND: &str = "no such wiki page in this scope";

impl WikiDb {
    pub(crate) async fn get(
        &self,
        req: GetWikiPageRequest,
        deadline: Deadline,
    ) -> Result<GetWikiPageResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("id", &req.id)?;
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;

        let make = || {
            let mut query = Builder::new(format!("SELECT {COLUMNS} FROM wiki_page WHERE id = "));
            query.push_bind(req.id.clone());
            query.push(" AND ");
            readable.push(&mut query);
            query
        };

        let row = fetch_optional(&self.pool, deadline, make)
            .await?
            .ok_or_else(|| Status::not_found(NOT_FOUND))?;
        Ok(GetWikiPageResponse {
            page: Some(rows::page(&row)?),
        })
    }

    pub(crate) async fn batch_get(
        &self,
        req: BatchGetWikiPagesRequest,
        deadline: Deadline,
    ) -> Result<BatchGetWikiPagesResponse, Status> {
        let scope = scope_of(&req.scope)?;
        if req.ids.len() > MAX_BATCH {
            return Err(Status::invalid_argument(format!(
                "ids holds {} ids; at most {MAX_BATCH} are allowed",
                req.ids.len()
            )));
        }
        for id in &req.ids {
            no_nul("ids", id)?;
        }
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;
        if req.ids.is_empty() {
            return Ok(BatchGetWikiPagesResponse::default());
        }

        let make = || {
            let mut query =
                Builder::new(format!("SELECT {COLUMNS} FROM wiki_page WHERE id = ANY("));
            query.push_bind(req.ids.clone());
            query.push(") AND ");
            readable.push(&mut query);
            query
        };
        let found = fetch_all(&self.pool, deadline, make).await?;

        let mut by_id = HashMap::with_capacity(found.len());
        for row in &found {
            let id: String = row.try_get("id").map_err(internal)?;
            by_id.insert(id, row);
        }
        let found = by_id.len();
        bounded(&req.ids, by_id, found)
    }

    pub(crate) async fn list(
        &self,
        req: ListWikiPagesRequest,
        deadline: Deadline,
    ) -> Result<ListWikiPagesResponse, Status> {
        let scope = scope_of(&req.scope)?;
        let limit = page_size(req.page_size)?;
        no_nul("page_token", &req.page_token)?;
        if let Some(name) = &req.name {
            no_nul("name", name)?;
        }
        tag_sets(&req.require_tags)?;
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;

        let make = || {
            let mut query = Builder::new(format!("SELECT {SUMMARY_COLUMNS} FROM wiki_page WHERE "));
            readable.push(&mut query);
            // Exact, byte for byte: `name` is `COLLATE "C"` (ADR-1670), so
            // "runbook" and "Runbook" are different names.
            if let Some(name) = &req.name {
                query.push(" AND name = ");
                query.push_bind(name.clone());
            }
            // One `?|` per set: the stored tags hold at least one id of EVERY
            // set (ADR-1799). An empty set binds an empty array, and `?|` over
            // none is false, so it matches nothing.
            for set in &req.require_tags {
                query.push(" AND tags ?| ");
                query.push_bind(set.ids.clone());
                query.push("::text[]");
            }
            if !req.page_token.is_empty() {
                // Keyset, not OFFSET: the id is a UUIDv7 URN, so a page boundary
                // is a value, and a row is never skipped or repeated when the set
                // changes between pages. `id` is `COLLATE "C"`, so the order is
                // byte order whatever the cluster's locale.
                query.push(" AND id > ");
                query.push_bind(req.page_token.clone());
            }
            // One more than asked for, to learn whether a next page exists.
            query.push(" ORDER BY id LIMIT ");
            query.push_bind(i64::from(limit) + 1);
            query
        };
        let mut found = fetch_all(&self.pool, deadline, make).await?;
        let more = found.len() > limit as usize;
        found.truncate(limit as usize);
        let pages = found
            .iter()
            .map(rows::summary)
            .collect::<Result<Vec<_>, _>>()?;
        let next_page_token = match pages.last() {
            Some(last) if more => last.id.clone(),
            _ => String::new(),
        };
        Ok(ListWikiPagesResponse {
            pages,
            next_page_token,
        })
    }
}

/// The response in REQUEST order, each found id once, refused whole when it
/// would pass [`MAX_RESPONSE_BYTES`]. The message names how many records fit,
/// in request order, of the `found` that matched (D56).
fn bounded(
    ids: &[String],
    mut by_id: HashMap<String, &sqlx::postgres::PgRow>,
    found: usize,
) -> Result<BatchGetWikiPagesResponse, Status> {
    let mut pages = Vec::with_capacity(found);
    let mut size = 0usize;
    for id in ids {
        let Some(row) = by_id.remove(id) else {
            continue;
        };
        let page = rows::page(row)?;
        // One `repeated WikiPage pages = 1` element: a one-byte tag, the
        // length as a varint, and the message.
        let len = page.encoded_len();
        size += 1 + prost::encoding::encoded_len_varint(len as u64) + len;
        if size > MAX_RESPONSE_BYTES {
            return Err(Status::resource_exhausted(format!(
                "the response would pass {MAX_RESPONSE_BYTES} bytes: {} of {found} records fit; \
                 ask for fewer ids",
                pages.len()
            )));
        }
        pages.push(page);
    }
    Ok(BatchGetWikiPagesResponse { pages })
}

/// 0 is the default page, above 500 is 500, and a negative size is refused
/// before anything is read, as memory-db and task-db refuse it. The history
/// list uses it too: `wiki.proto` states the same bounds there.
pub(crate) fn page_size(requested: i32) -> Result<i32, Status> {
    match requested {
        n if n < 0 => Err(Status::invalid_argument(format!(
            "page_size is {n}; it must be 0 or more"
        ))),
        0 => Ok(DEFAULT_PAGE),
        n if n > MAX_PAGE => Ok(MAX_PAGE),
        n => Ok(n),
    }
}

/// No NUL in any tag id: PostgreSQL cannot bind one into `text[]`, and would
/// answer `INTERNAL`. `wiki.proto` states no bound on the number of sets, so
/// none is refused here.
fn tag_sets(sets: &[TagIdSet]) -> Result<(), Status> {
    sets.iter()
        .flat_map(|s| &s.ids)
        .try_for_each(|id| no_nul("require_tags", id))
}

#[cfg(test)]
mod tests {
    use super::page_size;

    #[test]
    fn page_sizes() {
        assert_eq!(page_size(0).ok(), Some(50));
        assert_eq!(page_size(1).ok(), Some(1));
        assert_eq!(page_size(500).ok(), Some(500));
        assert_eq!(page_size(501).ok(), Some(500));
        assert_eq!(
            page_size(-1).unwrap_err().code(),
            tonic::Code::InvalidArgument
        );
    }
}
