//! `GetWikiPage`: by URN under the read predicate. Deleted, unknown or out of
//! reach is `NOT_FOUND` (D26).

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::Visibility;

#[tokio::test]
async fn a_soft_deleted_page_is_not_found_for_its_owner() {
    let world = World::fresh("wiki_db_read_deleted").await;
    let id = world.created(&s1(), runbook()).await;
    world.get(&s1(), &id).await.expect("live");
    world.set(&id, "deleted_at = now()").await;
    assert_eq!(
        world.get(&s1(), &id).await.unwrap_err().code(),
        Code::NotFound
    );
    assert!(world.batch(&s1(), &[id]).await.expect("OK").is_empty());
    assert!(world
        .list(&s1(), 0, "")
        .await
        .expect("list")
        .pages
        .is_empty());
}

#[tokio::test]
async fn an_unknown_id_is_not_found() {
    let world = World::fresh("wiki_db_read_unknown").await;
    let status = world
        .get(&s1(), "yadgar:wiki:00000000-0000-7000-8000-000000000000")
        .await
        .expect_err("no row");
    assert_eq!(status.code(), Code::NotFound);
}

#[tokio::test]
async fn a_private_page_is_not_found_for_another_user_in_the_project() {
    let world = World::fresh("wiki_db_read_private").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Private, ""))
        .await;
    world.get(&s1(), &id).await.expect("the owner reads it");
    assert_eq!(
        world.get(&u2_in(P_A), &id).await.unwrap_err().code(),
        Code::NotFound
    );
}

#[tokio::test]
async fn the_returned_meta_is_the_stored_envelope() {
    let world = World::fresh("wiki_db_read_meta").await;
    let created = world
        .create(&s1(), runbook())
        .await
        .expect("create")
        .meta
        .expect("meta");
    let read = world
        .get(&s1(), &created.id)
        .await
        .expect("get")
        .meta
        .expect("meta");
    assert_eq!(read, created);
}
