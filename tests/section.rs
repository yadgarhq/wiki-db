//! W9: `GetWikiPageSection` (plan, Design "Chunks and search"; ADR-1679).
//! Every case runs against a real PostgreSQL 17 (`YADGAR_TEST_PG_DSN`).

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::common::v1::Visibility;
use yadgar_wiki_db::project_arm::ProjectArm;

const CONTENT: &str = "# A\nx\n## B\ny\n# C\nz\n";

/// Criterion: `GetWikiPageSection(id, "a")` returns from `# A` to the next
/// heading of the same or a higher level, with heading path `["A"]`; `"b"`
/// returns `## B` alone.
#[tokio::test]
async fn a_section_runs_to_the_next_heading_of_the_same_or_higher_level() {
    let world = World::fresh("wiki_db_section_read").await;
    let id = world.created(&s1(), page("Sections", CONTENT)).await;

    let a = world.section(&s1(), &id, "a").await.expect("a");
    assert_eq!(a.content, "# A\nx\n## B\ny\n");
    assert_eq!(a.heading_path, ["A"]);
    assert_eq!(a.anchor, "a");
    assert_eq!(a.id, id);
    assert_eq!(a.version, 1);

    let b = world.section(&s1(), &id, "b").await.expect("b");
    assert_eq!(b.content, "## B\ny\n");
    assert_eq!(b.heading_path, ["A", "B"]);

    let c = world.section(&s1(), &id, "c").await.expect("c");
    assert_eq!(c.content, "# C\nz\n");
}

/// The empty anchor is the text before the first heading, with an empty path;
/// a page with none answers NOT_FOUND for it (wiki.proto).
#[tokio::test]
async fn the_empty_anchor_is_the_text_before_the_first_heading() {
    let world = World::fresh("wiki_db_section_preamble").await;
    let with = world.created(&s1(), page("Intro", "intro\n# A\nx\n")).await;
    let intro = world.section(&s1(), &with, "").await.expect("preamble");
    assert_eq!(intro.content, "intro\n");
    assert!(intro.heading_path.is_empty());

    let without = world.created(&s1(), page("No intro", CONTENT)).await;
    let status = world.section(&s1(), &without, "").await.expect_err("none");
    assert_eq!(status.code(), Code::NotFound);
}

/// The section of the CURRENT content: after an update, the new text.
#[tokio::test]
async fn a_section_reads_the_current_version() {
    let world = World::fresh("wiki_db_section_current").await;
    let id = world.created(&s1(), page("Sections", CONTENT)).await;
    world.edited(&s1(), &id, 1, "# A\nnew\n").await;
    let a = world.section(&s1(), &id, "a").await.expect("a");
    assert_eq!(a.content, "# A\nnew\n");
    assert_eq!(a.version, 2);
}

/// Criterion: a PRIVATE page of `u1` read by `u2`, a deleted page, and an
/// anchor the page does not have each answer NOT_FOUND with one message text
/// (and an unknown or empty id too).
#[tokio::test]
async fn out_of_reach_deleted_and_unknown_anchor_are_one_not_found() {
    let world = World::fresh("wiki_db_section_not_found").await;
    let private = world
        .created(
            &s1(),
            with_visibility(page("Private", CONTENT), Visibility::Private, ""),
        )
        .await;
    let deleted = world.created(&s1(), page("Deleted", CONTENT)).await;
    world.delete(&s1(), &deleted, 1).await.expect("delete");

    let answers = [
        world.section(&u2_in(P_A), &private, "a").await,
        world.section(&s1(), &deleted, "a").await,
        world.section(&s1(), &private, "nope").await,
        world.section(&s1(), "yadgar:wiki:unknown", "a").await,
        world.section(&s1(), "", "a").await,
    ];
    let first = answers[0]
        .as_ref()
        .expect_err("not found")
        .message()
        .to_string();
    for answer in answers {
        let status = answer.expect_err("not found");
        assert_eq!(status.code(), Code::NotFound, "{status:?}");
        assert_eq!(status.message(), first, "one text: {status:?}");
    }
}

/// Criterion: with `owner_reads_own_record` absent it answers
/// INVALID_ARGUMENT.
#[tokio::test]
async fn an_unstated_owner_setting_is_invalid_argument() {
    let world = World::fresh("wiki_db_section_setting").await;
    let id = world.created(&s1(), page("Sections", CONTENT)).await;
    let mut unstated = s1();
    unstated.owner_reads_own_record = None;
    let status = world
        .section(&unstated, &id, "a")
        .await
        .expect_err("refused");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert!(
        status.message().contains("owner_reads_own_record"),
        "{status:?}"
    );
}

/// Criterion (WO18 (g)): a PROJECT page of `u1` in `acme/a` is read by `u2`
/// in the same project with `orgGrants` `enforcing`; at `counting` it is
/// NOT_FOUND.
#[tokio::test]
async fn a_project_page_is_read_only_with_org_grants_enforcing() {
    let on = World::fresh("wiki_db_section_arm_on").await;
    let id = on
        .created(
            &s1(),
            with_visibility(page("Shared", CONTENT), Visibility::Project, ""),
        )
        .await;
    let read = on.section(&u2_in(P_A), &id, "b").await.expect("enforcing");
    assert_eq!(read.content, "## B\ny\n");

    let off = World::with_arm("wiki_db_section_arm_off", ProjectArm::Off).await;
    let id = off
        .created(
            &s1(),
            with_visibility(page("Shared", CONTENT), Visibility::Project, ""),
        )
        .await;
    let status = off
        .section(&u2_in(P_A), &id, "b")
        .await
        .expect_err("counting");
    assert_eq!(status.code(), Code::NotFound);
    off.section(&s1(), &id, "b")
        .await
        .expect("the owner reads it");
}
