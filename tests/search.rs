//! W9: `SearchWikiPages` (plan, Design "Chunks and search"; ADR-1679,
//! ADR-1638). Every case runs against a real PostgreSQL 17 with pg_textsearch
//! (`YADGAR_TEST_PG_DSN`).

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::{ScopeProjectClass, Visibility};
use yadgar_wiki_db::pb::yadgar::wiki::v1::{SearchWikiPagesRequest, WikiPage};
use yadgar_wiki_db::project_arm::ProjectArm;

fn private(title: &str, content: &str) -> WikiPage {
    with_visibility(page(title, content), Visibility::Private, "")
}

fn project(title: &str, content: &str) -> WikiPage {
    with_visibility(page(title, content), Visibility::Project, "")
}

/// Criterion: pages `"borrow checker"` and `"lifetimes"`; `borrow` with
/// limit 10 returns the first page only, with a positive score.
#[tokio::test]
async fn a_search_returns_the_matching_page_only_with_a_positive_score() {
    let world = World::fresh("wiki_db_search_basic").await;
    let first = world
        .created(&s1(), private("First", "borrow checker"))
        .await;
    world.created(&s1(), private("Second", "lifetimes")).await;

    let hits = world
        .search(&s1(), "borrow", 10)
        .await
        .expect("search")
        .hits;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].id, first);
    assert!(hits[0].score > 0.0, "{}", hits[0].score);
    assert_eq!(hits[0].title, "First");
    assert_eq!(hits[0].version, 1);
    assert_eq!(hits[0].snippet, "borrow checker");
}

/// Filler with no form of the search term.
fn filler(bytes: usize) -> String {
    let line = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda\n";
    let mut out = String::new();
    while out.len() + line.len() <= bytes {
        out.push_str(line);
        if out.len() % 700 < line.len() {
            out.push('\n');
        }
    }
    out
}

/// Criterion: a 200,000-byte page with `borrow` only under `## Ownership`,
/// about 150,000 bytes in. The hit's snippet holds `borrow`, is at most 1,024
/// bytes, ends on a character boundary and is not the page's first 1,024
/// bytes; its anchor is `ownership` and its heading path ends with
/// `Ownership` (ADR-1679: "The snippet is that passage, never the page
/// prefix.").
#[tokio::test]
async fn the_snippet_is_the_matching_passage_never_the_page_prefix() {
    let world = World::fresh("wiki_db_search_passage").await;
    let mut content = String::from("# Guide\n");
    content.push_str(&filler(150_000));
    content.push_str("## Ownership\nThe borrow checker enforces ownership — “ü”.\n\n");
    let rest = 200_000 - content.len();
    content.push_str("## Later\n");
    content.push_str(&filler(rest - "## Later\n".len()));
    assert!(
        (199_000..=200_100).contains(&content.len()),
        "{}",
        content.len()
    );
    let at = content.find("borrow").expect("borrow");
    assert!((149_000..152_000).contains(&at), "{at}");

    let id = world.created(&s1(), private("Guide", &content)).await;
    let hits = world
        .search(&s1(), "borrow", 10)
        .await
        .expect("search")
        .hits;
    assert_eq!(hits.len(), 1, "{hits:?}");
    let hit = &hits[0];
    assert_eq!(hit.id, id);
    assert!(hit.snippet.contains("borrow"), "{:?}", hit.snippet);
    assert!(hit.snippet.len() <= 1024, "{}", hit.snippet.len());
    assert!(std::str::from_utf8(hit.snippet.as_bytes()).is_ok());
    assert!(content.contains(&hit.snippet), "a passage of the content");
    assert_ne!(hit.snippet.as_str(), &content[..1024]);
    assert_eq!(hit.anchor, "ownership");
    assert_eq!(
        hit.heading_path.last().map(String::as_str),
        Some("Ownership")
    );
}

/// Criterion: a page with `borrow` in five of its chunks is one hit.
#[tokio::test]
async fn a_page_with_five_matching_chunks_is_one_hit() {
    let world = World::fresh("wiki_db_search_one_per_page").await;
    let content: String = (1..=5)
        .map(|i| format!("# Part {i}\nborrow number {i}\n"))
        .collect();
    let id = world.created(&s1(), private("Parts", &content)).await;
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM wiki_page_chunk WHERE page_id = $1 AND text LIKE '%borrow%'",
    )
    .bind(&id)
    .fetch_one(&world.pool)
    .await
    .expect("rows");
    assert_eq!(rows, 5, "five matching chunks");

    let hits = world
        .search(&s1(), "borrow", 10)
        .await
        .expect("search")
        .hits;
    let mine: Vec<_> = hits.iter().filter(|h| h.id == id).collect();
    assert_eq!(mine.len(), 1, "{hits:?}");
    assert_eq!(hits.len(), 1);
}

