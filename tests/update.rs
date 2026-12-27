//! `UpdateWikiPage`: an owner-only compare-and-set with a field mask (plan,
//! Behaviour "Update"; W4 criteria). Every successful update writes the
//! version row of the new version, and that row equals the page row
//! (ADR-1668; Schema 2).

mod support;

use support::wiki::*;
use support::World;
use tonic::{Code, Request};
use yadgar_wiki_db::pb::yadgar::common::v1::{ScopeProjectClass, Visibility};
use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService as _;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;

#[tokio::test]
async fn a_masked_content_update_bumps_the_version_and_writes_version_row_2() {
    let world = World::fresh("wiki_db_update_content").await;
    let id = world.created(&s1(), runbook()).await;
    let before = world.get(&s1(), &id).await.expect("get");

    let meta = world
        .update(&s1(), &id, 1, content("c2"), &["content"])
        .await
        .expect("update")
        .meta
        .expect("meta");
    assert_eq!(meta.version, 2);
    assert_eq!(meta.id, id);
    assert_eq!(meta.updated_by, U1);

    let after = world.get(&s1(), &id).await.expect("get");
    assert_eq!(after.content, "c2");
    assert_eq!(after.meta.as_ref().expect("meta").version, 2);
    // Every other field is unchanged.
    assert_eq!(
        WikiPage {
            content: before.content.clone(),
            meta: None,
            ..after.clone()
        },
        WikiPage {
            meta: None,
            ..before.clone()
        }
    );
    assert_eq!(
        world.version_rows(&id).await,
        vec![(1, "c1".to_string()), (2, "c2".to_string())]
    );
    world.assert_head_row_equals_page(&id).await;
}

#[tokio::test]
async fn a_stale_version_is_refused_with_the_missing_id_text_and_adds_no_row() {
    let world = World::fresh("wiki_db_update_stale").await;
    let id = world.created(&s1(), runbook()).await;
    world.edited(&s1(), &id, 1, "c2").await;

    let stale = world
        .update(&s1(), &id, 1, content("c3"), &["content"])
        .await
        .expect_err("stale");
    assert_eq!(stale.code(), Code::FailedPrecondition);
    let missing = world
        .update(
            &s1(),
            "yadgar:wiki:00000000-0000-7000-8000-000000000000",
            1,
            content("c3"),
            &["content"],
        )
        .await
        .expect_err("missing");
    assert_eq!(missing.code(), Code::FailedPrecondition);
    assert_eq!(stale.message(), missing.message(), "one CAS text");
    assert_eq!(
        world.version_rows(&id).await.len(),
        2,
        "no version row added"
    );
    assert_eq!(world.get(&s1(), &id).await.expect("get").content, "c2");
}

#[tokio::test]
async fn a_version_past_i64_is_the_cas_refusal_not_an_error() {
    let world = World::fresh("wiki_db_update_huge_version").await;
    let id = world.created(&s1(), runbook()).await;
    let status = world
        .update(&s1(), &id, u64::MAX, content("c2"), &["content"])
        .await
        .expect_err("no row is at that version");
    assert_eq!(status.code(), Code::FailedPrecondition);
}

