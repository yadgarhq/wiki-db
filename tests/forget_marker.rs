//! The forget marker (wiki plan WO10 (f2), ADR-1918, yaadgaar #1505):
//! `DeleteWikiPage` leaves `forget_enqueued_at` NULL, `ListPendingForgets`
//! lists the tombstones whose marker is NULL, and `RecordForgetEnqueued` sets
//! it. Both verbs admit the `wiki-caller` leaf and no other.
//!
//! The handlers read the caller's common name off the TLS session and hand it
//! to [`WikiDb::pending_forgets`] and [`WikiDb::record_forget`]; these tests
//! call those two with the name stated, so the gate and the statement are both
//! exercised without a TLS session. `tests/rpcs.rs` holds the wire half: a
//! call with no leaf answers `PERMISSION_DENIED`.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_dial::Deadline;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;
use yadgar_wiki_db::service::WIKI_CALLER;

/// The list and record calls, as wiki's forget loop makes them.
trait Forget {
    async fn pending(
        &self,
        size: i32,
        token: &str,
    ) -> Result<ListPendingForgetsResponse, tonic::Status>;
    async fn record(&self, id: &str, version: u64) -> Result<(), tonic::Status>;
    async fn marker_set(&self, id: &str) -> bool;
}
impl Forget for World {
    async fn pending(
        &self,
        size: i32,
        token: &str,
    ) -> Result<ListPendingForgetsResponse, tonic::Status> {
        self.db
            .pending_forgets(
                Some(WIKI_CALLER),
                ListPendingForgetsRequest {
                    page_size: size,
                    page_token: token.into(),
                },
                Deadline::none(),
            )
            .await
    }
    async fn record(&self, id: &str, version: u64) -> Result<(), tonic::Status> {
        self.db
            .record_forget(
                Some(WIKI_CALLER),
                RecordForgetEnqueuedRequest {
                    id: id.into(),
                    version,
                },
                Deadline::none(),
            )
            .await
            .map(|_| ())
    }
    async fn marker_set(&self, id: &str) -> bool {
        sqlx::query_scalar("SELECT forget_enqueued_at IS NOT NULL FROM wiki_page WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .expect("marker")
    }
}

fn ids(r: &ListPendingForgetsResponse) -> Vec<(String, u64)> {
    r.pages.iter().map(|p| (p.id.clone(), p.version)).collect()
}

#[tokio::test]
async fn a_delete_leaves_the_marker_null() {
    let world = World::fresh("wiki_db_forget_delete_null").await;
    let id = world.created(&s1(), runbook()).await;
    world.delete(&s1(), &id, 1).await.expect("delete");
    assert_eq!(world.stored_state(&id).await, (1, true));
    assert!(!world.marker_set(&id).await, "the delete leaves it NULL");
}

#[tokio::test]
async fn a_keyed_replay_of_a_delete_leaves_a_set_marker_unchanged() {
    let world = World::fresh("wiki_db_forget_replay").await;
    let id = world.created(&s1(), runbook()).await;
    world
        .delete_with(&s1(), &id, 1, "k4", Vec::new())
        .await
        .expect("delete");
    world.record(&id, 1).await.expect("record");
    let before: String =
        sqlx::query_scalar("SELECT forget_enqueued_at::text FROM wiki_page WHERE id = $1")
            .bind(&id)
            .fetch_one(&world.pool)
            .await
            .expect("marker");
    world
        .delete_with(&s1(), &id, 1, "k4", Vec::new())
        .await
        .expect("the repeat replays");
    let after: String =
        sqlx::query_scalar("SELECT forget_enqueued_at::text FROM wiki_page WHERE id = $1")
            .bind(&id)
            .fetch_one(&world.pool)
            .await
            .expect("marker");
    assert_eq!(before, after);
}

#[tokio::test]
async fn the_list_returns_only_tombstones_whose_marker_is_null() {
    let world = World::fresh("wiki_db_forget_list_only_null").await;
    let live = world.created(&s1(), runbook()).await;
    let pending = world.created(&s1(), runbook()).await;
    let marked = world.created(&s1(), runbook()).await;
    world.edited(&s1(), &pending, 1, "c2").await;
    world.delete(&s1(), &pending, 2).await.expect("delete");
    world.delete(&s1(), &marked, 1).await.expect("delete");
    world.record(&marked, 1).await.expect("record");

    let page = world.pending(0, "").await.expect("list");
    assert_eq!(ids(&page), vec![(pending.clone(), 2)]);
    assert!(page.next_page_token.is_empty());
    let _ = live;

    world.record(&pending, 2).await.expect("record");
    let page = world.pending(0, "").await.expect("list");
    assert!(page.pages.is_empty(), "a set marker is never listed");
}

#[tokio::test]
async fn the_list_reads_across_projects() {
    let world = World::fresh("wiki_db_forget_list_projects").await;
    let a = world.created(&s1(), runbook()).await;
    let b = world.created(&u2_in(P_B), runbook()).await;
    world.delete(&s1(), &a, 1).await.expect("delete a");
    world.delete(&u2_in(P_B), &b, 1).await.expect("delete b");
    let page = world.pending(0, "").await.expect("list");
    let mut want = vec![(a, 1), (b, 1)];
    want.sort();
    assert_eq!(ids(&page), want);
}

#[tokio::test]
async fn five_tombstones_page_in_id_order_two_at_a_time() {
    let world = World::fresh("wiki_db_forget_list_pages").await;
    let mut all = Vec::new();
    for _ in 0..5 {
        let id = world.created(&s1(), runbook()).await;
        world.delete(&s1(), &id, 1).await.expect("delete");
        all.push((id, 1));
    }
    all.sort();
    let mut seen = Vec::new();
    let mut token = String::new();
    let mut pages = 0;
    loop {
        let page = world.pending(2, &token).await.expect("list");
        pages += 1;
        assert!(page.pages.len() <= 2);
        seen.extend(ids(&page));
        if page.next_page_token.is_empty() {
            break;
        }
        token = page.next_page_token;
    }
    assert_eq!(pages, 3);
    assert_eq!(seen, all);
}

#[tokio::test]
async fn a_negative_page_size_and_a_nul_token_are_refused() {
    let world = World::fresh("wiki_db_forget_list_refusals").await;
    let negative = world.pending(-1, "").await.expect_err("negative");
    assert_eq!(negative.code(), Code::InvalidArgument);
    let nul = world.pending(0, "a\0b").await.expect_err("nul");
    assert_eq!(nul.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn record_refuses_a_live_page_another_version_and_an_unknown_id() {
    let world = World::fresh("wiki_db_forget_record_refusals").await;
    let live = world.created(&s1(), runbook()).await;
    let live_err = world.record(&live, 1).await.expect_err("live");
    assert_eq!(live_err.code(), Code::FailedPrecondition);
    assert!(!world.marker_set(&live).await);

    let gone = world.created(&s1(), runbook()).await;
    world.delete(&s1(), &gone, 1).await.expect("delete");
    let other = world.record(&gone, 2).await.expect_err("version");
    assert_eq!(other.code(), Code::FailedPrecondition);
    assert!(!world.marker_set(&gone).await);

    let unknown = world
        .record("yadgar:wiki:0192f3c1-8a4e-7c2d-9b11-000000000000", 1)
        .await
        .expect_err("unknown");
    assert_eq!(unknown.code(), Code::NotFound);

    let empty = world.record("", 1).await.expect_err("empty");
    assert_eq!(empty.code(), Code::InvalidArgument);
    let zero = world.record(&gone, 0).await.expect_err("zero");
    assert_eq!(zero.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn record_is_idempotent_and_keeps_the_first_time() {
    let world = World::fresh("wiki_db_forget_record_twice").await;
    let id = world.created(&s1(), runbook()).await;
    world.delete(&s1(), &id, 1).await.expect("delete");
    world.record(&id, 1).await.expect("first");
    world
        .set(
            &id,
            "forget_enqueued_at = TIMESTAMPTZ '2026-01-01 00:00:00+00'",
        )
        .await;
    world.record(&id, 1).await.expect("the repeat is OK");
    let kept: bool = sqlx::query_scalar(
        "SELECT forget_enqueued_at = TIMESTAMPTZ '2026-01-01 00:00:00+00' FROM wiki_page \
         WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&world.pool)
    .await
    .expect("marker");
    assert!(kept, "the marker keeps its first time");
}

#[tokio::test]
async fn both_verbs_refuse_any_other_caller() {
    let world = World::fresh("wiki_db_forget_gate").await;
    for caller in [None, Some("heat-caller"), Some("wiki-caller-x")] {
        let list = world
            .db
            .pending_forgets(
                caller,
                ListPendingForgetsRequest::default(),
                Deadline::none(),
            )
            .await
            .expect_err("gated");
        assert_eq!(list.code(), Code::PermissionDenied, "{caller:?}");
        let record = world
            .db
            .record_forget(
                caller,
                RecordForgetEnqueuedRequest::default(),
                Deadline::none(),
            )
            .await
            .expect_err("gated");
        assert_eq!(record.code(), Code::PermissionDenied, "{caller:?}");
    }
}
