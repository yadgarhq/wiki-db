//! W11 (wiki plan § W11; ADR-1619, ADR-1719, ADR-1721, ADR-1841): the claim
//! sweep and the tombstone sweep, through the shared `yadgar-sweep` crate's
//! PostgreSQL arm. `T` is the tombstone window, 30 days here; `C` the claim
//! window, 30 days; `N` the page cap. Every tombstone these tests erase has its
//! forget marker set, unless a test says it is NULL (WO10 (f2)).
//!
//! The two seeded criteria (WO7 (a)) have no test here: `wiki_page` has no
//! `origin` column and wiki-db serves no `SyncWikiPages` until the seeds plan's
//! SD-W2. The sweep filters on no origin, so a seeded tombstone is erased as any
//! other; SD-W2 carries both tests (yaadgaar #1016).

mod support;

use std::sync::Arc;
use std::time::Duration;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_sweep::pg::run_pass;
use yadgar_sweep::{Hooks, Outcome, PassReport};
use yadgar_wiki_db::sweep::{self, ClaimBatch, TombstoneBatch};

const T: i32 = 30;
const C: i32 = 30;

/// Insert a tombstone past the service: a page of `U1` deleted `days_ago`
/// days ago, with `versions` version rows and `chunks` chunk rows, and its
/// forget marker set or NULL.
async fn tombstone(w: &World, id: &str, days_ago: i32, versions: i32, chunks: i32, marker: bool) {
    sqlx::query(
        "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility, created_by,
                                updated_by, created_at, updated_at, deleted_at, title, content,
                                content_bytes, forget_enqueued_at)
         VALUES ($1, $2, $3, $4, 1, $4, $4, now(), now(),
                 now() - make_interval(days => $5), 't', 'c', 1,
                 CASE WHEN $6 THEN now() END)",
    )
    .bind(id)
    .bind(i64::from(versions.max(1)))
    .bind(P_A)
    .bind(U1)
    .bind(days_ago)
    .bind(marker)
    .execute(&w.pool)
    .await
    .expect("page row");
    children(w, id, 1, versions, chunks).await;
}

/// Version rows `from..=to` and `chunks` chunk rows of page `id`.
async fn children(w: &World, id: &str, from: i32, to: i32, chunks: i32) {
    sqlx::query(
        "INSERT INTO wiki_page_version (page_id, version, name, title, content, content_bytes,
                                        category, tags, links, updated_by, created_at)
         SELECT $1, g, '', 't', 'c', 1, '', '[]', '[]', $2, now()
         FROM generate_series($3::int, $4::int) g",
    )
    .bind(id)
    .bind(U1)
    .bind(from)
    .bind(to)
    .execute(&w.pool)
    .await
    .expect("version rows");
    sqlx::query(
        "INSERT INTO wiki_page_chunk (page_id, version, ordinal, heading_level, heading_path,
                                      anchor, text, text_sha256, search_text)
         SELECT $1, 1, g, 0, '[]', '', 'x', sha256('x'::bytea), 'x'
         FROM generate_series(0, $2::int - 1) g",
    )
    .bind(id)
    .bind(chunks)
    .execute(&w.pool)
    .await
    .expect("chunk rows");
}

/// Move a page deleted through the service back `days_ago` days, with its
/// forget marker set.
async fn age(w: &World, id: &str, days_ago: i32) {
    sqlx::query(
        "UPDATE wiki_page SET deleted_at = now() - make_interval(days => $2),
                              forget_enqueued_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(days_ago)
    .execute(&w.pool)
    .await
    .expect("age");
}

/// Rows of `id` in the page, version and chunk tables.
async fn rows_of(w: &World, id: &str) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM wiki_page WHERE id = $1),
                (SELECT count(*) FROM wiki_page_version WHERE page_id = $1),
                (SELECT count(*) FROM wiki_page_chunk WHERE page_id = $1)",
    )
    .bind(id)
    .fetch_one(&w.pool)
    .await
    .expect("rows")
}

/// The page row of `id` as JSON, every column, or None.
async fn row(w: &World, id: &str) -> Option<serde_json::Value> {
    sqlx::query_scalar("SELECT to_jsonb(p) FROM wiki_page p WHERE id = $1")
        .bind(id)
        .fetch_optional(&w.pool)
        .await
        .expect("row")
}

