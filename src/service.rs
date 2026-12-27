//! `WikiDbService`: the RPC surface and its instrumentation.
//!
//! W3 serves `CreateWikiPage` and the three reads (`GetWikiPage`,
//! `BatchGetWikiPages`, `ListWikiPages`). W4 serves `UpdateWikiPage`,
//! `DeleteWikiPage`, the two history reads (`ListWikiPageVersions`,
//! `GetWikiPageVersion`) and `LookupWrite` (`plans/the-wiki-module.md`). The
//! operations live next door, in `write`, `read`, `history` and `lookup`,
//! because what a handler does HERE is read the caller's deadline, start a
//! `Call`, hand off, and record what came back.
//!
//! **THE W4 HANDLERS RECORD NO BODY (yaadgaar #1247).** W3's [`envelope`]
//! writes the whole response into the D67 record, which for `GetWikiPage` is
//! the page content. That rule is open in #1247 and W3's handlers are outside
//! W4's fence, so they keep it. The five W4 handlers record [`bodiless`]: the
//! encoded size and the row count, never a field a user wrote.
//! `GetWikiPageVersion` alone could carry up to 1 MiB of old content.

use sqlx::PgPool;
use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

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

/// What every W4 handler records: [`envelope`] without the body. The payload
/// names the message type and nothing a user wrote (#1247).
fn bodiless<T: prost::Message>(response: &T, rows: u32) -> Outcome {
    let name = std::any::type_name::<T>();
    let name = name.rsplit("::").next().unwrap_or(name);
    Outcome {
        status: "OK",
        payload: format!("{name} (body not recorded)"),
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
            |r| bodiless(r, 1),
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
            |r| bodiless(r, 1),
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
            |r| bodiless(r, r.versions.len() as u32),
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
            |r| bodiless(r, 1),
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
            |r| bodiless(r, u32::from(r.outcome.is_some())),
            status_name,
        )
        .await
        .map(Response::new)
    }
}
