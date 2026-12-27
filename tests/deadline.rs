//! ADR-1019: the caller's deadline bounds this module's pool acquire. With
//! every connection held, a call carrying `grpc-timeout` answers
//! `DEADLINE_EXCEEDED` from wiki-db itself, inside the caller's time, and
//! not `UNAVAILABLE` after the pool's own ceiling.

mod support;

use std::time::{Duration, Instant};

use support::wiki::*;
use support::World;
use tonic::{Code, Request};
use yadgar_wiki_db::pb::yadgar::common::v1::Idempotency;
use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService as _;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;

/// Far above the caller's deadline, so an answer in time can only have come
/// from the deadline.
const CEILING: Duration = Duration::from_secs(10);
const CALLER: Duration = Duration::from_secs(1);
const MARGIN: Duration = Duration::from_millis(500);

fn timed<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.set_timeout(CALLER);
    request
}

#[tokio::test]
async fn with_every_connection_held_get_and_create_answer_deadline_exceeded_in_time() {
    let world = World::exhaustible("wiki_db_deadline_acquire", CEILING).await;
    let id = world.created(&s1(), runbook()).await;
    let held = (
        world.pool.acquire().await.expect("first"),
        world.pool.acquire().await.expect("second"),
    );

    let mut seen = Vec::new();
    macro_rules! run {
        ($rpc:literal, $call:expr) => {{
            let started = Instant::now();
            let status = $call
                .await
                .expect_err(concat!($rpc, " answered with the pool held"));
            seen.push(($rpc, status, started.elapsed()));
        }};
    }
    run!(
        "GetWikiPage",
        world.db.get_wiki_page(timed(GetWikiPageRequest {
            scope: Some(s1()),
            id: id.clone(),
        }))
    );
    run!(
        "CreateWikiPage",
        world.db.create_wiki_page(timed(CreateWikiPageRequest {
            idempotency: Some(Idempotency { key: "k".into() }),
            scope: Some(s1()),
            page: Some(runbook()),
        }))
    );
    run!(
        "BatchGetWikiPages",
        world
            .db
            .batch_get_wiki_pages(timed(BatchGetWikiPagesRequest {
                scope: Some(s1()),
                ids: vec![id],
            }))
    );
    run!(
        "ListWikiPages",
        world.db.list_wiki_pages(timed(ListWikiPagesRequest {
            scope: Some(s1()),
            ..Default::default()
        }))
    );
    drop(held);

    for (rpc, status, took) in seen {
        assert_eq!(status.code(), Code::DeadlineExceeded, "{rpc}: {status:?}");
        assert!(took < CALLER + MARGIN, "{rpc} took {took:?}");
    }
    assert_eq!(world.rows().await, 1, "the timed-out create wrote nothing");
}

#[tokio::test]
async fn without_a_deadline_the_call_waits_for_a_free_connection() {
    let world = World::exhaustible("wiki_db_deadline_none", CEILING).await;
    let id = world.created(&s1(), runbook()).await;
    let first = world.pool.acquire().await.expect("first");
    let second = world.pool.acquire().await.expect("second");
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(first);
        second
    });
    world
        .get(&s1(), &id)
        .await
        .expect("answered once a connection is free");
    drop(release.await.expect("join"));
}