/// Criterion: a match in `title` only returns the page.
#[tokio::test]
async fn a_match_in_the_title_only_returns_the_page() {
    let world = World::fresh("wiki_db_search_title").await;
    let id = world
        .created(&s1(), private("Borrow rules", "lifetimes only"))
        .await;
    let empty = world.created(&s1(), private("Borrow notes", "")).await;
    let mut found = world.found(&s1(), "borrow").await;
    found.sort();
    let mut want = vec![id, empty];
    want.sort();
    assert_eq!(found, want);
}

/// Criterion: `exclude_ids` naming the first page drops it; `require_tags
/// [{T1}]` keeps only pages whose stored tags contain `T1` (ids, ADR-1799).
#[tokio::test]
async fn exclude_ids_and_require_tags_filter_the_hits() {
    let world = World::fresh("wiki_db_search_filters").await;
    let tagged = |title: &str, tags: &[&str]| WikiPage {
        tags: tags.iter().map(|t| (*t).to_string()).collect(),
        ..private(title, "borrow checker")
    };
    let first = world.created(&s1(), tagged("First", &[T1])).await;
    let second = world.created(&s1(), tagged("Second", &[T2])).await;
    let third = world.created(&s1(), tagged("Third", &[T1, T3])).await;

    let excluded = world
        .search_with(
            &s1(),
            SearchWikiPagesRequest {
                query_text: "borrow".into(),
                exclude_ids: vec![first.clone()],
                ..Default::default()
            },
        )
        .await
        .expect("search");
    let mut ids: Vec<String> = excluded.hits.into_iter().map(|h| h.id).collect();
    ids.sort();
    let mut want = vec![second.clone(), third.clone()];
    want.sort();
    assert_eq!(ids, want);

    let required = world
        .search_with(
            &s1(),
            SearchWikiPagesRequest {
                query_text: "borrow".into(),
                require_tags: sets(&[&[T1]]),
                ..Default::default()
            },
        )
        .await
        .expect("search");
    let mut ids: Vec<String> = required.hits.iter().map(|h| h.id.clone()).collect();
    ids.sort();
    let mut want = vec![first, third.clone()];
    want.sort();
    assert_eq!(ids, want);
    let third_hit = required.hits.iter().find(|h| h.id == third).expect("third");
    assert_eq!(third_hit.tags, [T1, T3], "the page's stored tag ids");
}

/// Criterion: a PRIVATE page of `u1` is not returned to `u2`; a PROJECT page
/// of `u1` in `acme/a` is returned to `u2` under `acme/a`; a deleted page is
/// never returned.
#[tokio::test]
async fn reach_private_project_and_deleted() {
    let world = World::fresh("wiki_db_search_reach").await;
    let private_id = world.created(&s1(), private("Mine", "borrow a")).await;
    let shared = world.created(&s1(), project("Ours", "borrow b")).await;
    let deleted = world.created(&s1(), private("Gone", "borrow c")).await;
    world.delete(&s1(), &deleted, 1).await.expect("delete");

    let u2 = world.found(&u2_in(P_A), "borrow").await;
    assert_eq!(u2, std::slice::from_ref(&shared));
    let u1 = world.found(&s1(), "borrow").await;
    assert!(u1.contains(&private_id) && u1.contains(&shared), "{u1:?}");
    assert!(!u1.contains(&deleted), "a deleted page is never returned");
}

/// Criterion: 500 PRIVATE pages of `u1` and one PROJECT page of `u3` in
/// `acme/a`, each holding `borrow`; `u2` searching with limit 10 gets the
/// PROJECT page: the reach filter loses no readable page behind unreadable
/// higher-scored chunks.
#[tokio::test]
async fn no_readable_page_is_lost_behind_unreadable_better_chunks() {
    let world = World::fresh("wiki_db_search_reach_500").await;
    for i in 0..500 {
        world
            .created(&s1(), private(&format!("P{i}"), "borrow borrow borrow"))
            .await;
    }
    let mut u3 = scope("u3", P_A, ScopeProjectClass::Org);
    u3.team_ids = vec!["t3".into()];
    let long = format!("{}borrow once\n", filler(900));
    let shared = world.created(&u3, project("Shared", &long)).await;

    let all = world.search(&s1(), "borrow", 10).await.expect("u1").hits;
    assert_eq!(all.len(), 10);
    assert!(
        all.iter().all(|h| h.id != shared),
        "u1's 500 pages outscore the shared page"
    );
    let u2 = world.found(&u2_in(P_A), "borrow").await;
    assert_eq!(u2, [shared]);
}

