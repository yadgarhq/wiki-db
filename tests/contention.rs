//! ADR-1616 on `UpdateWikiPage` and `DeleteWikiPage`, with ADR-1638's
//! PostgreSQL codes, against REAL engine errors. A BEFORE UPDATE trigger on
//! `wiki_page` raises 40P01 or 55P03 on chosen attempts, counted by a sequence
//! (a sequence survives the rollback, so it counts attempts). The error is the
//! engine's own, so `yadgar_store::sqlstate::classify` sees a real
//! `PgDatabaseError`.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_store::sqlstate::DEADLOCK_RETRIES;

/// The test hook: every UPDATE of `wiki_page` raises `sqlstate` for its first
/// `times` attempts, then succeeds.
async fn raise_on_update(world: &World, sqlstate: &str, times: i64) {
    let sql = format!(
        "CREATE SEQUENCE attempts;
         CREATE FUNCTION boom() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF nextval('attempts') <= {times} THEN
             RAISE EXCEPTION 'injected' USING ERRCODE = '{sqlstate}';
           END IF;
           RETURN NEW;
         END $$;
         CREATE TRIGGER boom BEFORE UPDATE ON wiki_page
           FOR EACH ROW EXECUTE FUNCTION boom();"
    );
    // AUDIT: both arguments are literals in this file.
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&world.pool)
        .await
        .expect("trigger");
}

async fn attempts(world: &World) -> i64 {
    sqlx::query_scalar("SELECT last_value FROM attempts")
        .fetch_one(&world.pool)
        .await
        .expect("attempts")
}

async fn claims(world: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM wiki_write")
        .fetch_one(&world.pool)
        .await
        .expect("claims")
}

#[tokio::test]
async fn an_update_that_deadlocks_three_times_succeeds_on_the_fourth_attempt() {
    let world = World::fresh("wiki_db_contention_update_retry").await;
    let id = world.created(&s1(), runbook()).await;
    raise_on_update(&world, "40P01", i64::from(DEADLOCK_RETRIES)).await;
    let key = fresh_key();
    let update = |key: String| {
        let (world, id) = (&world, id.clone());
        async move {
            world
                .update_with(Update {
                    scope: &s1(),
                    id: &id,
                    expect_version: 1,
                    page: content("c2"),
                    paths: &["content"],
                    key: &key,
                    caller: Vec::new(),
                })
                .await
        }
    };
    let first = update(key.clone())
        .await
        .expect("the fourth attempt succeeds");
    assert_eq!(attempts(&world).await, i64::from(DEADLOCK_RETRIES) + 1);
    assert_eq!(first.meta.as_ref().expect("meta").version, 2);
    assert_eq!(
        world.version_rows(&id).await.len(),
        2,
        "one version row, not four"
    );
    // The create's claim and this one: rolled-back attempts kept none.
    assert_eq!(claims(&world).await, 2);
    let again = update(key).await.expect("replay");
    assert_eq!(first, again);
}

#[tokio::test]
async fn an_update_that_deadlocks_four_times_is_unavailable() {
    let world = World::fresh("wiki_db_contention_update_spent").await;
    let id = world.created(&s1(), runbook()).await;
    raise_on_update(&world, "40P01", i64::MAX).await;
    let status = world
        .update(&s1(), &id, 1, content("c2"), &["content"])
        .await
        .expect_err("every attempt deadlocks");
    assert_eq!(status.code(), Code::Unavailable);
    assert_eq!(attempts(&world).await, i64::from(DEADLOCK_RETRIES) + 1);
    assert_eq!(world.version_rows(&id).await.len(), 1);
    assert_eq!(claims(&world).await, 1, "only the create's claim");
}

#[tokio::test]
async fn an_update_that_meets_a_lock_timeout_is_unavailable_with_no_retry() {
    let world = World::fresh("wiki_db_contention_update_55p03").await;
    let id = world.created(&s1(), runbook()).await;
    raise_on_update(&world, "55P03", 1).await;
    let status = world
        .update(&s1(), &id, 1, content("c2"), &["content"])
        .await
        .expect_err("the lock times out");
    assert_eq!(status.code(), Code::Unavailable);
    assert_eq!(attempts(&world).await, 1, "no retry");
    assert_eq!(world.stored_state(&id).await, (1, false));
}

#[tokio::test]
async fn a_delete_retries_a_deadlock_and_answers_a_lock_timeout_at_once() {
    let world = World::fresh("wiki_db_contention_delete").await;
    let id = world.created(&s1(), runbook()).await;
    raise_on_update(&world, "40P01", i64::from(DEADLOCK_RETRIES)).await;
    world
        .delete(&s1(), &id, 1)
        .await
        .expect("the fourth attempt");
    assert_eq!(attempts(&world).await, i64::from(DEADLOCK_RETRIES) + 1);
    assert_eq!(world.stored_state(&id).await, (1, true));

    let world = World::fresh("wiki_db_contention_delete_55p03").await;
    let id = world.created(&s1(), runbook()).await;
    raise_on_update(&world, "55P03", 1).await;
    let status = world.delete(&s1(), &id, 1).await.expect_err("lock timeout");
    assert_eq!(status.code(), Code::Unavailable);
    assert_eq!(attempts(&world).await, 1, "no retry");
}
