//! W4 served nine `WikiDbService` RPCs (W3 served four); W9 adds
//! `GetWikiPageSection` and `SearchWikiPages`, so all eleven are served.
//!
//! **OVER THE WIRE, AND WITH THE SERVICE'S OWN MESSAGE.** A server that never
//! registered `WikiDbService` answers `UNIMPLEMENTED` for every path, so each
//! RPC is sent no scope and must answer wiki-db's own scope refusal, before
//! the lazy pool is touched.

use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::Channel;
use tonic::{Code, Request};
use tonic_prost::ProstCodec;

use yadgar_wiki_db::boot;
use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbServiceServer;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;
use yadgar_wiki_db::project_arm::ProjectArm;
use yadgar_wiki_db::service::WikiDb;

const LIMIT_VARS: [(&str, &str); 5] = [
    ("LISTEN_MAX_CONCURRENT_STREAMS", "256"),
    ("LISTEN_KEEPALIVE_INTERVAL_SECS", "30"),
    ("LISTEN_KEEPALIVE_TIMEOUT_SECS", "10"),
    ("LISTEN_MAX_HEADER_LIST_BYTES", "16384"),
    ("LISTEN_MAX_CONNECTION_AGE_SECS", "1800"),
];

/// The server `main` builds, cleartext, on an ephemeral loopback port.
async fn serve() -> Channel {
    let limits = boot::limits(|key| {
        LIMIT_VARS
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_string())
    })
    .expect("limits");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .expect("a lazy pool opens no connection");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let router = boot::server(None, &limits)
        .expect("cleartext server")
        .add_service(WikiDbServiceServer::new(WikiDb::new(pool, ProjectArm::Off)));
    tokio::spawn(async move {
        let _ = router
            .serve_with_incoming(TcpListenerStream::new(listener))
            .await;
    });
    tokio::time::timeout(
        Duration::from_secs(10),
        Channel::from_shared(format!("http://127.0.0.1:{port}"))
            .expect("uri")
            .connect(),
    )
    .await
    .expect("connect in time")
    .expect("connect")
}

async fn call<Req>(channel: &Channel, rpc: &'static str, req: Req) -> tonic::Status
where
    Req: prost::Message + Send + Sync + 'static,
{
    let mut grpc = tonic::client::Grpc::new(channel.clone());
    grpc.ready().await.expect("ready");
    let path = PathAndQuery::from_maybe_shared(format!("/yadgar.wiki.v1.WikiDbService/{rpc}"))
        .expect("path");
    let codec: ProstCodec<Req, ()> = ProstCodec::default();
    grpc.unary(Request::new(req), path, codec)
        .await
        .expect_err(rpc)
}

#[tokio::test]
async fn every_rpc_is_served_and_refuses_a_request_with_no_scope() {
    let channel = serve().await;
    let served = [
        (
            "CreateWikiPage",
            call(&channel, "CreateWikiPage", CreateWikiPageRequest::default()).await,
        ),
        (
            "UpdateWikiPage",
            call(&channel, "UpdateWikiPage", UpdateWikiPageRequest::default()).await,
        ),
        (
            "GetWikiPage",
            call(&channel, "GetWikiPage", GetWikiPageRequest::default()).await,
        ),
        (
            "BatchGetWikiPages",
            call(
                &channel,
                "BatchGetWikiPages",
                BatchGetWikiPagesRequest::default(),
            )
            .await,
        ),
        (
            "DeleteWikiPage",
            call(&channel, "DeleteWikiPage", DeleteWikiPageRequest::default()).await,
        ),
        (
            "ListWikiPages",
            call(&channel, "ListWikiPages", ListWikiPagesRequest::default()).await,
        ),
        (
            "ListWikiPageVersions",
            call(
                &channel,
                "ListWikiPageVersions",
                ListWikiPageVersionsRequest::default(),
            )
            .await,
        ),
        (
            "GetWikiPageVersion",
            call(
                &channel,
                "GetWikiPageVersion",
                GetWikiPageVersionRequest::default(),
            )
            .await,
        ),
        (
            "LookupWrite",
            call(&channel, "LookupWrite", LookupWriteRequest::default()).await,
        ),
        (
            "GetWikiPageSection",
            call(
                &channel,
                "GetWikiPageSection",
                GetWikiPageSectionRequest::default(),
            )
            .await,
        ),
        (
            "SearchWikiPages",
            call(
                &channel,
                "SearchWikiPages",
                SearchWikiPagesRequest::default(),
            )
            .await,
        ),
    ];
    assert_eq!(served.len(), 11, "W9 serves all eleven RPCs");
    for (rpc, status) in &served {
        assert_eq!(status.code(), Code::InvalidArgument, "{rpc}: {status:?}");
        assert!(status.message().contains("scope"), "{rpc}: {status:?}");
    }
}

/// The forget-marker verbs (WO10 (f2), yaadgaar #1505) carry no Scope; they
/// admit the `wiki-caller` leaf and no other. A cleartext call presents no
/// leaf, so each answers PERMISSION_DENIED naming the leaf it wants, before
/// the lazy pool is touched.
#[tokio::test]
async fn the_forget_marker_verbs_refuse_a_call_with_no_client_leaf() {
    let channel = serve().await;
    let served = [
        (
            "ListPendingForgets",
            call(
                &channel,
                "ListPendingForgets",
                ListPendingForgetsRequest::default(),
            )
            .await,
        ),
        (
            "RecordForgetEnqueued",
            call(
                &channel,
                "RecordForgetEnqueued",
                RecordForgetEnqueuedRequest::default(),
            )
            .await,
        ),
    ];
    for (rpc, status) in &served {
        assert_eq!(status.code(), Code::PermissionDenied, "{rpc}: {status:?}");
        assert!(
            status.message().contains("wiki-caller"),
            "{rpc}: {status:?}"
        );
    }
}
