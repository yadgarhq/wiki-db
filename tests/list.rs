//! `ListWikiPages`: summaries, never content (D48), keyset on id, 50 by
//! default and 500 at most, the exact name filter (ADR-1670) and the tag id
//! set filter (ADR-1680, ADR-1796, ADR-1799).

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::wiki::v1::{ListWikiPagesRequest, WikiPage};

#[tokio::test]
async fn a_page_of_two_then_the_rest_in_id_order() {
    let world = World::fresh("wiki_db_list_pages").await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(world.created(&s1(), runbook()).await);
    }
    ids.sort();
    let first = world.list(&s1(), 2, "").await.expect("page 1");
    let got: Vec<&str> = first.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(got, vec![ids[0].as_str(), ids[1].as_str()]);
    assert!(!first.next_page_token.is_empty());
    let second = world
        .list(&s1(), 2, &first.next_page_token)
        .await
        .expect("page 2");
    let got: Vec<&str> = second.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(got, vec![ids[2].as_str()]);
    assert!(second.next_page_token.is_empty());
    let summary = &first.pages[0];
    assert_eq!(summary.version, 1);
    assert_eq!(summary.name, "runbook");
    assert_eq!(summary.title, "Runbook");
    assert_eq!(summary.tags, vec![T1.to_string(), T2.to_string()]);
    assert_eq!(summary.visibility, 4);
    assert!(summary.updated_at.is_some());
}

#[tokio::test]
async fn content_bytes_is_the_stored_column_in_bytes() {
    let world = World::fresh("wiki_db_list_content_bytes").await;
    let page = WikiPage {
        content: "größe €".into(),
        category: "ops".into(),
        ..runbook()
    };
    let id = world.created(&s1(), page).await;
    let listed = world.list(&s1(), 0, "").await.expect("list");
    let summary = &listed.pages[0];
    assert_eq!(summary.content_bytes, "größe €".len() as u64);
    assert_eq!(summary.category, "ops");
    // The summary reads the column, not the body: a column that disagrees
    // with the body is what the summary answers.
    world.set(&id, "content_bytes = 77").await;
    let listed = world.list(&s1(), 0, "").await.expect("list");
    assert_eq!(listed.pages[0].content_bytes, 77);
}

#[tokio::test]
async fn the_name_filter_matches_exactly_byte_for_byte() {
    let world = World::fresh("wiki_db_list_name").await;
    let mut want = Vec::new();
    for name in ["runbook", "runbook", "Runbook", "other", "runbook "] {
        let page = WikiPage {
            name: name.into(),
            ..runbook()
        };
        let id = world.created(&s1(), page).await;
        if name == "runbook" {
            want.push(id);
        }
    }
    want.sort();
    let req = ListWikiPagesRequest {
        name: Some("runbook".into()),
        ..Default::default()
    };
    let got = world.list_with(&s1(), req).await.expect("list");
    let ids: Vec<String> = got.pages.into_iter().map(|p| p.id).collect();
    assert_eq!(ids, want);
    // Absent lists every page; an empty name matches only empty names.
    assert_eq!(world.list(&s1(), 0, "").await.expect("all").pages.len(), 5);
    let empty = ListWikiPagesRequest {
        name: Some(String::new()),
        ..Default::default()
    };
    assert!(world
        .list_with(&s1(), empty)
        .await
        .expect("empty name")
        .pages
        .is_empty());
}

#[tokio::test]
async fn require_tags_keeps_pages_holding_an_id_of_every_set() {
    let world = World::fresh("wiki_db_list_tags").await;
    let tagged = |tags: &[&str]| WikiPage {
        tags: tags.iter().map(|t| (*t).to_string()).collect(),
        ..runbook()
    };
    let a = world.created(&s1(), tagged(&[T1, T2])).await;
    let b = world.created(&s1(), tagged(&[T1])).await;
    let c = world.created(&s1(), tagged(&[T3])).await;
    let ids = |sets_: Vec<_>| {
        let world = &world;
        async move {
            let req = ListWikiPagesRequest {
                require_tags: sets_,
                ..Default::default()
            };
            let mut got: Vec<String> = world
                .list_with(&s1(), req)
                .await
                .expect("list")
                .pages
                .into_iter()
                .map(|p| p.id)
                .collect();
            got.sort();
            got
        }
    };
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    assert_eq!(
        ids(sets(&[&[T1]])).await,
        sorted(vec![a.clone(), b.clone()])
    );
    assert_eq!(ids(sets(&[&[T1], &[T2]])).await, vec![a.clone()]);
    assert_eq!(
        ids(sets(&[&[T2, T3]])).await,
        sorted(vec![a.clone(), c.clone()]),
        "one alias-expanded set matches any of its ids"
    );
    // An empty set matches nothing.
    assert!(ids(sets(&[&[]])).await.is_empty());
    // The filter and the name filter compose.
    let req = ListWikiPagesRequest {
        name: Some("runbook".into()),
        require_tags: sets(&[&[T3]]),
        ..Default::default()
    };
    let got = world.list_with(&s1(), req).await.expect("both");
    assert_eq!(
        got.pages.into_iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![c]
    );
}

#[tokio::test]
async fn six_hundred_pages_list_50_by_default_and_500_at_most() {
    let world = World::fresh("wiki_db_list_bounds").await;
    world.seed(600).await;
    assert_eq!(world.list(&s1(), 0, "").await.expect("0").pages.len(), 50);
    assert_eq!(
        world.list(&s1(), 1000, "").await.expect("1000").pages.len(),
        500
    );
}

#[tokio::test]
async fn a_negative_page_size_is_refused() {
    let world = World::fresh("wiki_db_list_negative").await;
    let status = world.list(&s1(), -1, "").await.expect_err("-1");
    assert_eq!(status.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn a_nul_in_the_name_filter_or_a_tag_set_is_invalid_argument() {
    let world = World::fresh("wiki_db_list_nul").await;
    let name = ListWikiPagesRequest {
        name: Some("n\0".into()),
        ..Default::default()
    };
    assert_eq!(
        world.list_with(&s1(), name).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let tags = ListWikiPagesRequest {
        require_tags: sets(&[&["t\0"]]),
        ..Default::default()
    };
    assert_eq!(
        world.list_with(&s1(), tags).await.unwrap_err().code(),
        Code::InvalidArgument
    );
}