#[tokio::test]
async fn an_empty_or_forbidden_mask_is_invalid_argument() {
    let world = World::fresh("wiki_db_update_mask").await;
    let id = world.created(&s1(), runbook()).await;
    for paths in [
        &[][..],
        &["meta.visibility"][..],
        &["patch"][..],
        &["content", "meta.team_id"][..],
        &["version"][..],
    ] {
        let status = world
            .update(&s1(), &id, 1, content("c2"), paths)
            .await
            .expect_err("refused");
        assert_eq!(
            status.code(),
            Code::InvalidArgument,
            "{paths:?}: {status:?}"
        );
    }
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn a_bad_link_or_101_links_is_invalid_argument_and_the_page_is_unchanged() {
    let world = World::fresh("wiki_db_update_links").await;
    let id = world.created(&s1(), runbook()).await;
    let many: Vec<String> = (0..101).map(|i| format!("yadgar:wiki:{i}")).collect();
    for links in [vec!["runbook".to_string()], many] {
        let status = world
            .update(
                &s1(),
                &id,
                1,
                WikiPage {
                    links,
                    ..Default::default()
                },
                &["links"],
            )
            .await
            .expect_err("refused");
        assert_eq!(status.code(), Code::InvalidArgument, "{status:?}");
        assert!(status.message().contains("links"), "{status:?}");
    }
    assert_eq!(world.stored_state(&id).await, (1, false));
    assert!(world.get(&s1(), &id).await.expect("get").links.is_empty());
}

#[tokio::test]
async fn masked_values_are_checked_against_the_create_bounds() {
    let world = World::fresh("wiki_db_update_bounds").await;
    let id = world.created(&s1(), runbook()).await;
    let cases: Vec<(&str, WikiPage)> = vec![
        (
            "title",
            WikiPage {
                title: String::new(),
                ..Default::default()
            },
        ),
        (
            "title",
            WikiPage {
                title: "t".repeat(257),
                ..Default::default()
            },
        ),
        (
            "name",
            WikiPage {
                name: "n".repeat(256),
                ..Default::default()
            },
        ),
        (
            "category",
            WikiPage {
                category: "c".repeat(65),
                ..Default::default()
            },
        ),
        (
            "content",
            WikiPage {
                content: "x".repeat(1_048_577),
                ..Default::default()
            },
        ),
        (
            "content",
            WikiPage {
                content: "a\0b".into(),
                ..Default::default()
            },
        ),
        (
            "tags",
            WikiPage {
                tags: (0..33).map(|i| format!("yadgar:tag:{i}")).collect(),
                ..Default::default()
            },
        ),
    ];
    for (field, page) in cases {
        let status = world
            .update(&s1(), &id, 1, page, &[field])
            .await
            .expect_err(field);
        assert_eq!(status.code(), Code::InvalidArgument, "{field}: {status:?}");
        assert!(status.message().contains(field), "{field}: {status:?}");
    }
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn an_unmasked_value_is_neither_checked_nor_written() {
    let world = World::fresh("wiki_db_update_unmasked").await;
    let id = world.created(&s1(), runbook()).await;
    world
        .update(
            &s1(),
            &id,
            1,
            WikiPage {
                content: "c2".into(),
                // Empty, so refused if it were masked; not masked, so ignored.
                title: String::new(),
                name: "other".into(),
                ..Default::default()
            },
            &["content"],
        )
        .await
        .expect("update");
    let after = world.get(&s1(), &id).await.expect("get");
    assert_eq!(
        (
            after.content.as_str(),
            after.title.as_str(),
            after.name.as_str()
        ),
        ("c2", "Runbook", "runbook")
    );
}

#[tokio::test]
async fn every_mask_path_writes_its_column_and_the_version_row() {
    let world = World::fresh("wiki_db_update_every_path").await;
    let id = world.created(&s1(), runbook()).await;
    let next = WikiPage {
        name: "n2".into(),
        title: "T2".into(),
        content: "contént".into(),
        category: "ops".into(),
        tags: vec![T3.into()],
        links: vec!["yadgar:wiki:x".into()],
        ..Default::default()
    };
    // Paths out of order and repeated: a mask is a set.
    world
        .update(
            &s1(),
            &id,
            1,
            next.clone(),
            &[
                "tags", "title", "name", "links", "content", "category", "title",
            ],
        )
        .await
        .expect("update");
    let after = world.get(&s1(), &id).await.expect("get");
    assert_eq!(
        WikiPage {
            meta: None,
            ..after
        },
        next
    );
    let bytes: i32 = sqlx::query_scalar("SELECT content_bytes FROM wiki_page WHERE id = $1")
        .bind(&id)
        .fetch_one(&world.pool)
        .await
        .expect("bytes");
    assert_eq!(
        bytes,
        "contént".len() as i32,
        "content_bytes follows content"
    );
    world.assert_head_row_equals_page(&id).await;
}

#[tokio::test]
async fn a_private_page_is_not_writable_by_another_user() {
    let world = World::fresh("wiki_db_update_private_other").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Private, ""))
        .await;
    let status = world
        .update(&u2_in(P_A), &id, 1, content("c2"), &["content"])
        .await
        .expect_err("not the owner");
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn a_project_page_u2_can_read_is_still_not_writable_or_deletable_by_u2() {
    let world = World::fresh("wiki_db_update_project_other").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Project, ""))
        .await;
    let u2 = u2_in(P_A);
    world
        .get(&u2, &id)
        .await
        .expect("u2 reads it: the arm is on");

    let update = world
        .update(&u2, &id, 1, content("c2"), &["content"])
        .await
        .expect_err("PROJECT is a read arm only");
    assert_eq!(update.code(), Code::FailedPrecondition);
    let delete = world.delete(&u2, &id, 1).await.expect_err("owner only");
    assert_eq!(delete.code(), Code::FailedPrecondition);
    assert_eq!(world.stored_state(&id).await, (1, false));
    assert_eq!(world.get(&s1(), &id).await.expect("get").content, "c1");
}

