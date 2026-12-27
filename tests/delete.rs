//! `DeleteWikiPage`: soft, owner only, with `expect_version` (plan, Behaviour
//! "Delete"; D26). No version row is written, and the version does not move,
//! so the page row still equals its head version row.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::Visibility;

#[tokio::test]
async fn a_delete_hides_the_page_and_its_history_and_keeps_the_version_rows() {
    let world = World::fresh("wiki_db_delete_hides").await;
    let id = world.created(&s1(), runbook()).await;
    world.edited(&s1(), &id, 1, "c2").await;
    world.edited(&s1(), &id, 2, "c3").await;

    world.delete(&s1(), &id, 3).await.expect("delete");

    let get = world.get(&s1(), &id).await.expect_err("deleted");
    assert_eq!(get.code(), Code::NotFound);
    let list = world
        .versions(&s1(), &id, 0, "")
        .await
        .expect_err("deleted");
    assert_eq!(list.code(), Code::NotFound);
    let version = world.get_version(&s1(), &id, 1).await.expect_err("deleted");
    assert_eq!(version.code(), Code::NotFound);

    assert_eq!(
        world.stored_state(&id).await,
        (3, true),
        "deleted_at is set; the version does not move"
    );
    assert_eq!(
        world.version_rows(&id).await.len(),
        3,
        "no row written or removed"
    );
    world.assert_head_row_equals_page(&id).await;
}

#[tokio::test]
async fn a_deleted_page_refuses_update_and_delete() {
    let world = World::fresh("wiki_db_delete_refuses").await;
    let id = world.created(&s1(), runbook()).await;
    world.delete(&s1(), &id, 1).await.expect("delete");

    let update = world
        .update(&s1(), &id, 1, content("c2"), &["content"])
        .await
        .expect_err("deleted");
    assert_eq!(update.code(), Code::FailedPrecondition);
    let delete = world.delete(&s1(), &id, 1).await.expect_err("deleted");
    assert_eq!(delete.code(), Code::FailedPrecondition);
    assert_eq!(world.version_rows(&id).await.len(), 1);
}

#[tokio::test]
async fn a_repeated_delete_with_the_same_key_replays_ok() {
    let world = World::fresh("wiki_db_delete_replay").await;
    let id = world.created(&s1(), runbook()).await;
    world
        .delete_with(&s1(), &id, 1, "k4", Vec::new())
        .await
        .expect("delete");
    world
        .delete_with(&s1(), &id, 1, "k4", Vec::new())
        .await
        .expect("the repeat replays");
    // Another key at the same version meets the deleted row: the CAS refusal.
    let other = world.delete(&s1(), &id, 1).await.expect_err("deleted");
    assert_eq!(other.code(), Code::FailedPrecondition);
}

#[tokio::test]
async fn a_team_member_who_is_not_the_owner_cannot_delete() {
    let world = World::fresh("wiki_db_delete_team_member").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Team, "t1"))
        .await;
    let mut member = u2_in(P_A);
    member.team_ids = vec!["t1".into()];
    world.get(&member, &id).await.expect("a t1 member reads it");

    let status = world.delete(&member, &id, 1).await.expect_err("owner only");
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(
        world.stored_state(&id).await,
        (1, false),
        "the row is unchanged"
    );
}

#[tokio::test]
async fn a_stale_or_missing_delete_has_the_update_refusal_text() {
    let world = World::fresh("wiki_db_delete_text").await;
    let id = world.created(&s1(), runbook()).await;
    world.edited(&s1(), &id, 1, "c2").await;
    let stale = world.delete(&s1(), &id, 1).await.expect_err("stale");
    let update = world
        .update(&s1(), &id, 1, content("c3"), &["content"])
        .await
        .expect_err("stale");
    let huge = world.delete(&s1(), &id, u64::MAX).await.expect_err("huge");
    assert_eq!(stale.code(), Code::FailedPrecondition);
    assert_eq!(huge.code(), Code::FailedPrecondition);
    assert_eq!(stale.message(), update.message());
    assert_eq!(stale.message(), huge.message());
    assert_eq!(world.stored_state(&id).await, (2, false));
}

#[tokio::test]
async fn a_31_byte_caller_fingerprint_on_delete_is_invalid_argument() {
    let world = World::fresh("wiki_db_delete_short_caller").await;
    let id = world.created(&s1(), runbook()).await;
    let status = world
        .delete_with(&s1(), &id, 1, &fresh_key(), vec![1; 31])
        .await
        .expect_err("31 bytes");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(world.stored_state(&id).await, (1, false));
}
