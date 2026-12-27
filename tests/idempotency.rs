//! D9 on `CreateWikiPage`, through `yadgar-store`'s ADR-1620 claim unit on
//! PostgreSQL (`idem::pg`). The payload is name, title, content, category,
//! tags in order, links in order, meta.visibility and meta.team_id.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::{ScopeProjectClass, Visibility};
use yadgar_wiki_db::pb::yadgar::wiki::v1::WikiPage;

async fn versions(world: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM wiki_page_version")
        .fetch_one(&world.pool)
        .await
        .expect("count")
}

#[tokio::test]
async fn the_same_key_and_payload_replays_the_first_meta_and_writes_one_row() {
    let world = World::fresh("wiki_db_idem_replay").await;
    let first = world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("first");
    let second = world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("replay");
    assert_eq!(
        first.meta, second.meta,
        "the replayed meta is identical, timestamps included"
    );
    assert_eq!(world.rows().await, 1);
    assert_eq!(versions(&world).await, 1);
}

#[tokio::test]
async fn the_same_key_with_another_payload_is_refused() {
    let world = World::fresh("wiki_db_idem_differs").await;
    world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("first");
    let cases: Vec<(&str, WikiPage)> = vec![
        (
            "content c2",
            WikiPage {
                content: "c2".into(),
                ..runbook()
            },
        ),
        (
            "tags reordered",
            WikiPage {
                tags: vec![T2.into(), T1.into()],
                ..runbook()
            },
        ),
        (
            "name",
            WikiPage {
                name: "other".into(),
                ..runbook()
            },
        ),
        (
            "title",
            WikiPage {
                title: "Other".into(),
                ..runbook()
            },
        ),
        (
            "category",
            WikiPage {
                category: "ops".into(),
                ..runbook()
            },
        ),
        (
            "links",
            WikiPage {
                links: vec!["yadgar:task:x".into()],
                ..runbook()
            },
        ),
        (
            "visibility",
            with_visibility(runbook(), Visibility::Private, ""),
        ),
        (
            "team_id",
            with_visibility(runbook(), Visibility::Team, "t1"),
        ),
    ];
    for (what, page) in cases {
        let status = world.create_keyed(&s1(), page, "k1").await.expect_err(what);
        assert_eq!(status.code(), Code::InvalidArgument, "{what}");
    }
    assert_eq!(world.rows().await, 1, "no second row exists");
}

#[tokio::test]
async fn reordered_links_differ_and_tags_split_differently_differ() {
    let world = World::fresh("wiki_db_idem_encoding").await;
    let two = WikiPage {
        links: vec!["yadgar:a:1".into(), "yadgar:b:2".into()],
        tags: vec!["ab".into()],
        ..runbook()
    };
    world.create_keyed(&s1(), two, "k1").await.expect("first");
    let swapped = WikiPage {
        links: vec!["yadgar:b:2".into(), "yadgar:a:1".into()],
        tags: vec!["ab".into()],
        ..runbook()
    };
    assert_eq!(
        world
            .create_keyed(&s1(), swapped, "k1")
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    let split = WikiPage {
        links: vec!["yadgar:a:1".into(), "yadgar:b:2".into()],
        tags: vec!["a".into(), "b".into()],
        ..runbook()
    };
    assert_eq!(
        world
            .create_keyed(&s1(), split, "k1")
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
}

#[tokio::test]
async fn an_ignored_meta_field_is_outside_the_payload() {
    let world = World::fresh("wiki_db_idem_ignored_meta").await;
    let first = world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("first");
    let with_ignored = WikiPage {
        meta: Some(yadgar_wiki_db::pb::yadgar::common::v1::Meta {
            id: "yadgar:wiki:x".into(),
            version: 9,
            ..Default::default()
        }),
        ..runbook()
    };
    let replay = world
        .create_keyed(&s1(), with_ignored, "k1")
        .await
        .expect("replay");
    assert_eq!(first.meta, replay.meta);
}

#[tokio::test]
async fn an_empty_key_records_no_claim_and_writes_twice() {
    let world = World::fresh("wiki_db_idem_empty").await;
    world
        .create_keyed(&s1(), runbook(), "")
        .await
        .expect("first");
    world
        .create_keyed(&s1(), runbook(), "")
        .await
        .expect("second");
    assert_eq!(world.rows().await, 2);
    let claims: i64 = sqlx::query_scalar("SELECT count(*) FROM wiki_write")
        .fetch_one(&world.pool)
        .await
        .expect("count");
    assert_eq!(claims, 0);
}

#[tokio::test]
async fn a_key_of_256_characters_is_refused_and_255_is_accepted() {
    let world = World::fresh("wiki_db_idem_key_bound").await;
    let status = world
        .create_keyed(&s1(), runbook(), &"k".repeat(256))
        .await
        .expect_err("256 characters");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(status.message().contains("idempotency.key"), "{status:?}");
    assert_eq!(world.rows().await, 0);
    // Characters, not bytes: 255 two-byte characters are accepted.
    world
        .create_keyed(&s1(), runbook(), &"é".repeat(255))
        .await
        .expect("255 characters");
}

#[tokio::test]
async fn a_replay_keeps_the_first_visibility_when_the_class_changes() {
    let world = World::fresh("wiki_db_idem_class").await;
    let first = world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("first");
    let owned = scope(U1, P_A, ScopeProjectClass::Owned);
    let replay = world
        .create_keyed(&owned, runbook(), "k1")
        .await
        .expect("replay");
    assert_eq!(first.meta, replay.meta);
    assert_eq!(world.rows().await, 1);
}

#[tokio::test]
async fn a_key_is_scoped_to_the_caller() {
    let world = World::fresh("wiki_db_idem_scoped").await;
    world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("u1");
    world
        .create_keyed(&u2_in(P_A), runbook(), "k1")
        .await
        .expect("u2's own k1");
    assert_eq!(world.rows().await, 2);
}

#[tokio::test]
async fn the_claim_records_the_rpc_create_wiki_page() {
    let world = World::fresh("wiki_db_idem_rpc").await;
    world
        .create_keyed(&s1(), runbook(), "k1")
        .await
        .expect("create");
    let rpc: String = sqlx::query_scalar("SELECT rpc FROM wiki_write WHERE idem_key = 'k1'")
        .fetch_one(&world.pool)
        .await
        .expect("claim");
    assert_eq!(rpc, "CreateWikiPage");
}

// ── W4: D9 on UpdateWikiPage and DeleteWikiPage, with ADR-1051's caller
// fingerprint. The update payload is id, expect_version, the mask paths
// sorted and each masked value; the delete payload is id and expect_version.

/// An update of `id` at version 1 under `key`, masked `paths`.
fn keyed<'a>(
    id: &'a str,
    page: WikiPage,
    paths: &'a [&'a str],
    key: &'a str,
    caller: Vec<u8>,
    scope: &'a yadgar_wiki_db::pb::yadgar::common::v1::Scope,
) -> Update<'a> {
    Update {
        scope,
        id,
        expect_version: 1,
        page,
        paths,
        key,
        caller,
    }
}