async fn pages(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM wiki_page")
        .fetch_one(&w.pool)
        .await
        .expect("count")
}

async fn tombstone_pass(w: &World, n: u32) -> PassReport {
    let spec = sweep::tombstone_spec(T as u32).expect("spec");
    run_pass(&w.pool, &spec, &TombstoneBatch::new(n)).await
}

fn id(n: i32) -> String {
    format!("yadgar:wiki:00000000-0000-7000-8000-{n:012}")
}

#[tokio::test]
async fn a_tombstone_past_the_window_is_erased_with_its_versions_and_chunks() {
    let w = World::fresh("wiki_db_sweep_erase").await;
    let id = w.created(&s1(), runbook()).await;
    w.edited(&s1(), &id, 1, "c2").await;
    w.edited(&s1(), &id, 2, "# a\n\nc3\n\n# b\n\nmore").await;
    w.delete(&s1(), &id, 3).await.expect("delete");
    age(&w, &id, T + 1).await;
    let (_, versions, chunks) = rows_of(&w, &id).await;
    assert_eq!(versions, 3);
    assert!(chunks >= 1, "the page has chunk rows");

    let report = tombstone_pass(&w, 100).await;

    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    assert_eq!(rows_of(&w, &id).await, (0, 0, 0));
    assert_eq!(report.deleted, 1 + 3 + chunks as u64, "rows are the unit");
}

#[tokio::test]
async fn a_tombstone_inside_the_window_and_a_live_page_do_not_change() {
    let w = World::fresh("wiki_db_sweep_young").await;
    tombstone(&w, &id(1), T - 1, 2, 1, true).await;
    let live = w.created(&s1(), runbook()).await;
    let (young, alive) = (row(&w, &id(1)).await, row(&w, &live).await);
    let (young_rows, live_rows) = (rows_of(&w, &id(1)).await, rows_of(&w, &live).await);

    let report = tombstone_pass(&w, 100).await;

    assert_eq!((report.outcome, report.deleted), (Outcome::Ok, 0));
    assert_eq!(row(&w, &id(1)).await, young);
    assert_eq!(row(&w, &live).await, alive);
    assert_eq!(rows_of(&w, &id(1)).await, young_rows);
    assert_eq!(rows_of(&w, &live).await, live_rows);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pass_stopped_after_one_batch_leaves_a_hidden_page_the_next_pass_finishes() {
    let w = World::fresh("wiki_db_sweep_stopped").await;
    let id = w.created(&s1(), runbook()).await;
    children(&w, &id, 2, 2500, 0).await; // 2,500 version rows in all
    sqlx::query("UPDATE wiki_page SET version = 2500 WHERE id = $1")
        .bind(&id)
        .execute(&w.pool)
        .await
        .expect("head");
    w.delete(&s1(), &id, 2500).await.expect("delete");
    age(&w, &id, T + 1).await;
    let chunks = rows_of(&w, &id).await.2;
    assert!(chunks >= 1);

    // The test hook: after the first committed batch, ask the loop to stop.
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = Arc::new(std::sync::Mutex::new(Some(stop_tx)));
    let hooks = Hooks::new().after_batch(Arc::new(move || {
        let stop_tx = stop_tx.clone();
        Box::pin(async move {
            if let Some(tx) = stop_tx.lock().expect("hook").take() {
                let _ = tx.send(());
            }
            // Let the shutdown watcher see the signal before the next batch.
            tokio::time::sleep(Duration::from_millis(300)).await;
        })
    }));
    let spec = sweep::tombstone_spec(T as u32)
        .expect("spec")
        .with_hooks(hooks);
    assert_eq!(spec.batch_size(), 1000);
    let handle = yadgar_sweep::pg::spawn(w.pool.clone(), spec, TombstoneBatch::new(100), async {
        let _ = stop_rx.await;
    });
    tokio::time::timeout(Duration::from_secs(60), handle)
        .await
        .expect("the loop stops")
        .expect("the loop task");

    assert_eq!(
        rows_of(&w, &id).await,
        (1, 1500, chunks),
        "one batch of 1,000 version rows"
    );
    assert_eq!(w.stored_state(&id).await, (2500, true), "deleted_at is set");
    let get = w.get(&s1(), &id).await.expect_err("hidden");
    assert_eq!(get.code(), Code::NotFound);
    let list = w.versions(&s1(), &id, 0, "").await.expect_err("hidden");
    assert_eq!(list.code(), Code::NotFound);
    let version = w.get_version(&s1(), &id, 1).await.expect_err("hidden");
    assert_eq!(version.code(), Code::NotFound);
    let started: bool =
        sqlx::query_scalar("SELECT erase_started_at IS NOT NULL FROM wiki_page WHERE id = $1")
            .bind(&id)
            .fetch_one(&w.pool)
            .await
            .expect("guard");
    assert!(started, "the first batch set erase_started_at");

    let report = tombstone_pass(&w, 100).await;
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    assert_eq!(report.deleted, 1500 + chunks as u64 + 1);
    assert_eq!(rows_of(&w, &id).await, (0, 0, 0));
}

#[tokio::test]
async fn one_pass_erases_exactly_n_pages_or_every_expired_page_if_fewer() {
    let w = World::fresh("wiki_db_sweep_cap").await;
    sqlx::query(
        "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility, created_by,
                                updated_by, created_at, updated_at, deleted_at, title, content,
                                content_bytes, forget_enqueued_at)
         SELECT 'yadgar:wiki:cap-' || g, 1, $1, $2, 1, $2, $2, now(), now(),
                now() - interval '31 days', 't', 'c', 1, now()
         FROM generate_series(1, 1000) g",
    )
    .bind(P_A)
    .bind(U1)
    .execute(&w.pool)
    .await
    .expect("pages");
    sqlx::query(
        "INSERT INTO wiki_page_version (page_id, version, name, title, content, content_bytes,
                                        category, tags, links, updated_by, created_at)
         SELECT id, 1, '', 't', 'c', 1, '', '[]', '[]', owner_user_id, now() FROM wiki_page",
    )
    .execute(&w.pool)
    .await
    .expect("versions");

    let report = tombstone_pass(&w, 100).await;
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    assert_eq!(pages(&w).await, 900, "exactly 100 pages: {report:?}");
    assert_eq!(
        report.deleted, 200,
        "100 page rows and their 100 version rows"
    );

    sqlx::query("DELETE FROM wiki_page WHERE id NOT IN (SELECT id FROM wiki_page LIMIT 40)")
        .execute(&w.pool)
        .await
        .expect("keep 40");
    let report = tombstone_pass(&w, 100).await;
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    assert_eq!(pages(&w).await, 0, "all 40: {report:?}");
}

