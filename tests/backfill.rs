//! W9: the chunk backfill (plan, Design "Chunks and search"). Pages whose
//! chunk rows a test deleted stand for pages written before migration 4.
//! Every case runs against a real PostgreSQL 17 (`YADGAR_TEST_PG_DSN`).

mod support;

use std::sync::{Arc, Mutex};

use support::wiki::*;
use support::World;
use yadgar_wiki_db::backfill;
use yadgar_wiki_db::chunk::split;

async fn rows(world: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM wiki_page_chunk")
        .fetch_one(&world.pool)
        .await
        .expect("count")
}

/// Every chunk row is at its page's version, and each live page has exactly
/// its splitter's chunks.
async fn assert_every_page_chunked_at_its_version(world: &World) {
    let stale: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM wiki_page_chunk c JOIN wiki_page p ON p.id = c.page_id \
         WHERE c.version <> p.version",
    )
    .fetch_one(&world.pool)
    .await
    .expect("stale");
    assert_eq!(stale, 0, "no chunk row of an older version remains");
    let pages: Vec<(String, String)> =
        sqlx::query_as("SELECT id, content FROM wiki_page WHERE deleted_at IS NULL")
            .fetch_all(&world.pool)
            .await
            .expect("pages");
    for (id, content) in pages {
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM wiki_page_chunk WHERE page_id = $1")
            .bind(&id)
            .fetch_one(&world.pool)
            .await
            .expect("count");
        assert_eq!(n as usize, split(&content).len(), "{id}");
    }
}

async fn forget_chunks(world: &World) {
    sqlx::query("DELETE FROM wiki_page_chunk")
        .execute(&world.pool)
        .await
        .expect("delete");
}

/// Criterion: the backfill writes the missing chunks in bounded batches, the
/// gauge's value reaches 0, and a search finds those pages.
#[tokio::test]
async fn the_backfill_chunks_every_page_in_bounded_batches_down_to_zero() {
    let world = World::fresh("wiki_db_backfill_batches").await;
    for i in 0..7 {
        world
            .created(
                &s1(),
                page(&format!("Page {i}"), &format!("# H{i}\nborrow {i}\n")),
            )
            .await;
    }
    let deleted = world.created(&s1(), page("Deleted", "gone")).await;
    world.delete(&s1(), &deleted, 1).await.expect("delete");
    forget_chunks(&world).await;
    assert_eq!(rows(&world).await, 0);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let chunked = backfill::run(&world.pool, 3, move |left| {
        sink.lock().expect("lock").push(left)
    })
    .await
    .expect("backfill");

    assert_eq!(chunked, 7, "the seven live pages, not the deleted one");
    let found = world.found(&s1(), "borrow").await;
    assert_eq!(found.len(), 7, "a search finds the backfilled pages");
    let seen = seen.lock().expect("lock").clone();
    assert_eq!(seen, [7, 4, 1, 0, 0], "three batches of at most 3, then 0");
    assert_every_page_chunked_at_its_version(&world).await;
    let deleted_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM wiki_page_chunk WHERE page_id = $1")
            .bind(&deleted)
            .fetch_one(&world.pool)
            .await
            .expect("count");
    assert_eq!(deleted_rows, 0, "a deleted page is not chunked");
}

/// A page chunked at its current version is left alone: a second run chunks
/// nothing.
#[tokio::test]
async fn a_chunked_page_is_not_chunked_again() {
    let world = World::fresh("wiki_db_backfill_idle").await;
    world.created(&s1(), page("Page", "# H\nbody\n")).await;
    let chunked = backfill::run(&world.pool, backfill::BATCH_PAGES, |_| {})
        .await
        .expect("backfill");
    assert_eq!(chunked, 0);
}

/// Criterion: a write that races the backfill leaves only the newer
/// version's chunks. Each round forgets every chunk row, then runs the
/// backfill and a burst of updates at once.
#[tokio::test]
async fn a_write_racing_the_backfill_leaves_only_the_newer_versions_chunks() {
    let world = World::fresh("wiki_db_backfill_race").await;
    let big = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/chunk/utf8.txt"
    ))
    .expect("fixture");
    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(world.created(&s1(), page(&format!("P{i}"), &big)).await);
    }
    for (round, version) in (0..10).zip(1u64..) {
        forget_chunks(&world).await;
        let backfilled = backfill::run(&world.pool, 1, |_| {});
        let edits = async {
            for id in &ids {
                world
                    .edited(&s1(), id, version, &format!("# Round {round}\n{big}"))
                    .await;
            }
        };
        let (done, ()) = tokio::join!(backfilled, edits);
        done.expect("backfill");
        assert_every_page_chunked_at_its_version(&world).await;
    }
}

/// Criterion ("when wiki-db boots"): the real binary runs the backfill on
/// boot, and the pages it finds unchunked have their chunks after it.
#[tokio::test]
async fn the_binary_runs_the_backfill_on_boot() {
    let name = "wiki_db_backfill_boot";
    support::fresh_boot_database(name).await;
    let dir = std::env::temp_dir().join(format!("wiki-db-backfill-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let password_file = dir.join("password");
    let vars = support::boot_cleartext_env(name, &password_file);

    // The first boot migrates; then two pages are written straight to the
    // table, as pages written before migration 4 were.
    let mut first = support::Booted::start(&vars);
    first.wait_until_listening();
    first.terminate();
    let pool = sqlx::PgPool::connect(&format!("{}/{name}", support::base_dsn()))
        .await
        .expect("pool");
    for id in ["yadgar:wiki:old-1", "yadgar:wiki:old-2"] {
        sqlx::query(
            "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility, \
             created_by, updated_by, created_at, updated_at, title, content, content_bytes) \
             VALUES ($1, 1, 'p', 'u', 1, 'u', 'u', now(), now(), 'Old', '# Old\nborrow\n', 13)",
        )
        .bind(id)
        .execute(&pool)
        .await
        .expect("insert");
    }

    let mut second = support::Booted::start(&vars);
    let line = second.wait_for_line("the backfill's line", support::BOOT_DEADLINE, |l| {
        l.contains("wiki-db chunk backfill finished")
    });
    second.terminate();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        line.contains("chunked=2") || line.contains("\"chunked\":2"),
        "{line}"
    );

    let chunked: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT page_id) FROM wiki_page_chunk WHERE version = 1")
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(chunked, 2);
}