/// Criterion: `limit 0` is at most 20 hits, `limit 500` at most 200; a
/// negative limit is INVALID_ARGUMENT.
#[tokio::test]
async fn the_limit_is_bounded() {
    let world = World::fresh("wiki_db_search_limit").await;
    for i in 0..210 {
        world
            .created(&s1(), private(&format!("P{i}"), "borrow checker"))
            .await;
    }
    let zero = world.search(&s1(), "borrow", 0).await.expect("0").hits;
    assert_eq!(zero.len(), 20);
    let big = world.search(&s1(), "borrow", 500).await.expect("500").hits;
    assert_eq!(big.len(), 200);
    let negative = world.search(&s1(), "borrow", -1).await.expect_err("-1");
    assert_eq!(negative.code(), Code::InvalidArgument);
    assert!(negative.message().contains("limit"), "{negative:?}");
}

/// Best score first, ties by id ascending.
#[tokio::test]
async fn hits_are_best_first_then_by_id() {
    let world = World::fresh("wiki_db_search_order").await;
    let weak = world
        .created(&s1(), private("Weak", &format!("{}borrow\n", filler(600))))
        .await;
    // The same title and content, so the two scores tie and the id decides.
    let a = world.created(&s1(), private("Same", "borrow borrow")).await;
    let b = world.created(&s1(), private("Same", "borrow borrow")).await;
    let hits = world
        .search(&s1(), "borrow", 10)
        .await
        .expect("search")
        .hits;
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    let (first, second) = if a < b { (&a, &b) } else { (&b, &a) };
    assert_eq!(ids, [first.as_str(), second.as_str(), weak.as_str()]);
    assert_eq!(hits[0].score, hits[1].score, "a tie");
    assert!(hits[1].score > hits[2].score);
}

/// An empty or blank query matches nothing and is not refused (wiki.proto
/// names no such refusal).
#[tokio::test]
async fn an_empty_query_matches_nothing() {
    let world = World::fresh("wiki_db_search_empty").await;
    world.created(&s1(), private("First", "borrow")).await;
    for text in ["", "   "] {
        let hits = world.search(&s1(), text, 10).await.expect("search").hits;
        assert!(hits.is_empty(), "{text:?}");
    }
}

/// A query of stopwords or punctuation alone has no term to score: it matches
/// nothing, and is neither refused nor INTERNAL (ADR-1621).
#[tokio::test]
async fn a_query_with_no_term_matches_nothing() {
    let world = World::fresh("wiki_db_search_no_term").await;
    world
        .created(&s1(), private("The page", "the borrow"))
        .await;
    for text in ["the", "!!!", "the and of", "-- ;"] {
        let hits = world.search(&s1(), text, 10).await.expect("search").hits;
        assert!(hits.is_empty(), "{text:?}: {hits:?}");
    }
}

/// Only head-version chunks: after an update the old text no longer matches.
#[tokio::test]
async fn only_the_current_version_is_searched() {
    let world = World::fresh("wiki_db_search_head").await;
    let id = world
        .created(&s1(), private("Page", "borrow checker"))
        .await;
    world.edited(&s1(), &id, 1, "lifetimes").await;
    assert!(world.found(&s1(), "borrow").await.is_empty());
    let hits = world
        .search(&s1(), "lifetimes", 10)
        .await
        .expect("search")
        .hits;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].version, 2);
}

/// With `owner_reads_own_record` absent the search is INVALID_ARGUMENT.
#[tokio::test]
async fn an_unstated_owner_setting_is_invalid_argument() {
    let world = World::fresh("wiki_db_search_setting").await;
    let mut unstated = s1();
    unstated.owner_reads_own_record = None;
    let status = world
        .search(&unstated, "borrow", 10)
        .await
        .expect_err("refused");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(
        status.message().contains("owner_reads_own_record"),
        "{status:?}"
    );
}

/// Criterion (WO18 (g)): a PROJECT page of `u1` is a hit for `u2` in the same
/// project with `orgGrants` `enforcing`, and not a hit at `counting`.
#[tokio::test]
async fn a_project_page_is_a_hit_only_with_org_grants_enforcing() {
    let on = World::fresh("wiki_db_search_arm_on").await;
    let id = on.created(&s1(), project("Shared", "borrow")).await;
    assert_eq!(on.found(&u2_in(P_A), "borrow").await, [id]);

    let off = World::with_arm("wiki_db_search_arm_off", ProjectArm::Off).await;
    let id = off.created(&s1(), project("Shared", "borrow")).await;
    assert!(off.found(&u2_in(P_A), "borrow").await.is_empty());
    assert_eq!(off.found(&s1(), "borrow").await, [id]);
}