#[tokio::test]
async fn a_repeated_update_replays_and_the_version_rises_once() {
    let world = World::fresh("wiki_db_idem_update_replay").await;
    let id = world.created(&s1(), runbook()).await;
    let s = s1();
    let page = WikiPage {
        content: "c2".into(),
        title: "T2".into(),
        ..Default::default()
    };
    let first = world
        .update_with(keyed(
            &id,
            page.clone(),
            &["content", "title"],
            "k2",
            vec![],
            &s,
        ))
        .await
        .expect("first");
    let again = world
        .update_with(keyed(
            &id,
            page.clone(),
            &["content", "title"],
            "k2",
            vec![],
            &s,
        ))
        .await
        .expect("replay");
    assert_eq!(first, again, "identical response, timestamps included");
    // The mask is a set: the paths in another order are the same request.
    let reordered = world
        .update_with(keyed(
            &id,
            page,
            &["title", "content", "title"],
            "k2",
            vec![],
            &s,
        ))
        .await
        .expect("reordered paths replay");
    assert_eq!(first, reordered);
    assert_eq!(
        world.stored_state(&id).await,
        (2, false),
        "version rose once"
    );
    assert_eq!(world.version_rows(&id).await.len(), 2);

    let differs = world
        .update_with(keyed(&id, content("c9"), &["content"], "k2", vec![], &s))
        .await
        .expect_err("same key, other content");
    assert_eq!(differs.code(), Code::InvalidArgument);
    assert_eq!(world.stored_state(&id).await, (2, false));
}

#[tokio::test]
async fn a_key_that_claimed_a_create_is_refused_on_update_and_delete() {
    let world = World::fresh("wiki_db_idem_update_other_rpc").await;
    let id = world
        .create_keyed(&s1(), runbook(), "k3")
        .await
        .expect("create")
        .meta
        .expect("meta")
        .id;
    let s = s1();
    let update = world
        .update_with(keyed(&id, content("c2"), &["content"], "k3", vec![], &s))
        .await
        .expect_err("another rpc");
    assert_eq!(update.code(), Code::InvalidArgument);
    let delete = world
        .delete_with(&s, &id, 1, "k3", Vec::new())
        .await
        .expect_err("another rpc");
    assert_eq!(delete.code(), Code::InvalidArgument);
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn another_caller_fingerprint_with_the_same_payload_is_refused() {
    let world = World::fresh("wiki_db_idem_update_f1_f2").await;
    let id = world.created(&s1(), runbook()).await;
    let s = s1();
    world
        .update_with(keyed(
            &id,
            content("c2"),
            &["content"],
            "k",
            fingerprint(1),
            &s,
        ))
        .await
        .expect("F1");
    let status = world
        .update_with(keyed(
            &id,
            content("c2"),
            &["content"],
            "k",
            fingerprint(2),
            &s,
        ))
        .await
        .expect_err("F2 decides against F1");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(world.stored_state(&id).await, (2, false));
}

#[tokio::test]
async fn the_same_caller_fingerprint_replays_even_when_the_payload_differs() {
    let world = World::fresh("wiki_db_idem_update_f1_f1").await;
    let id = world.created(&s1(), runbook()).await;
    let s = s1();
    let first = world
        .update_with(keyed(
            &id,
            content("c2"),
            &["content"],
            "k6",
            fingerprint(1),
            &s,
        ))
        .await
        .expect("F1");
    // A retry that raced a concurrent edit computes another patched body.
    let again = world
        .update_with(keyed(
            &id,
            content("c3"),
            &["content"],
            "k6",
            fingerprint(1),
            &s,
        ))
        .await
        .expect("F1 decides: replay");
    assert_eq!(first, again, "the recorded response");
    assert_eq!(
        world.stored_state(&id).await,
        (2, false),
        "version rose once"
    );
    assert_eq!(world.get(&s, &id).await.expect("get").content, "c2");
}

#[tokio::test]
async fn a_delete_key_reused_for_another_version_is_refused() {
    let world = World::fresh("wiki_db_idem_delete_differs").await;
    let a = world.created(&s1(), runbook()).await;
    let b = world.created(&s1(), runbook()).await;
    world
        .delete_with(&s1(), &a, 1, "kd", Vec::new())
        .await
        .expect("delete a");
    let status = world
        .delete_with(&s1(), &b, 1, "kd", Vec::new())
        .await
        .expect_err("same key, other id");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(world.stored_state(&b).await, (1, false));
}
