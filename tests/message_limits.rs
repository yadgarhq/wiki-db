//! The gRPC request size cap wiki-db serves with, and the Scope bounds that
//! refuse before any database work (yaadgaar 1290).
//!
//! The REAL server (`WikiDb::into_server`, as `main` serves it) runs over a
//! lazy pool that never connects, so every refusal here is proven to happen
//! BEFORE a connection is taken: a request that reached the pool would answer
//! `UNAVAILABLE` or `INTERNAL`, not what these tests pin.
//!
//! Tonic 0.14 answers a decode over the cap with `OUT_OF_RANGE`.

use std::time::Duration;

use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Server};
use tonic::{Code, Request};
use tonic_prost::ProstCodec;

use yadgar_wiki_db::pb::yadgar::common::v1::Scope;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;
use yadgar_wiki_db::project_arm::ProjectArm;
use yadgar_wiki_db::service::{WikiDb, MAX_DECODING_MESSAGE_BYTES};

async fn serve() -> Channel {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(2))
        .connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")
        .expect("a lazy pool opens no connection");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let router = Server::builder().add_service(WikiDb::new(pool, ProjectArm::Off).into_server());
    tokio::spawn(async move {
        let _ = router
            .serve_with_incoming(TcpListenerStream::new(listener))
            .await;
    });
    Channel::from_shared(format!("http://127.0.0.1:{port}"))
        .expect("uri")
        .connect()
        .await
        .expect("connect")
}

async fn call<Req>(channel: &Channel, rpc: &'static str, req: Req) -> tonic::Status
where
    Req: prost::Message + Send + Sync + 'static,
{
    let mut grpc = tonic::client::Grpc::new(channel.clone()).max_encoding_message_size(usize::MAX);
    grpc.ready().await.expect("ready");
    let path = PathAndQuery::from_maybe_shared(format!("/yadgar.wiki.v1.WikiDbService/{rpc}"))
        .expect("path");
    let codec: ProstCodec<Req, ()> = ProstCodec::default();
    grpc.unary(Request::new(req), path, codec)
        .await
        .expect_err(rpc)
}

/// A `GetWikiPageRequest` with no scope whose encoding is exactly `bytes`.
fn request_of_encoded_len(bytes: usize) -> GetWikiPageRequest {
    let mut request = GetWikiPageRequest::default();
    let mut padding = bytes.saturating_sub(prost::Message::encoded_len(&request));
    loop {
        request.id = "a".repeat(padding);
        let have = prost::Message::encoded_len(&request);
        if have == bytes {
            return request;
        }
        padding = padding + bytes - have;
    }
}

fn scope() -> Scope {
    Scope {
        user_id: "yadgar:user:u".into(),
        project_id: "yadgar:project:p".into(),
        ..Default::default()
    }
}

#[test]
fn the_cap_is_tonics_default_4_mib_written_down() {
    assert_eq!(MAX_DECODING_MESSAGE_BYTES, 4_194_304);
}

#[tokio::test]
async fn a_request_over_the_cap_is_refused_out_of_range() {
    let channel = serve().await;
    let status = call(
        &channel,
        "GetWikiPage",
        request_of_encoded_len(MAX_DECODING_MESSAGE_BYTES + 1),
    )
    .await;
    assert_eq!(status.code(), Code::OutOfRange, "{status:?}");
}

#[tokio::test]
async fn a_request_at_the_cap_is_decoded_and_reaches_the_handler() {
    let channel = serve().await;
    let status = call(
        &channel,
        "GetWikiPage",
        request_of_encoded_len(MAX_DECODING_MESSAGE_BYTES),
    )
    .await;
    // Decoded; the handler then refuses the missing scope on its own merits.
    assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
    assert!(status.message().contains("scope is required"), "{status:?}");
}

#[tokio::test]
async fn an_over_bound_scope_field_is_refused_before_any_database_work() {
    let channel = serve().await;
    let over: [(&str, Scope); 5] = [
        (
            "scope.team_ids",
            Scope {
                team_ids: vec!["t".into(); 257],
                ..scope()
            },
        ),
        (
            "scope.team_ids",
            Scope {
                team_ids: vec!["t".repeat(97)],
                ..scope()
            },
        ),
        (
            "scope.request_id",
            Scope {
                request_id: "r".repeat(129),
                ..scope()
            },
        ),
        (
            "scope.instance_id",
            Scope {
                instance_id: "i".repeat(129),
                ..scope()
            },
        ),
        (
            "scope.project_ids",
            Scope {
                project_ids: vec![
                    "yadgar:project:p".into(),
                    format!("yadgar:project:{}", "p".repeat(241)),
                ],
                ..scope()
            },
        ),
    ];
    for (field, s) in over {
        let read = call(
            &channel,
            "GetWikiPage",
            GetWikiPageRequest {
                scope: Some(s.clone()),
                id: "x".into(),
            },
        )
        .await;
        let write = call(
            &channel,
            "DeleteWikiPage",
            DeleteWikiPageRequest {
                scope: Some(s),
                id: "x".into(),
                ..Default::default()
            },
        )
        .await;
        for (rpc, status) in [("GetWikiPage", read), ("DeleteWikiPage", write)] {
            assert_eq!(
                status.code(),
                Code::InvalidArgument,
                "{rpc} {field}: {status:?}"
            );
            assert!(
                status.message().contains(field),
                "{rpc} {field}: {status:?}"
            );
        }
    }
}