#[tokio::test]
async fn the_owner_under_another_project_does_not_reach_the_row() {
    let world = World::fresh("wiki_db_update_other_project").await;
    let id = world.created(&s1(), runbook()).await;
    let mut elsewhere = scope(U1, P_B, ScopeProjectClass::Org);
    elsewhere.project_ids = vec![P_A.into(), P_B.into()];
    let status = world
        .update(&elsewhere, &id, 1, content("c2"), &["content"])
        .await
        .expect_err("the write axis is scope.project_id alone");
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn a_31_byte_caller_fingerprint_is_invalid_argument() {
    let world = World::fresh("wiki_db_update_short_caller").await;
    let id = world.created(&s1(), runbook()).await;
    let status = world
        .update_with(Update {
            scope: &s1(),
            id: &id,
            expect_version: 1,
            page: content("c2"),
            paths: &["content"],
            key: &fresh_key(),
            caller: vec![7; 31],
        })
        .await
        .expect_err("31 bytes");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(
        status.message().contains("caller_fingerprint"),
        "{status:?}"
    );
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn a_request_without_a_page_or_scope_is_invalid_argument() {
    let world = World::fresh("wiki_db_update_absent").await;
    let id = world.created(&s1(), runbook()).await;
    let no_page = world
        .db
        .update_wiki_page(Request::new(UpdateWikiPageRequest {
            scope: Some(s1()),
            id: id.clone(),
            expect_version: 1,
            update_mask: Some(prost_types::FieldMask {
                paths: vec!["content".into()],
            }),
            ..Default::default()
        }))
        .await
        .expect_err("no page");
    assert_eq!(no_page.code(), Code::InvalidArgument);
    let no_scope = world
        .db
        .update_wiki_page(Request::new(UpdateWikiPageRequest {
            id,
            expect_version: 1,
            page: Some(content("c2")),
            ..Default::default()
        }))
        .await
        .expect_err("no scope");
    assert_eq!(no_scope.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn oversize_scope_strings_are_invalid_argument_on_update_and_delete() {
    let world = World::fresh("wiki_db_update_scope_widths").await;
    let id = world.created(&s1(), runbook()).await;
    let mut wide = s1();
    wide.user_id = "u".repeat(65);
    let update = world
        .update(&wide, &id, 1, content("c2"), &["content"])
        .await
        .expect_err("wide user");
    assert_eq!(update.code(), Code::InvalidArgument);
    let delete = world.delete(&wide, &id, 1).await.expect_err("wide user");
    assert_eq!(delete.code(), Code::InvalidArgument);
}
