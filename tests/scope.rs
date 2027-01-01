//! The read predicate's scope rules: the attested scope, ADR-0522's setting,
//! the project axis by URN equality over the read set (ADR-1781, ADR-1785),
//! the default visibility by project class (ADR-1672, ADR-1818), and the
//! PROJECT read arm, on only when the chart states that the gateway enforces
//! (ADR-1672; wiki plan WO18 (a) and (g)).
//!
//! NO SUBTREE OR PREFIX MATCHING. The plan's W3 criteria "scope project
//! `acme` reaches a page in `acme/a`" predate ADR-1781 and ADR-1785, which the
//! vendored `common.proto` v11 carries: a project id is an opaque URN matched
//! by equality, and the gateway expands a parent name into `Scope.project_ids`.
//! These tests assert that contract, as memory-db's do (#1128).

mod support;

use std::collections::HashMap;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::{
    InheritedSetting, ScopeProjectClass, SettingValue, Visibility,
};
use yadgar_wiki_db::project_arm::ProjectArm;

#[tokio::test]
async fn every_read_refuses_a_scope_whose_setting_states_nothing() {
    let world = World::fresh("wiki_db_scope_setting_absent").await;
    let id = world.created(&s1(), runbook()).await;
    let unstated = [
        None,
        Some(InheritedSetting {
            org_value: SettingValue::Unspecified as i32,
            org_locked: true,
            team_override: HashMap::new(),
        }),
    ];
    for setting in unstated {
        let mut s = s1();
        s.owner_reads_own_record = setting;
        let get = world.get(&s, &id).await.expect_err("GetWikiPage");
        let batch = world
            .batch(&s, std::slice::from_ref(&id))
            .await
            .expect_err("BatchGetWikiPages");
        let list = world.list(&s, 0, "").await.expect_err("ListWikiPages");
        for (rpc, status) in [("get", get), ("batch", batch), ("list", list)] {
            assert_eq!(status.code(), Code::InvalidArgument, "{rpc}");
            assert!(
                status.message().contains("owner_reads_own_record"),
                "{rpc}: {status:?}"
            );
        }
    }
}

#[tokio::test]
async fn an_absent_scope_is_refused_on_every_read() {
    use tonic::Request;
    use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService as _;
    use yadgar_wiki_db::pb::yadgar::wiki::v1::*;
    let world = World::fresh("wiki_db_scope_absent").await;
    let get = world
        .db
        .get_wiki_page(Request::new(GetWikiPageRequest::default()))
        .await;
    let batch = world
        .db
        .batch_get_wiki_pages(Request::new(BatchGetWikiPagesRequest::default()))
        .await;
    let list = world
        .db
        .list_wiki_pages(Request::new(ListWikiPagesRequest::default()))
        .await;
    assert_eq!(get.unwrap_err().code(), Code::InvalidArgument);
    assert_eq!(batch.unwrap_err().code(), Code::InvalidArgument);
    assert_eq!(list.unwrap_err().code(), Code::InvalidArgument);
}

#[tokio::test]
async fn an_unset_visibility_stores_private_unless_the_class_is_org_with_a_project() {
    let world = World::fresh("wiki_db_scope_default").await;
    let mut cases = vec![
        ("owned", scope(U1, P_A, ScopeProjectClass::Owned), 1),
        (
            "unspecified",
            scope(U1, P_A, ScopeProjectClass::Unspecified),
            1,
        ),
        ("org", scope(U1, P_A, ScopeProjectClass::Org), 4),
        (
            "org, empty project",
            scope(U1, "", ScopeProjectClass::Org),
            1,
        ),
        (
            "owned, empty project",
            scope(U1, "", ScopeProjectClass::Owned),
            1,
        ),
    ];
    let mut unknown = scope(U1, P_A, ScopeProjectClass::Org);
    unknown.project_class = 99;
    cases.push(("unknown class 99", unknown, 1));
    for (what, scope, expected) in cases {
        let meta = world
            .create(&scope, runbook())
            .await
            .expect(what)
            .meta
            .expect("meta");
        assert_eq!(meta.visibility, i32::from(expected), "{what}: response");
        assert_eq!(
            world.stored_visibility(&meta.id).await,
            expected,
            "{what}: stored"
        );
    }
    let zero: i64 = sqlx::query_scalar("SELECT count(*) FROM wiki_page WHERE visibility = 0")
        .fetch_one(&world.pool)
        .await
        .expect("count");
    assert_eq!(zero, 0, "VISIBILITY_UNSPECIFIED is never stored");
}

