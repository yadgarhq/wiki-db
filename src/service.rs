//! `WikiDbService`: the RPC surface and its instrumentation.
//!
//! W2 is the skeleton: every one of the nine RPCs is served, recorded, and
//! answered `UNIMPLEMENTED`. W3 implements `CreateWikiPage` and the three reads
//! (`GetWikiPage`, `BatchGetWikiPages`, `ListWikiPages`); W4 `UpdateWikiPage`,
//! `DeleteWikiPage`, the two history reads and `LookupWrite`
//! (`plans/the-wiki-module.md`).
//!
//! **RECORDED EVEN THOUGH IT DOES NOTHING.** A call that reaches this module is
//! a call a dashboard must see, and a caller wired before W3 lands is exactly
//! the one worth noticing (D67).

use sqlx::PgPool;
use tonic::{Request, Response, Status};
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use crate::pb::yadgar::common::v1::Scope;
use crate::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService;
use crate::pb::yadgar::wiki::v1::*;

/// This service's name, on every telemetry record and on the rotation watcher's
/// gauges. ONE spelling, because a dashboard selects on it.
pub const SERVICE: &str = "wiki-db";

pub struct WikiDb {
    pool: PgPool,
}

impl WikiDb {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The pool every RPC will run its one transaction on (D5). Unused by
    /// the W2 stubs.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// Copy the scope fields a record needs, before the request is consumed.
///
/// Empty strings when the scope is absent: telemetry must never be the thing
/// that fails a request (D67).
fn tel_scope(scope: &Option<Scope>) -> yadgar_telemetry::observe::Scope {
    let field = |f: fn(&Scope) -> &String| scope.as_ref().map(f).cloned().unwrap_or_default();
    yadgar_telemetry::observe::Scope {
        request_id: field(|s| &s.request_id),
        instance_id: field(|s| &s.instance_id),
        user_id: field(|s| &s.user_id),
        project_id: field(|s| &s.project_id),
    }
}

/// What a successful call would record. No W2 call succeeds; this is the
/// shape W3 fills in.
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
        "WikiDbService.{rpc} is not implemented in this wiki-db release (W2 skeleton)"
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
        stub("CreateWikiPage", Kind::Write, &request.get_ref().scope).await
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
        stub("GetWikiPage", Kind::Read, &request.get_ref().scope).await
    }

    async fn batch_get_wiki_pages(
        &self,
        request: Request<BatchGetWikiPagesRequest>,
    ) -> Result<Response<BatchGetWikiPagesResponse>, Status> {
        stub("BatchGetWikiPages", Kind::Read, &request.get_ref().scope).await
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
        stub("ListWikiPages", Kind::Read, &request.get_ref().scope).await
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
