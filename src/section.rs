//! `GetWikiPageSection` (plan, Design "Chunks and search"; ADR-1679: "read_wiki_page
//! accepts an anchor and returns that section").
//!
//! It runs the splitter's section rule ([`crate::chunk::sections`]) on the
//! page's current content, read under the same predicate as `GetWikiPage`
//! ([`Readable::push`]). It needs the splitter, not the chunk table.
//!
//! **ONE `NOT_FOUND` TEXT** ([`NOT_FOUND`]) for an unknown, deleted or
//! out-of-reach page, an empty id, and an anchor the page does not have, so a
//! section read is no existence oracle. It is `GetWikiPage`'s text. The empty
//! anchor addresses the text before the first heading; a page with none has no
//! such section (wiki.proto).
//!
//! [`Readable::push`]: crate::sql::Readable::push

use tonic::Status;
use yadgar_dial::Deadline;

use crate::chunk::sections;
use crate::pb::yadgar::wiki::v1::*;
use crate::read::NOT_FOUND;
use crate::service::WikiDb;
use crate::sql::{fetch_optional, internal, no_nul, scope_of, Builder, Reach};

impl WikiDb {
    pub(crate) async fn section(
        &self,
        req: GetWikiPageSectionRequest,
        deadline: Deadline,
    ) -> Result<GetWikiPageSectionResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("id", &req.id)?;
        no_nul("anchor", &req.anchor)?;
        let reach = Reach::read(scope, self.project_arm)?;
        let readable = reach.readable()?;

        let make = || {
            let mut query = Builder::new("SELECT version, content FROM wiki_page WHERE id = ");
            query.push_bind(req.id.clone());
            query.push(" AND ");
            readable.push(&mut query);
            query
        };
        let row = fetch_optional(&self.pool, deadline, make)
            .await?
            .ok_or_else(|| Status::not_found(NOT_FOUND))?;
        let version: i64 = sqlx::Row::try_get(&row, "version").map_err(internal)?;
        let content: String = sqlx::Row::try_get(&row, "content").map_err(internal)?;

        let section = sections(&content)
            .into_iter()
            .find(|s| s.anchor == req.anchor)
            .ok_or_else(|| Status::not_found(NOT_FOUND))?;
        Ok(GetWikiPageSectionResponse {
            id: req.id,
            version: u64::try_from(version).map_err(|_| Status::internal("storage error"))?,
            anchor: section.anchor,
            heading_path: section.heading_path,
            content: content[section.whole].to_string(),
        })
    }
}