#[tokio::test]
async fn the_nth_page_ending_a_full_batch_still_ends_the_pass_at_n() {
    // Two pages of 499 version rows: each page is 500 rows, so page 2 fills
    // the 1,000-row batch exactly as it reaches N = 2. A third page must stay.
    let w = World::fresh("wiki_db_sweep_cap_full").await;
    for n in 1..=3 {
        tombstone(&w, &id(n), T + 1, 499, 0, true).await;
    }
    let report = tombstone_pass(&w, 2).await;
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    assert_eq!(report.deleted, 1000, "{report:?}");
    assert_eq!(pages(&w).await, 1);
}

#[tokio::test]
async fn claims_older_than_the_window_go_and_younger_claims_stay() {
    let w = World::fresh("wiki_db_sweep_claims").await;
    for (key, days) in [("old-1", C + 1), ("old-2", C + 1), ("young", C - 1)] {
        sqlx::query(
            "INSERT INTO wiki_write (project_id, user_id, idem_key, rpc, response, created_at)
             VALUES ($1, $2, $3, 'CreateWikiPage', ''::bytea,
                     now() - make_interval(days => $4))",
        )
        .bind(P_A)
        .bind(U1)
        .bind(key)
        .bind(days)
        .execute(&w.pool)
        .await
        .expect("claim");
    }
    let spec = sweep::claim_spec(C as u32).expect("spec");
    let report = run_pass(&w.pool, &spec, &ClaimBatch).await;
    assert_eq!((report.outcome, report.deleted), (Outcome::Ok, 2));
    let left: Vec<String> = sqlx::query_scalar("SELECT idem_key FROM wiki_write")
        .fetch_all(&w.pool)
        .await
        .expect("left");
    assert_eq!(left, ["young"]);
}

