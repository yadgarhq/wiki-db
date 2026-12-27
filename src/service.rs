//! `WikiDbService`: the RPC surface and its instrumentation.
//!
//! W3 serves `CreateWikiPage` and the three reads (`GetWikiPage`,
//! `BatchGetWikiPages`, `ListWikiPages`); the operations live next door, in
//! `write` and `read`, because what a handler does HERE is read the caller's
//! deadline, start a `Call`, hand off, and record what came back. W4 serves
//! `UpdateWikiPage`, `DeleteWikiPage`, the two history reads and `LookupWrite`
//! (`plans/the-wiki-module.md`); until then they answer `UNIMPLEMENTED`.
//!
//! **RECORDED EVEN THOUGH IT DOES NOTHING.** A call that reaches a stub is a
//! call a dashboard must see, and a caller wired before W4 lands is exactly
//! the one worth noticing (D67).

use sqlx::PgPool;
use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use crate::pb::yadgar::common::v1::Scope;
use crate::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService;
use crate::pb::yadgar::wiki::v1::*;
use crate::project_arm::ProjectArm;
use crate::sql::tel_scope;

/// This service's name, on every telemetry record and on the rotation watcher's
/// gauges. ONE spelling, because a dashboard selects on it.
pub const SERVICE: &str = "wiki-db";

pub struct WikiDb {
    pub(crate) pool: PgPool,
    /// Whether the PROJECT read arm is on, from the chart (WO18 (g)).
    pub(crate) project_arm: ProjectArm,
}

impl WikiDb {
    pub fn new(pool: PgPool, project_arm: ProjectArm) -> Self {
        Self { pool, project_arm }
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

/// The refusal every W2 RPC answers. It names the RPC, so a caller (and
/// `tests/rpcs.rs`) can tell this module's stub from a server that does not
/// serve `WikiDbService` at all, which answers `UNIMPLEMENTED` too.
fn not_yet(rpc: &str) -> Status {
    Status::unimplemented(format!(
        "WikiDbService.{rpc} is not implemented in this wiki-db release (W4 serves it)"
    ))
}

/// Start the record, answer the stub refusal, and close the record with it.
async fn stub<T: prost::Message + std::fmt::Debug>(
    rpc: &'static str,
    kind: Kind,
    scope: &Option<Scope>,
) -> Result<Response<T>, Status> {
    let call = Call::start(SERVICE, rpc, kind, tel_scope(scope));
    call.run(
        async move { Err::<T, Status>(not_yet(rpc)) },
        |r| envelope(r, 0),
        status_name,
    )
    .await
    .map(Response::new)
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
        stub("UpdateWikiPage", Kind::Write, &request.get_ref().scope).await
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
        stub("DeleteWikiPage", Kind::Write, &request.get_ref().scope).await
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
        stub("ListWikiPageVersions", Kind::Read, &request.get_ref().scope).await
    }

    async fn get_wiki_page_version(
        &self,
        request: Request<GetWikiPageVersionRequest>,
    ) -> Result<Response<GetWikiPageVersionResponse>, Status> {
        stub("GetWikiPageVersion", Kind::Read, &request.get_ref().scope).await
    }

    async fn lookup_write(
        &self,
        request: Request<LookupWriteRequest>,
    ) -> Result<Response<LookupWriteResponse>, Status> {
        stub("LookupWrite", Kind::Read, &request.get_ref().scope).await
    }
}
