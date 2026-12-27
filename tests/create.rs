//! `CreateWikiPage`: what wiki-db assigns, what it stores, the version row, the
//! `Meta` refusal (ADR-1621) and the team rule (plan W3; `wiki.proto`
//! `CreateWikiPageRequest`).

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::{Meta, Visibility};
use yadgar_wiki_db::pb::yadgar::wiki::v1::WikiPage;

#[tokio::test]
async fn a_create_under_s1_assigns_the_envelope_and_stores_project() {
    let world = World::fresh("wiki_db_create_envelope").await;
    let meta = world
        .create(&s1(), runbook())
        .await
        .expect("create")
        .meta
        .expect("meta");
    assert_wiki_id(&meta.id);
    assert_eq!(meta.version, 1);
    assert_eq!(meta.project_id, P_A);
    assert_eq!(meta.owner_user_id, U1);
    assert_eq!(meta.created_by, U1);
    assert_eq!(meta.updated_by, U1);
    assert_eq!(
        meta.visibility,
        Visibility::Project as i32,
        "ADR-1672, ADR-1818: class ORG"
    );
    assert_eq!(world.stored_visibility(&meta.id).await, 4);
}

#[tokio::test]
async fn get_returns_name_title_content_and_tags_in_order() {
    let world = World::fresh("wiki_db_create_readback").await;
    let page = WikiPage {
        category: "ops".into(),
        links: vec!["yadgar:task:0190-x".into(), "yadgar:memory:m".into()],
        ..runbook()
    };
    let id = world.created(&s1(), page).await;
    let p = world.get(&s1(), &id).await.expect("get");
    assert_eq!(p.name, "runbook");
    assert_eq!(p.title, "Runbook");
    assert_eq!(p.content, "c1");
    assert_eq!(p.tags, vec![T1.to_string(), T2.to_string()]);
    assert_eq!(p.category, "ops");
    assert_eq!(
        p.links,
        vec!["yadgar:task:0190-x".to_string(), "yadgar:memory:m".into()]
    );
}

#[tokio::test]
async fn a_create_writes_exactly_one_version_row_at_version_1() {
    let world = World::fresh("wiki_db_create_version_row").await;
    let page = WikiPage {
        content: "c1 ü".into(),
        category: "ops".into(),
        links: vec!["yadgar:task:0190-x".into()],
        ..runbook()
    };
    let id = world.created(&s1(), page).await;
    let rows: Vec<(i64, String, i32)> = sqlx::query_as(
        "SELECT version, content, content_bytes FROM wiki_page_version WHERE page_id = $1",
    )
    .bind(&id)
    .fetch_all(&world.pool)
    .await
    .expect("versions");
    assert_eq!(rows, vec![(1, "c1 ü".to_string(), 5)]);
    // The version row is the full state of the page at version 1 (ADR-1668).
    let same: bool = sqlx::query_scalar(
        "SELECT p.name = v.name AND p.title = v.title AND p.content = v.content
                AND p.category = v.category AND p.tags = v.tags AND p.links = v.links
                AND p.content_bytes = v.content_bytes AND p.updated_by = v.updated_by
                AND p.created_at = v.created_at
         FROM wiki_page p JOIN wiki_page_version v ON v.page_id = p.id WHERE p.id = $1",
    )
    .bind(&id)
    .fetch_one(&world.pool)
    .await
    .expect("compare");
    assert!(same, "the version row equals the page row");
    let bytes: i32 = sqlx::query_scalar("SELECT content_bytes FROM wiki_page WHERE id = $1")
        .bind(&id)
        .fetch_one(&world.pool)
        .await
        .expect("content_bytes");
    assert_eq!(bytes, 5, "UTF-8 bytes, not characters");
}

#[tokio::test]
async fn meta_id_and_version_on_input_are_ignored() {
    let world = World::fresh("wiki_db_create_ignored").await;
    let page = WikiPage {
        meta: Some(Meta {
            id: "yadgar:wiki:x".into(),
            version: 9,
            created_at: Some(prost_types::Timestamp {
                seconds: 1,
                nanos: 0,
            }),
            ..Default::default()
        }),
        ..runbook()
    };
    let meta = world
        .create(&s1(), page)
        .await
        .expect("create")
        .meta
        .expect("meta");
    assert_wiki_id(&meta.id);
    assert_eq!(meta.version, 1);
    assert_ne!(meta.created_at.expect("created_at").seconds, 1);
    let stored = world
        .get(&s1(), &meta.id)
        .await
        .expect("get")
        .meta
        .expect("meta");
    assert_eq!(stored.id, meta.id);
    assert_eq!(stored.version, 1);
    // UUIDv7: the version nibble is 7.
    assert_eq!(&meta.id["yadgar:wiki:".len() + 14..][..1], "7");
}