#[tokio::test]
async fn a_tombstone_with_no_forget_marker_waits_for_its_marker() {
    let w = World::fresh("wiki_db_sweep_marker").await;
    tombstone(&w, &id(1), T + 1, 3, 2, false).await;
    let before = (row(&w, &id(1)).await, rows_of(&w, &id(1)).await);

    let report = tombstone_pass(&w, 100).await;
    assert_eq!((report.outcome, report.deleted), (Outcome::Ok, 0));
    assert_eq!((row(&w, &id(1)).await, rows_of(&w, &id(1)).await), before);

    sqlx::query("UPDATE wiki_page SET forget_enqueued_at = now() WHERE id = $1")
        .bind(id(1))
        .execute(&w.pool)
        .await
        .expect("marker");
    let report = tombstone_pass(&w, 100).await;
    assert_eq!((report.outcome, report.deleted), (Outcome::Ok, 6));
    assert_eq!(rows_of(&w, &id(1)).await, (0, 0, 0));
}

#[tokio::test]
async fn the_cap_counts_only_tombstones_the_sweep_may_erase() {
    let w = World::fresh("wiki_db_sweep_marker_cap").await;
    for n in 1..=100 {
        tombstone(&w, &id(n), T + 1, 1, 0, n > 60).await;
    }
    let report = tombstone_pass(&w, 100).await;
    assert_eq!(report.outcome, Outcome::Ok, "{report:?}");
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM wiki_page WHERE forget_enqueued_at IS NULL")
            .fetch_one(&w.pool)
            .await
            .expect("left");
    assert_eq!(
        (pages(&w).await, left),
        (60, 60),
        "exactly the 40 with a marker"
    );
}

#[tokio::test]
async fn an_erased_page_reads_as_no_row_and_its_delete_still_replays() {
    let w = World::fresh("wiki_db_sweep_erased_reads").await;
    let id = w.created(&s1(), runbook()).await;
    w.edited(&s1(), &id, 1, "c2").await;
    w.delete_with(&s1(), &id, 2, "k-erase", Vec::new())
        .await
        .expect("delete");
    age(&w, &id, T + 1).await;
    tombstone_pass(&w, 100).await;
    assert_eq!(rows_of(&w, &id).await, (0, 0, 0));

    let never = "yadgar:wiki:00000000-0000-7000-8000-00000000ffff";
    let get = (w.get(&s1(), &id).await, w.get(&s1(), never).await);
    let list = (
        w.versions(&s1(), &id, 0, "").await,
        w.versions(&s1(), never, 0, "").await,
    );
    let version = (
        w.get_version(&s1(), &id, 1).await,
        w.get_version(&s1(), never, 1).await,
    );
    for (name, erased, no_row) in [
        ("GetWikiPage", get.0.map(|_| ()), get.1.map(|_| ())),
        (
            "ListWikiPageVersions",
            list.0.map(|_| ()),
            list.1.map(|_| ()),
        ),
        (
            "GetWikiPageVersion",
            version.0.map(|_| ()),
            version.1.map(|_| ()),
        ),
    ] {
        let (erased, no_row) = (erased.expect_err(name), no_row.expect_err(name));
        assert_eq!(erased.code(), Code::NotFound, "{name}");
        assert_eq!(erased.message(), no_row.message(), "{name}");
    }

    w.delete_with(&s1(), &id, 2, "k-erase", Vec::new())
        .await
        .expect("the claim outlives the erase, so the repeat replays OK");
}

/// ADR-1619: "No separate module reaches into another module's tables." The
/// sweep builds no gRPC client, and the crate is linked at the pinned tag.
#[test]
fn the_sweep_links_yadgar_sweep_at_its_tag_and_builds_no_grpc_client() {
    let root = env!("CARGO_MANIFEST_DIR");
    let lock = std::fs::read_to_string(format!("{root}/Cargo.lock")).expect("lock");
    let entry = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"yadgar-sweep\""))
        .expect("yadgar-sweep is in the lock file");
    assert!(
        entry.contains("source = \"git+https://github.com/yadgarhq/sweep.git?tag=v0.1.11#"),
        "{entry}"
    );
    let manifest = std::fs::read_to_string(format!("{root}/Cargo.toml")).expect("manifest");
    assert!(manifest.contains("sweep.git\", tag = \"v0.1.11\""));

    let source = std::fs::read_to_string(format!("{root}/src/sweep.rs")).expect("sweep.rs");
    let code: String = source
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for needle in ["tonic", "Channel", "Endpoint", "Client", "dial", "connect("] {
        assert!(!code.contains(needle), "src/sweep.rs names {needle:?}");
    }
}
