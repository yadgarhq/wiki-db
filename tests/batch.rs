//! `BatchGetWikiPages`: sparse, matched by id, capped at 500 ids, and bounded
//! at 4,194,304 encoded bytes (D56).

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::wiki::v1::WikiPage;

#[tokio::test]
async fn a_batch_returns_the_found_ids_only_and_ok() {
    let world = World::fresh("wiki_db_batch_sparse").await;
    let p1 = world.created(&s1(), runbook()).await;
    let _p2 = world.created(&s1(), runbook()).await;
    let p3 = world.created(&s1(), runbook()).await;
    let got = world
        .batch(
            &s1(),
            &[p3.clone(), "yadgar:wiki:missing".into(), p1.clone()],
        )
        .await
        .expect("OK");
    let mut ids: Vec<String> = got.into_iter().map(|p| p.meta.expect("meta").id).collect();
    ids.sort();
    let mut want = vec![p1, p3];
    want.sort();
    assert_eq!(ids, want);
}

#[tokio::test]
async fn a_repeated_id_is_returned_once() {
    let world = World::fresh("wiki_db_batch_repeat").await;
    let p1 = world.created(&s1(), runbook()).await;
    let got = world.batch(&s1(), &[p1.clone(), p1]).await.expect("OK");
    assert_eq!(got.len(), 1);
}

#[tokio::test]
async fn an_empty_batch_is_an_empty_answer() {
    let world = World::fresh("wiki_db_batch_empty").await;
    assert!(world.batch(&s1(), &[]).await.expect("OK").is_empty());
}

#[tokio::test]
async fn five_hundred_and_one_ids_are_refused_and_five_hundred_are_read() {
    let world = World::fresh("wiki_db_batch_cap").await;
    let ids: Vec<String> = (0..501).map(|i| format!("yadgar:wiki:{i}")).collect();
    let status = world.batch(&s1(), &ids).await.expect_err("501");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(status.message().contains("501"), "{status:?}");
    world
        .batch(&s1(), &ids[..500])
        .await
        .expect("500 is allowed");
}

#[tokio::test]
async fn five_pages_of_1_000_000_bytes_are_resource_exhausted_naming_4_of_5() {
    let world = World::fresh("wiki_db_batch_bytes").await;
    let big = || WikiPage {
        content: "x".repeat(1_000_000),
        ..runbook()
    };
    let mut ids = Vec::new();
    for _ in 0..5 {
        ids.push(world.created(&s1(), big()).await);
    }
    let status = world.batch(&s1(), &ids).await.expect_err("5 MB");
    assert_eq!(status.code(), Code::ResourceExhausted);
    assert!(status.message().contains("4 of 5"), "{status:?}");
    assert_eq!(
        world.batch(&s1(), &ids[..4]).await.expect("four fit").len(),
        4
    );
}
