//! `WikiDbService`: the RPC surface and its instrumentation.
//!
//! W3 serves `CreateWikiPage` and the three reads (`GetWikiPage`,
//! `BatchGetWikiPages`, `ListWikiPages`). W4 serves `UpdateWikiPage`,
//! `DeleteWikiPage`, the two history reads (`ListWikiPageVersions`,
//! `GetWikiPageVersion`) and `LookupWrite`. W9 serves `GetWikiPageSection`
//! (`plans/the-wiki-module.md`). The operations live next door, in `write`,
//! `read`, `history`, `lookup` and `section`,
//! because what a handler does HERE is read the caller's deadline, start a
//! `Call`, hand off, and record what came back.
//!
//! **WHAT A RECORD CARRIES (yaadgaar #1247).** [`envelope`] hands the Debug
//! rendering of the response to `yadgar-telemetry` v0.3.0's `Outcome.payload`,
//! which uses it for the WORD count only and never emits the text; the bytes
//! are the encoded length. So no page content reaches a log line or a trace,
//! and the W4 handlers use the same [`envelope`] as W3's.

use sqlx::PgPool;
use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use crate::pb::yadgar::wiki::v1::wiki_db_service_server::{WikiDbService, WikiDbServiceServer};
use crate::pb::yadgar::wiki::v1::*;
use crate::project_arm::ProjectArm;
use crate::sql::tel_scope;

/// This service's name, on every telemetry record and on the rotation watcher's
/// gauges. ONE spelling, because a dashboard selects on it.
pub const SERVICE: &str = "wiki-db";

/// The largest request this server decodes, in bytes: tonic's own default,
/// 4 MiB, written down so that a tonic upgrade cannot move it unseen (as
/// `wiki`'s `service::MAX_DECODING_MESSAGE_BYTES` does). The bounded fields of
/// one request peak near 1.07 MB; only a caller that bypasses the gateway
/// can reach the cap (yaadgaar 1290).
pub const MAX_DECODING_MESSAGE_BYTES: usize = 4_194_304; // ADR-0569-EXCEPTION(CB): contract bound, not a knob — tonic's default decoding limit, written down.

pub struct WikiDb {
    pub(crate) pool: PgPool,
    /// Whether the PROJECT read arm is on, from the chart (WO18 (g)).
    pub(crate) project_arm: ProjectArm,
}

impl WikiDb {
    pub fn new(pool: PgPool, project_arm: ProjectArm) -> Self {
        Self { pool, project_arm }
    }

    /// The gRPC service for this handler: the ONE place the message limit is
    /// set, so `main` and the tests serve the same thing (queue-db's
    /// `into_server`).
    pub fn into_server(self) -> WikiDbServiceServer<Self> {
        WikiDbServiceServer::new(self).max_decoding_message_size(MAX_DECODING_MESSAGE_BYTES)
    }

    /// The pool every RPC runs its one transaction on (D5).
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// What every handler records. `rows` is the one field that differs: the row
/// count for a list is the LIST, not one.
fn envelope<T: prost::Message + std::fmt::Debug>(response: &T, rows: u32) -> Outcome {
    Outcome {
        status: "OK",
        payload: format!("{response:?}"),
        encoded_bytes: Some(prost::Message::encoded_len(response) as u64),
        class: Class::Envelope,
        rows,
        ..Default::default()
    }
}

#[tonic::async_trait]
impl WikiDbService for WikiDb {
    async fn create_wiki_page(
        &self,
        request: Request<CreateWikiPageRequest>,
    ) -> Result<Response<CreateWikiPageResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "CreateWikiPage",
            Kind::Write,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.create(req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn update_wiki_page(
        &self,
        request: Request<UpdateWikiPageRequest>,
    ) -> Result<Response<UpdateWikiPageResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "UpdateWikiPage",
            Kind::Write,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.update(req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn get_wiki_page(
        &self,
        request: Request<GetWikiPageRequest>,
    ) -> Result<Response<GetWikiPageResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(SERVICE, "GetWikiPage", Kind::Read, tel_scope(&req.scope));
        call.run(
            async move { self.get(req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn batch_get_wiki_pages(
        &self,
        request: Request<BatchGetWikiPagesRequest>,
    ) -> Result<Response<BatchGetWikiPagesResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "BatchGetWikiPages",
            Kind::Read,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.batch_get(req, deadline).await },
            |r| envelope(r, r.pages.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn delete_wiki_page(
        &self,
        request: Request<DeleteWikiPageRequest>,
    ) -> Result<Response<DeleteWikiPageResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "DeleteWikiPage",
            Kind::Write,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.delete(req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn list_wiki_pages(
        &self,
        request: Request<ListWikiPagesRequest>,
    ) -> Result<Response<ListWikiPagesResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(SERVICE, "ListWikiPages", Kind::Read, tel_scope(&req.scope));
        call.run(
            async move { self.list(req, deadline).await },
            |r| envelope(r, r.pages.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn list_wiki_page_versions(
        &self,
        request: Request<ListWikiPageVersionsRequest>,
    ) -> Result<Response<ListWikiPageVersionsResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "ListWikiPageVersions",
            Kind::Read,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.list_versions(req, deadline).await },
            |r| envelope(r, r.versions.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn get_wiki_page_version(
        &self,
        request: Request<GetWikiPageVersionRequest>,
    ) -> Result<Response<GetWikiPageVersionResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "GetWikiPageVersion",
            Kind::Read,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.get_version(req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn lookup_write(
        &self,
        request: Request<LookupWriteRequest>,
    ) -> Result<Response<LookupWriteResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(SERVICE, "LookupWrite", Kind::Read, tel_scope(&req.scope));
        call.run(
            async move { self.lookup(req, deadline).await },
            |r| envelope(r, u32::from(r.outcome.is_some())),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn search_wiki_pages(
        &self,
        request: Request<SearchWikiPagesRequest>,
    ) -> Result<Response<SearchWikiPagesResponse>, Status> {
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "SearchWikiPages",
            Kind::Read,
            tel_scope(&req.scope),
        );
        call.run(
            async move { not_built("SearchWikiPages") },
            |r: &SearchWikiPagesResponse| envelope(r, r.hits.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn get_wiki_page_section(
        &self,
        request: Request<GetWikiPageSectionRequest>,
    ) -> Result<Response<GetWikiPageSectionResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "GetWikiPageSection",
            Kind::Read,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.section(req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }
}

/// `SearchWikiPages` (W8, yaadgaar 788), which proto v21.0.0 declares and
/// this build does not serve yet: W9 (yaadgaar 789) builds it with the chunk
/// table. It answers `UNIMPLEMENTED` and reads nothing, not even the scope: the
/// answer a server gave for this path before it vendored v21.0.0, so the wire
/// does not move. The handler still opens its `Call` (D67), so a call to it is
/// recorded.
fn not_built<T>(rpc: &str) -> Result<T, Status> {
    Err(Status::unimplemented(format!(
        "{rpc} is not served by this wiki-db build: W9 (yaadgaar 789) is not built yet"
    )))
}