#[tokio::test]
async fn an_assigned_meta_field_is_refused_naming_the_field() {
    let world = World::fresh("wiki_db_create_meta_refusal").await;
    let cases: Vec<(&str, Meta)> = vec![
        (
            "owner_user_id",
            Meta {
                owner_user_id: "u9".into(),
                ..Default::default()
            },
        ),
        (
            "created_by",
            Meta {
                created_by: "u1".into(),
                ..Default::default()
            },
        ),
        (
            "project_id",
            Meta {
                project_id: P_A.into(),
                ..Default::default()
            },
        ),
        (
            "updated_by",
            Meta {
                updated_by: "u1".into(),
                ..Default::default()
            },
        ),
        (
            "deleted_at",
            Meta {
                deleted_at: Some(prost_types::Timestamp::default()),
                ..Default::default()
            },
        ),
        (
            "derived_from",
            Meta {
                derived_from: vec!["yadgar:memory:m".into()],
                ..Default::default()
            },
        ),
    ];
    for (field, meta) in cases {
        let page = WikiPage {
            meta: Some(meta),
            ..runbook()
        };
        let status = world.create(&s1(), page).await.expect_err(field);
        assert_eq!(status.code(), Code::InvalidArgument, "{field}");
        assert!(status.message().contains(field), "{field}: {status:?}");
    }
    assert_eq!(world.rows().await, 0, "no row exists");
}

#[tokio::test]
async fn two_creates_with_one_name_get_distinct_ids() {
    let world = World::fresh("wiki_db_create_same_name").await;
    let a = world.created(&s1(), runbook()).await;
    let b = world.created(&s1(), runbook()).await;
    assert_ne!(a, b, "D42: a name is not unique");
    assert_eq!(world.rows().await, 2);
}

#[tokio::test]
async fn team_visibility_stores_the_team_and_refuses_a_foreign_or_empty_team() {
    let world = World::fresh("wiki_db_create_team").await;
    let id = world
        .created(&s1(), with_visibility(runbook(), Visibility::Team, "t1"))
        .await;
    let meta = world
        .get(&s1(), &id)
        .await
        .expect("get")
        .meta
        .expect("meta");
    assert_eq!(meta.visibility, Visibility::Team as i32);
    assert_eq!(meta.team_id, "t1");

    let foreign = world
        .create(&s1(), with_visibility(runbook(), Visibility::Team, "t9"))
        .await
        .expect_err("t9 is not the caller's team");
    assert_eq!(foreign.code(), Code::InvalidArgument);
    assert!(foreign.message().contains("t9"), "{foreign:?}");

    let empty = world
        .create(&s1(), with_visibility(runbook(), Visibility::Team, ""))
        .await
        .expect_err("TEAM with no team");
    assert_eq!(empty.code(), Code::InvalidArgument);
    // Still refused when the caller's team list itself holds an empty id.
    let mut odd = s1();
    odd.team_ids.push(String::new());
    let empty = world
        .create(&odd, with_visibility(runbook(), Visibility::Team, ""))
        .await
        .expect_err("TEAM with no team, whatever the scope lists");
    assert_eq!(empty.code(), Code::InvalidArgument);
    assert_eq!(world.rows().await, 1);
}