#[tokio::test]
async fn with_the_arm_on_a_project_page_reads_inside_its_project_only() {
    let world = World::fresh("wiki_db_scope_arm_on").await;
    let id = world.created(&s1(), runbook()).await;
    assert_eq!(world.stored_visibility(&id).await, 4);
    let read = world
        .get(&u2_in(P_A), &id)
        .await
        .expect("u2 in the page's project");
    assert_eq!(read.content, "c1");
    assert_eq!(
        world.get(&u2_in(P_B), &id).await.unwrap_err().code(),
        Code::NotFound
    );
    let listed = world.list(&u2_in(P_A), 0, "").await.expect("list");
    assert_eq!(
        listed.pages.into_iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![id.clone()]
    );
    // The parent project's URN alone names another project.
    assert_eq!(
        world.get(&u2_in(P_ACME), &id).await.unwrap_err().code(),
        Code::NotFound
    );
}

#[tokio::test]
async fn the_project_arm_is_pinned_to_scope_project_id_not_the_read_set() {
    let world = World::fresh("wiki_db_scope_arm_set").await;
    let id = world.created(&s1(), runbook()).await;
    // u2 resolved to the parent, with P_A in its read set: P_A's PROJECT pages
    // are not the parent's members' to read.
    let mut u2 = u2_in(P_ACME);
    u2.project_ids = vec![P_ACME.into(), P_A.into()];
    assert_eq!(
        world.get(&u2, &id).await.unwrap_err().code(),
        Code::NotFound
    );
    // An ORG page in P_A, through the same read set, is reachable.
    let org = world
        .created(&s1(), with_visibility(runbook(), Visibility::Org, ""))
        .await;
    world
        .get(&u2, &org)
        .await
        .expect("an ORG page in the read set");
}

#[tokio::test]
async fn at_counting_a_project_page_reads_as_owner_only() {
    // The chart states `projectValidation` counting: the PROJECT arm is off
    // (WO18 (g); errata #1232 item 1).
    let world = World::with_arm("wiki_db_scope_arm_off", ProjectArm::Off).await;
    let id = world.created(&s1(), runbook()).await;
    assert_eq!(world.stored_visibility(&id).await, 4);
    assert_eq!(
        world.get(&u2_in(P_A), &id).await.unwrap_err().code(),
        Code::NotFound
    );
    assert!(world
        .batch(&u2_in(P_A), std::slice::from_ref(&id))
        .await
        .expect("OK")
        .is_empty());
    assert!(world
        .list(&u2_in(P_A), 0, "")
        .await
        .expect("list")
        .pages
        .is_empty());
    world.get(&s1(), &id).await.expect("the owner reads it");
}

#[tokio::test]
async fn an_org_page_is_not_reached_from_a_parent_project_urn_alone() {
    let world = World::fresh("wiki_db_scope_no_subtree").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Org, ""))
        .await;
    let parent = scope(U1, P_ACME, ScopeProjectClass::Org);
    assert_eq!(
        world.get(&parent, &id).await.unwrap_err().code(),
        Code::NotFound,
        "a project id is matched by equality, never as a prefix (ADR-1781)"
    );
    // The gateway expands a parent name into the read set; then it reaches.
    let mut expanded = parent.clone();
    expanded.project_ids = vec![P_ACME.into(), P_A.into()];
    world
        .get(&expanded, &id)
        .await
        .expect("P_A is in the read set");
}

