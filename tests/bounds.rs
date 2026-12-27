//! The field bounds `wiki.proto` states on `WikiPage` and refuses on
//! `CreateWikiPageRequest` (ADR-1621, ADR-1673, ADR-1679): content in UTF-8
//! bytes, title, name and category in code points, the tag and link counts,
//! and the link format. Each refusal is `INVALID_ARGUMENT` naming the field,
//! and writes no row.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::wiki::v1::WikiPage;

async fn refused(world: &World, field: &str, page: WikiPage) {
    let before = world.rows().await;
    let status = world.create(&s1(), page).await.expect_err(field);
    assert_eq!(status.code(), Code::InvalidArgument, "{field}: {status:?}");
    assert!(status.message().contains(field), "{field}: {status:?}");
    assert_eq!(world.rows().await, before, "{field}: no row exists");
}

#[tokio::test]
async fn content_of_1_048_576_bytes_is_stored_and_one_more_is_refused() {
    let world = World::fresh("wiki_db_bounds_content").await;
    let at = WikiPage {
        content: "x".repeat(1_048_576),
        ..runbook()
    };
    world.create(&s1(), at).await.expect("1,048,576 bytes");
    refused(
        &world,
        "content",
        WikiPage {
            content: "x".repeat(1_048_577),
            ..runbook()
        },
    )
    .await;
    // Bytes, not characters: 349,526 three-byte characters are 1,048,578 bytes.
    refused(
        &world,
        "content",
        WikiPage {
            content: "€".repeat(349_526),
            ..runbook()
        },
    )
    .await;
}

#[tokio::test]
async fn a_title_is_1_to_256_code_points() {
    let world = World::fresh("wiki_db_bounds_title").await;
    // Code points, not bytes: 256 two-byte characters are allowed.
    for title in ["t".repeat(256), "é".repeat(256), "t".into()] {
        let page = WikiPage { title, ..runbook() };
        world.create(&s1(), page).await.expect("a title in bounds");
    }
    for title in ["t".repeat(257), String::new()] {
        refused(&world, "title", WikiPage { title, ..runbook() }).await;
    }
}

#[tokio::test]
async fn a_name_over_255_or_a_category_over_64_code_points_is_refused() {
    let world = World::fresh("wiki_db_bounds_name_category").await;
    let at = WikiPage {
        name: "é".repeat(255),
        category: "é".repeat(64),
        ..runbook()
    };
    world.create(&s1(), at).await.expect("at both bounds");
    let empty = WikiPage {
        name: String::new(),
        ..runbook()
    };
    world
        .create(&s1(), empty)
        .await
        .expect("a name may be empty");
    refused(
        &world,
        "name",
        WikiPage {
            name: "n".repeat(256),
            ..runbook()
        },
    )
    .await;
    refused(
        &world,
        "category",
        WikiPage {
            category: "c".repeat(65),
            ..runbook()
        },
    )
    .await;
}

#[tokio::test]
async fn thirty_two_tags_are_stored_and_thirty_three_are_refused() {
    let world = World::fresh("wiki_db_bounds_tags").await;
    let tags = |n: usize| -> Vec<String> { (0..n).map(|i| format!("yadgar:tag:{i}")).collect() };
    let at = WikiPage {
        tags: tags(32),
        ..runbook()
    };
    world.create(&s1(), at).await.expect("32 tags");
    refused(
        &world,
        "tags",
        WikiPage {
            tags: tags(33),
            ..runbook()
        },
    )
    .await;
}

#[tokio::test]
async fn a_link_must_be_a_yadgar_urn_of_at_most_160_bytes_and_100_at_most() {
    let world = World::fresh("wiki_db_bounds_links").await;
    let ok = WikiPage {
        links: vec!["yadgar:task:0190-x".into()],
        ..runbook()
    };
    world.create(&s1(), ok).await.expect("a URN link");
    let at_width = format!("yadgar:task:{}", "x".repeat(160 - "yadgar:task:".len()));
    let hundred = WikiPage {
        links: (0..99)
            .map(|i| format!("yadgar:task:{i}"))
            .chain([at_width])
            .collect(),
        ..runbook()
    };
    world
        .create(&s1(), hundred)
        .await
        .expect("100 links, one of 160 bytes");
    let over_width = format!("yadgar:task:{}", "x".repeat(161 - "yadgar:task:".len()));
    for bad in [
        "runbook".to_string(),
        "yadgar:task:".into(),
        "yadgar::x".into(),
        "yadgar:Task:x".into(),
        "yadgar:task_x:y".into(),
        "Yadgar:task:x".into(),
        "yadgar:task:a\nb".into(),
        over_width,
    ] {
        refused(
            &world,
            "links",
            WikiPage {
                links: vec![bad],
                ..runbook()
            },
        )
        .await;
    }
    refused(
        &world,
        "links",
        WikiPage {
            links: (0..101).map(|i| format!("yadgar:task:{i}")).collect(),
            ..runbook()
        },
    )
    .await;
}
