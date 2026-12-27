//! `ListWikiPageVersions` and `GetWikiPageVersion` (plan, Behaviour
//! "History"). Both are gated on the CURRENT page's read predicate, and every
//! negative answer is `NOT_FOUND` with one text, so a history read is no
//! existence oracle.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::Visibility;
use yadgar_wiki_db::pb::yadgar::wiki::v1::WikiPage;
use yadgar_wiki_db::project_arm::ProjectArm;

const NO_SUCH: &str = "yadgar:wiki:00000000-0000-7000-8000-000000000000";

/// A page of `u1` edited to version 3: content c1, c2, c3.
async fn edited_to_3(world: &World) -> String {
    let id = world.created(&s1(), runbook()).await;
    world.edited(&s1(), &id, 1, "c2").await;
    world.edited(&s1(), &id, 2, "c3").await;
    id
}

#[tokio::test]
async fn versions_list_newest_first_with_a_keyset_token() {
    let world = World::fresh("wiki_db_history_list").await;
    let id = edited_to_3(&world).await;

    let first = world.versions(&s1(), &id, 2, "").await.expect("first page");
    let got: Vec<u64> = first.versions.iter().map(|v| v.version).collect();
    assert_eq!(got, vec![3, 2]);
    assert!(!first.next_page_token.is_empty(), "a token for version 1");

    let second = world
        .versions(&s1(), &id, 2, &first.next_page_token)
        .await
        .expect("second page");
    let got: Vec<u64> = second.versions.iter().map(|v| v.version).collect();
    assert_eq!(got, vec![1]);
    assert!(second.next_page_token.is_empty(), "no page after the last");

    let v1 = &second.versions[0];
    assert_eq!(v1.title, "Runbook");
    assert_eq!(v1.updated_by, U1);
    assert_eq!(v1.content_bytes, 2);
    assert!(v1.created_at.is_some());
}

#[tokio::test]
async fn the_default_page_holds_every_version_and_an_exhausted_token_is_empty() {
    let world = World::fresh("wiki_db_history_default").await;
    let id = edited_to_3(&world).await;
    let all = world.versions(&s1(), &id, 0, "").await.expect("all");
    assert_eq!(all.versions.len(), 3);
    assert!(all.next_page_token.is_empty());
    let past = world
        .versions(&s1(), &id, 0, "1")
        .await
        .expect("past the end");
    assert!(
        past.versions.is_empty(),
        "a readable page past its last version"
    );
}

#[tokio::test]
async fn a_bad_page_token_or_negative_page_size_is_invalid_argument() {
    let world = World::fresh("wiki_db_history_bad_token").await;
    let id = world.created(&s1(), runbook()).await;
    for token in ["x", "-1", "0", "1.5", "99999999999999999999"] {
        let status = world.versions(&s1(), &id, 0, token).await.expect_err(token);
        assert_eq!(status.code(), Code::InvalidArgument, "{token}: {status:?}");
        assert!(
            status.message().contains("page_token"),
            "{token}: {status:?}"
        );
    }
    let status = world.versions(&s1(), &id, -1, "").await.expect_err("-1");
    assert_eq!(status.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn a_version_reads_as_it_was_and_an_unknown_one_is_not_found() {
    let world = World::fresh("wiki_db_history_get").await;
    let id = edited_to_3(&world).await;

    let v2 = world.get_version(&s1(), &id, 2).await.expect("version 2");
    let meta = v2.meta.clone().expect("meta");
    assert_eq!(meta.version, 2);
    assert_eq!(meta.id, id);
    assert_eq!(meta.owner_user_id, U1);
    assert_eq!(v2.content, "c2");
    assert_eq!(
        (v2.name.as_str(), v2.title.as_str()),
        ("runbook", "Runbook")
    );
    assert_eq!(v2.tags, vec![T1.to_string(), T2.to_string()]);

    for version in [4, 0, u64::MAX] {
        let status = world
            .get_version(&s1(), &id, version)
            .await
            .expect_err("never had it");
        assert_eq!(status.code(), Code::NotFound, "{version}");
    }
}

#[tokio::test]
async fn the_current_version_reads_exactly_as_the_page() {
    let world = World::fresh("wiki_db_history_current").await;
    let id = edited_to_3(&world).await;
    let page = world.get(&s1(), &id).await.expect("get");
    let head = world.get_version(&s1(), &id, 3).await.expect("version 3");
    assert_eq!(head, page);
    let first = world.get_version(&s1(), &id, 1).await.expect("version 1");
    assert_eq!(
        WikiPage {
            meta: None,
            ..first.clone()
        },
        WikiPage {
            meta: None,
            ..runbook()
        }
    );
    // `created_at` is the page's; `updated_at` is when that version was written.
    let (m1, m3) = (first.meta.expect("meta"), page.meta.expect("meta"));
    assert_eq!(m1.created_at, m3.created_at);
    assert_eq!(m1.updated_at, m1.created_at, "version 1 is the create");
}

#[tokio::test]
async fn another_users_private_history_is_not_found_with_the_one_text() {
    let world = World::fresh("wiki_db_history_private").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Private, ""))
        .await;
    let u2 = u2_in(P_A);

    let list = world.versions(&u2, &id, 0, "").await.expect_err("private");
    let get = world.get_version(&u2, &id, 1).await.expect_err("private");
    let unknown_list = world
        .versions(&s1(), NO_SUCH, 0, "")
        .await
        .expect_err("none");
    let unknown_get = world
        .get_version(&s1(), NO_SUCH, 1)
        .await
        .expect_err("none");
    let never = world.get_version(&s1(), &id, 2).await.expect_err("never");
    for status in [&list, &get, &unknown_list, &unknown_get, &never] {
        assert_eq!(status.code(), Code::NotFound, "{status:?}");
        assert_eq!(status.message(), list.message(), "one text: {status:?}");
    }
}

#[tokio::test]
async fn an_unstated_owner_setting_is_invalid_argument_naming_it() {
    let world = World::fresh("wiki_db_history_setting").await;
    let id = world.created(&s1(), runbook()).await;
    let mut unstated = s1();
    unstated.owner_reads_own_record = None;
    let list = world
        .versions(&unstated, &id, 0, "")
        .await
        .expect_err("list");
    let get = world.get_version(&unstated, &id, 1).await.expect_err("get");
    for status in [list, get] {
        assert_eq!(status.code(), Code::InvalidArgument);
        assert!(
            status.message().contains("owner_reads_own_record"),
            "{status:?}"
        );
    }
}

#[tokio::test]
async fn with_the_project_arm_on_a_project_member_reads_the_history() {
    let world = World::fresh("wiki_db_history_arm_on").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Project, ""))
        .await;
    world.edited(&s1(), &id, 1, "c2").await;
    let u2 = u2_in(P_A);
    let list = world.versions(&u2, &id, 0, "").await.expect("readable");
    assert_eq!(list.versions.len(), 2);
    let v1 = world.get_version(&u2, &id, 1).await.expect("readable");
    assert_eq!(v1.content, "c1");
}

#[tokio::test]
async fn at_counting_a_project_pages_history_reads_as_owner_only() {
    let world = World::with_arm("wiki_db_history_arm_off", ProjectArm::Off).await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Project, ""))
        .await;
    let u2 = u2_in(P_A);
    let list = world.versions(&u2, &id, 0, "").await.expect_err("arm off");
    let get = world.get_version(&u2, &id, 1).await.expect_err("arm off");
    assert_eq!(list.code(), Code::NotFound);
    assert_eq!(get.code(), Code::NotFound);
    world
        .versions(&s1(), &id, 0, "")
        .await
        .expect("the owner reads it");
}