#[tokio::test]
async fn a_team_id_beside_private_project_or_org_is_refused() {
    let world = World::fresh("wiki_db_create_team_rule").await;
    for v in [Visibility::Org, Visibility::Project, Visibility::Private] {
        let status = world
            .create(&s1(), with_visibility(runbook(), v, "t1"))
            .await
            .expect_err("a team beside a non-TEAM visibility");
        assert_eq!(status.code(), Code::InvalidArgument, "{v:?}");
        assert!(status.message().contains("team_id"), "{v:?}: {status:?}");
    }
    // Unset visibility resolves to PROJECT under S1, so a team id is refused too.
    let unset = WikiPage {
        meta: Some(Meta {
            team_id: "t1".into(),
            ..Default::default()
        }),
        ..runbook()
    };
    assert_eq!(
        world.create(&s1(), unset).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(world.rows().await, 0);
}

#[tokio::test]
async fn a_nul_byte_in_any_text_field_is_invalid_argument_before_the_insert() {
    let world = World::fresh("wiki_db_create_nul").await;
    let cases: Vec<(&str, WikiPage)> = vec![
        (
            "content",
            WikiPage {
                content: "a\0b".into(),
                ..runbook()
            },
        ),
        (
            "name",
            WikiPage {
                name: "n\0".into(),
                ..runbook()
            },
        ),
        (
            "title",
            WikiPage {
                title: "t\0".into(),
                ..runbook()
            },
        ),
        (
            "category",
            WikiPage {
                category: "c\0".into(),
                ..runbook()
            },
        ),
        (
            "tags",
            WikiPage {
                tags: vec!["t\0".into()],
                ..runbook()
            },
        ),
        (
            "links",
            WikiPage {
                links: vec!["yadgar:task:\0".into()],
                ..runbook()
            },
        ),
        (
            "team_id",
            with_visibility(runbook(), Visibility::Team, "t\0"),
        ),
    ];
    for (field, page) in cases {
        let status = world.create(&s1(), page).await.expect_err(field);
        assert_eq!(status.code(), Code::InvalidArgument, "{field}: {status:?}");
        assert!(status.message().contains(field), "{field}: {status:?}");
    }
    let mut nul_user = s1();
    nul_user.user_id = "u\0".into();
    assert_eq!(
        world.create(&nul_user, runbook()).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let key = world
        .create_keyed(&s1(), runbook(), "k\0")
        .await
        .expect_err("NUL in the key");
    assert_eq!(key.code(), Code::InvalidArgument);
    assert_eq!(world.rows().await, 0);
}

#[tokio::test]
async fn an_over_wide_scope_string_is_invalid_argument_not_internal() {
    let world = World::fresh("wiki_db_create_scope_widths").await;
    let mut long_user = s1();
    long_user.user_id = "u".repeat(65);
    assert_eq!(
        world
            .create(&long_user, runbook())
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    let mut long_project = s1();
    long_project.project_id = "p".repeat(256);
    assert_eq!(
        world
            .create(&long_project, runbook())
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    let wide_team = with_visibility(runbook(), Visibility::Team, &"t".repeat(65));
    let mut s = s1();
    s.team_ids.push("t".repeat(65));
    assert_eq!(
        world.create(&s, wide_team).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(world.rows().await, 0);
}

#[tokio::test]
async fn a_create_with_no_page_or_no_scope_is_invalid_argument() {
    let world = World::fresh("wiki_db_create_missing").await;
    use tonic::Request;
    use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService as _;
    use yadgar_wiki_db::pb::yadgar::wiki::v1::CreateWikiPageRequest;
    let no_page = world
        .db
        .create_wiki_page(Request::new(CreateWikiPageRequest {
            scope: Some(s1()),
            ..Default::default()
        }))
        .await
        .expect_err("no page");
    assert_eq!(no_page.code(), Code::InvalidArgument);
    let no_scope = world
        .db
        .create_wiki_page(Request::new(CreateWikiPageRequest {
            page: Some(runbook()),
            ..Default::default()
        }))
        .await
        .expect_err("no scope");
    assert_eq!(no_scope.code(), Code::InvalidArgument);
    assert_eq!(world.rows().await, 0);
}

#[tokio::test]
async fn an_explicit_visibility_outside_the_enum_is_refused() {
    // Not in wiki.proto's REFUSALS list: memory-db's rule, kept so that no
    // row stores a rung the ladder does not name (errata #1232).
    let world = World::fresh("wiki_db_create_visibility_9").await;
    let page = WikiPage {
        meta: Some(Meta {
            visibility: 9,
            ..Default::default()
        }),
        ..runbook()
    };
    let status = world
        .create(&s1(), page)
        .await
        .expect_err("9 is no Visibility");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(status.message().contains("visibility"), "{status:?}");
    assert_eq!(world.rows().await, 0);
}
