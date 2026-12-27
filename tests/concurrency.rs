//! The compare-and-set under contention (plan, "Transactions and lock order").
//!
//! At READ COMMITTED, a conditional `UPDATE ... WHERE version = $n` waits for
//! the row lock, then re-checks its `WHERE` against the committed row, so
//! exactly one of N racers at one version matches and the rest match zero
//! rows: `FAILED_PRECONDITION`, never a serialisation failure.
//!
//! The FORCED INTERLEAVINGS pin the lock order. A second session holds the
//! page row inside an open transaction; the service's write is started and
//! seen waiting on that lock in `pg_stat_activity`; then the holder commits.
//! A write that read the page BEFORE it took the row lock (a plain read
//! first) acts on a row that no longer exists by the time it writes, and these
//! tests see it.

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use sqlx::{Connection, PgConnection};
use support::wiki::*;
use support::World;
use tonic::Code;

/// More than one connection, so the updates race at the engine, and fewer
/// than 50, so the pool queue is exercised too.
const POOL: u32 = 8;

#[tokio::test]
async fn fifty_concurrent_updates_at_version_1_one_wins() {
    let world = Arc::new(World::with_pool_size("wiki_db_concurrency_cas", POOL).await);
    let id = world.created(&s1(), runbook()).await;
    let mut handles = Vec::new();
    for i in 0..50 {
        let world = world.clone();
        let id = id.clone();
        handles.push(tokio::spawn(async move {
            world
                .update(&s1(), &id, 1, content(&format!("c{i}")), &["content"])
                .await
        }));
    }
    let (mut ok, mut refused, mut other) = (0, 0, Vec::new());
    for h in handles {
        match h.await.expect("join") {
            Ok(_) => ok += 1,
            Err(s) if s.code() == Code::FailedPrecondition => refused += 1,
            Err(s) => other.push(s),
        }
    }
    assert!(
        other.is_empty(),
        "no ABORTED, UNAVAILABLE or INTERNAL: {other:?}"
    );
    assert_eq!((ok, refused), (1, 49));
    assert_eq!(
        world.version_rows(&id).await.len(),
        2,
        "exactly two version rows"
    );
    world.assert_head_row_equals_page(&id).await;
}

#[tokio::test]
async fn concurrent_deletes_at_version_1_one_wins() {
    let world = Arc::new(World::with_pool_size("wiki_db_concurrency_delete", POOL).await);
    let id = world.created(&s1(), runbook()).await;
    let mut handles = Vec::new();
    for _ in 0..20 {
        let world = world.clone();
        let id = id.clone();
        handles.push(tokio::spawn(
            async move { world.delete(&s1(), &id, 1).await },
        ));
    }
    let mut codes = Vec::new();
    for h in handles {
        codes.push(h.await.expect("join").err().map(|s| s.code()));
    }
    assert_eq!(codes.iter().filter(|c| c.is_none()).count(), 1);
    assert_eq!(
        codes
            .iter()
            .filter(|c| **c == Some(Code::FailedPrecondition))
            .count(),
        19
    );
}

/// A second session, inside an open transaction, that has run `statements`
/// against the page `id` and so holds its row lock until it commits.
async fn holder(name: &str, id: &str, statements: &[&str]) -> PgConnection {
    let dsn = format!("{}/{name}", support::base_dsn());
    let mut conn = PgConnection::connect(&dsn).await.expect("connect");
    sqlx::raw_sql("BEGIN")
        .execute(&mut conn)
        .await
        .expect("begin");
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(*sql))
            .bind(id)
            .execute(&mut conn)
            .await
            .expect("holder statement");
    }
    conn
}

/// Wait, bounded, until a backend in database `name` other than the holder
/// waits on a lock: the service's write has reached the held row.
async fn until_a_write_waits(world: &World, name: &str) {
    let start = Instant::now();
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
              WHERE datname = $1 AND wait_event_type = 'Lock'",
        )
        .bind(name)
        .fetch_one(&world.pool)
        .await
        .expect("pg_stat_activity");
        if waiting > 0 {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the service's write never waited on the held row"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn an_update_that_waited_on_the_row_writes_the_committed_row_into_its_version() {
    const NAME: &str = "wiki_db_interleave_title";
    let world = Arc::new(World::fresh(NAME).await);
    let id = world.created(&s1(), runbook()).await;
    // The holder changes the title WITHOUT moving the version, so the
    // service's CAS at version 1 still matches once the lock is granted.
    let mut held = holder(
        NAME,
        &id,
        &["UPDATE wiki_page SET title = 'T2' WHERE id = $1"],
    )
    .await;
    let write = {
        let world = world.clone();
        let id = id.clone();
        tokio::spawn(async move {
            world
                .update(&s1(), &id, 1, content("c2"), &["content"])
                .await
        })
    };
    until_a_write_waits(&world, NAME).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut held)
        .await
        .expect("commit");

    write
        .await
        .expect("join")
        .expect("the update matches after the wait");
    let title: String = sqlx::query_scalar(
        "SELECT title FROM wiki_page_version WHERE page_id = $1 AND version = 2",
    )
    .bind(&id)
    .fetch_one(&world.pool)
    .await
    .expect("version 2");
    assert_eq!(
        title, "T2",
        "version row 2 is copied from the row as locked"
    );
    world.assert_head_row_equals_page(&id).await;
}

#[tokio::test]
async fn an_update_that_waited_behind_a_committed_edit_is_refused() {
    const NAME: &str = "wiki_db_interleave_version";
    let world = Arc::new(World::fresh(NAME).await);
    let id = world.created(&s1(), runbook()).await;
    // The holder IS a competing edit: version 2 and its version row.
    let mut held = holder(
        NAME,
        &id,
        &[
            "UPDATE wiki_page SET version = 2, content = 'other', updated_at = now() WHERE id = $1",
            "INSERT INTO wiki_page_version (page_id, version, name, title, content,
                 content_bytes, category, tags, links, updated_by, created_at)
             SELECT id, version, name, title, content, content_bytes, category, tags, links,
                 updated_by, updated_at FROM wiki_page WHERE id = $1",
        ],
    )
    .await;
    let write = {
        let world = world.clone();
        let id = id.clone();
        tokio::spawn(async move {
            world
                .update(&s1(), &id, 1, content("c2"), &["content"])
                .await
        })
    };
    until_a_write_waits(&world, NAME).await;
    sqlx::raw_sql("COMMIT")
        .execute(&mut held)
        .await
        .expect("commit");

    let status = write
        .await
        .expect("join")
        .expect_err("version 1 is gone once the lock is granted");
    assert_eq!(status.code(), Code::FailedPrecondition);
    assert_eq!(world.get(&s1(), &id).await.expect("get").content, "other");
    assert_eq!(world.version_rows(&id).await.len(), 2);
}