#[tokio::test]
async fn a_read_set_without_the_scope_project_or_over_1024_is_refused() {
    let world = World::fresh("wiki_db_scope_read_set").await;
    let mut s = s1();
    s.project_ids = vec![P_B.into()];
    assert_eq!(
        world.list(&s, 0, "").await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let mut s = s1();
    s.project_ids = (0..1025)
        .map(|i| format!("yadgar:project:p{i}"))
        .chain([P_A.to_string()])
        .collect();
    let status = world.list(&s, 0, "").await.expect_err("1,026 ids");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(status.message().contains("1026"), "{status:?}");
    let mut s = s1();
    s.project_ids = (0..1023)
        .map(|i| format!("yadgar:project:p{i}"))
        .chain([P_A.to_string()])
        .collect();
    world.list(&s, 0, "").await.expect("1,024 ids");
}

#[tokio::test]
async fn a_team_page_reads_for_a_teammate_and_not_for_an_outsider() {
    let world = World::fresh("wiki_db_scope_team").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Team, "t1"))
        .await;
    world
        .get(&scope(U2, P_A, ScopeProjectClass::Org), &id)
        .await
        .expect("u2 is in t1");
    assert_eq!(
        world.get(&u2_in(P_A), &id).await.unwrap_err().code(),
        Code::NotFound
    );
    let mut none = u2_in(P_A);
    none.team_ids.clear();
    assert_eq!(
        world.get(&none, &id).await.unwrap_err().code(),
        Code::NotFound
    );
}

#[tokio::test]
async fn adr_0522_the_owner_outside_the_team_reads_only_when_the_setting_grants_it() {
    let world = World::fresh("wiki_db_scope_adr_0522").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Team, "t1"))
        .await;
    let mut left = s1();
    left.team_ids.clear();
    world
        .get(&left, &id)
        .await
        .expect("ON: the owner reads their team page");
    left.owner_reads_own_record = Some(InheritedSetting {
        org_value: SettingValue::Off as i32,
        org_locked: true,
        team_override: HashMap::new(),
    });
    assert_eq!(
        world.get(&left, &id).await.unwrap_err().code(),
        Code::NotFound
    );
    left.owner_reads_own_record = Some(InheritedSetting {
        org_value: SettingValue::Off as i32,
        org_locked: false,
        team_override: HashMap::from([("t1".to_string(), SettingValue::On as i32)]),
    });
    world
        .get(&left, &id)
        .await
        .expect("t1's override grants it");
}

#[tokio::test]
async fn a_stored_visibility_of_9_reads_as_private() {
    let world = World::fresh("wiki_db_scope_unknown").await;
    let id = world.created(&s1(), runbook()).await;
    world.set(&id, "visibility = 9").await;
    let own = world.get(&s1(), &id).await.expect("the owner reads it");
    assert_eq!(own.meta.expect("meta").visibility, 9, "returned as stored");
    assert_eq!(
        world.get(&u2_in(P_A), &id).await.unwrap_err().code(),
        Code::NotFound
    );
}

#[tokio::test]
async fn an_explicit_project_page_in_an_owned_project_reads_inside_it() {
    // wiki.proto: "PROJECT set in an owned project is readable inside that
    // project like any PROJECT page, when the PROJECT arm applies."
    let world = World::fresh("wiki_db_scope_project_owned").await;
    let owned = scope(U1, P_A, ScopeProjectClass::Owned);
    let id = world
        .created(&owned, with_visibility(runbook(), Visibility::Project, ""))
        .await;
    assert_eq!(world.stored_visibility(&id).await, 4);
    world
        .get(&u2_in(P_A), &id)
        .await
        .expect("inside the project, arm on");
}

#[tokio::test]
async fn a_project_page_with_no_project_is_owner_only() {
    // wiki.proto lists no refusal for PROJECT with an empty project, so it is
    // stored; the arm needs a project, so nobody else reads it.
    let world = World::fresh("wiki_db_scope_project_empty").await;
    let no_project = scope(U1, "", ScopeProjectClass::Unspecified);
    let id = world
        .created(
            &no_project,
            with_visibility(runbook(), Visibility::Project, ""),
        )
        .await;
    assert_eq!(world.stored_visibility(&id).await, 4);
    let u2 = scope(U2, "", ScopeProjectClass::Unspecified);
    assert_eq!(
        world.get(&u2, &id).await.unwrap_err().code(),
        Code::NotFound
    );
    world
        .get(&no_project, &id)
        .await
        .expect("the owner reads it");
}

#[tokio::test]
async fn a_nul_in_a_read_id_or_token_is_invalid_argument() {
    let world = World::fresh("wiki_db_scope_nul_read").await;
    assert_eq!(
        world.get(&s1(), "x\0").await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(
        world
            .batch(&s1(), &["x\0".to_string()])
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    assert_eq!(
        world.list(&s1(), 0, "x\0").await.unwrap_err().code(),
        Code::InvalidArgument
    );
}
