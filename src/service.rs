//! `WikiDbService`: the RPC surface and its instrumentation.
//!
//! W3 serves `CreateWikiPage` and the three reads (`GetWikiPage`,
//! `BatchGetWikiPages`, `ListWikiPages`). W4 serves `UpdateWikiPage`,
//! `DeleteWikiPage`, the two history reads (`ListWikiPageVersions`,
//! `GetWikiPageVersion`) and `LookupWrite`. W9 serves `SearchWikiPages` and
//! `GetWikiPageSection` (`plans/the-wiki-module.md`). The forget-marker verbs
//! `ListPendingForgets` and `RecordForgetEnqueued` serve `wiki`'s forget loop
//! (WO10 (f2), yaadgaar #1505). The operations live next door, in `write`,
//! `read`, `history`, `lookup`, `search`, `section` and `forget`,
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
use yadgar_lifecycle::serve_tls::caller_common_name;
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

/// The ONE caller the forget-marker verbs admit: wiki's client leaf (WO10
/// (f2), yaadgaar #1505). `platform` issues every client leaf with
/// `commonName: <module>-caller`.
pub const WIKI_CALLER: &str = "wiki-caller";

/// Admit `wiki-caller` only, EXACTLY, as heat-db admits `heat-caller`.
///
/// mTLS says "one of ours", not "which one": every module's leaf verifies
/// against the same authority, so verification alone admits nobody here. A
/// call with no verified leaf (`clientAuth: off`, or a direct call) is refused.
/// Only the two forget-marker verbs are gated; every other RPC is scoped by the
/// attested `Scope` it carries.
pub fn admit_wiki(caller: Option<&str>) -> Result<(), Status> {
    if caller == Some(WIKI_CALLER) {
        return Ok(());
    }
    Err(Status::permission_denied(format!(
        "the forget-marker verbs are callable by wiki only: the client certificate must name \
         {WIKI_CALLER:?}, and this one names {}. Every module's leaf verifies against the same \
         authority, so verification alone admits nobody here",
        caller.map_or_else(|| "no caller".to_string(), |c| format!("{c:?}"))
    )))
}

/// What a forget-marker record carries: those verbs have no Scope (the loop
/// has no user), so the record carries an empty one; telemetry must never be
/// the thing that fails a request (D67).
fn no_scope() -> yadgar_telemetry::observe::Scope {
    yadgar_telemetry::observe::Scope {
        request_id: String::new(),
        instance_id: String::new(),
        user_id: String::new(),
        project_id: String::new(),
    }
}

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
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "SearchWikiPages",
            Kind::Read,
            tel_scope(&req.scope),
        );
        call.run(
            async move { self.search(req, deadline).await },
            |r| envelope(r, r.hits.len() as u32),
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

    async fn list_pending_forgets(
        &self,
        request: Request<ListPendingForgetsRequest>,
    ) -> Result<Response<ListPendingForgetsResponse>, Status> {
        let deadline = Deadline::of(&request);
        let caller = caller_common_name(&request);
        let req = request.into_inner();
        let call = Call::start(SERVICE, "ListPendingForgets", Kind::Read, no_scope());
        call.run(
            async move { self.pending_forgets(caller.as_deref(), req, deadline).await },
            |r| envelope(r, r.pages.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn record_forget_enqueued(
        &self,
        request: Request<RecordForgetEnqueuedRequest>,
    ) -> Result<Response<RecordForgetEnqueuedResponse>, Status> {
        let deadline = Deadline::of(&request);
        let caller = caller_common_name(&request);
        let req = request.into_inner();
        let call = Call::start(SERVICE, "RecordForgetEnqueued", Kind::Write, no_scope());
        call.run(
            async move { self.record_forget(caller.as_deref(), req, deadline).await },
            |r| envelope(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }
}
