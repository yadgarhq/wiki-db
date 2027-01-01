//! ADR-1919 (3), yaadgaar #1501: the caller's deadline bounds the WHOLE write
//! transaction, not each lock wait on its own.
//!
//! PostgreSQL applies `lock_timeout` to each lock wait separately. Update and
//! Delete wait twice: on the claim row (the idempotency key), then on the page
//! row. Here two other sessions hold those two rows, each
//! for less than the caller's deadline but together for longer. The write must
//! still answer by the caller's deadline: `Held::relock` re-arms
//! `lock_timeout` from what is left before the second wait, so the second wait
//! ends in a `55P03` (`UNAVAILABLE`, ADR-1616) just inside the deadline. With
//! the timeout armed once, the second wait runs on the FIRST wait's budget and
//! the write answers after the caller has gone.
//!
//! The service is called directly, so tonic's own deadline enforcement is not
//! in play: the outer `tokio::time::timeout` stands in for it.

mod support;

use std::time::{Duration, Instant};

use sqlx::{Connection, PgConnection};
use support::wiki::*;
use support::World;
use tonic::{Code, Request, Status};
use yadgar_wiki_db::pb::yadgar::common::v1::Idempotency;
use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService as _;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;

/// The caller's whole budget.
const CALLER: Duration = Duration::from_secs(3);
/// When the claim-row holder lets go: after it, the write has 1 s left.
const CLAIM_RELEASED: Duration = Duration::from_secs(2);
/// When the page-row holder takes the row: before the write reaches it.
const ROW_TAKEN: Duration = Duration::from_millis(1500);
/// When the page-row holder lets go: 1 s past the caller's deadline. Each
/// holder holds for less than [`CALLER`] (2 s and 2.5 s); together, 4 s.
const ROW_RELEASED: Duration = Duration::from_secs(4);
/// What the outer timer allows: the stand-in for tonic dropping the handler.
const DROPPED_AT: Duration = Duration::from_secs(8);

fn timed<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request.set_timeout(CALLER);
    request
}

async fn session(name: &str) -> PgConnection {
    let dsn = format!("{}/{name}", support::base_dsn());
    let mut conn = PgConnection::connect(&dsn).await.expect("connect");
    sqlx::raw_sql("BEGIN")
        .execute(&mut conn)
        .await
        .expect("begin");
    conn
}

/// Another session holding S1's claim row for `key` (an uncommitted insert of
/// the same primary key) until `CLAIM_RELEASED` after `start`, then rolling
/// back, so the write's claim is FRESH and goes on to its second lock.
async fn hold_claim(
    name: &'static str,
    key: &'static str,
    start: Instant,
) -> tokio::task::JoinHandle<()> {
    let (ready_tx, ready) = tokio::sync::oneshot::channel();
    let handle = tokio::spawn(async move {
        let mut holder = session(name).await;
        sqlx::query(
            "INSERT INTO wiki_write (project_id, user_id, idem_key, rpc, response) \
             VALUES ($1, $2, $3, 'held', ''::bytea)",
        )
        .bind(P_A)
        .bind(U1)
        .bind(key)
        .execute(&mut holder)
        .await
        .expect("hold the claim row");
        ready_tx.send(()).expect("ready");
        tokio::time::sleep_until((start + CLAIM_RELEASED).into()).await;
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("release the claim row");
    });
    ready.await.expect("claim held");
    handle
}

/// Another session taking `id`'s page row at `ROW_TAKEN` after `start` and
/// holding it until `ROW_RELEASED`.
fn hold_row(name: &'static str, id: String, start: Instant) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut holder = session(name).await;
        tokio::time::sleep_until((start + ROW_TAKEN).into()).await;
        sqlx::query("SELECT 1 FROM wiki_page WHERE id = $1 FOR UPDATE")
            .bind(&id)
            .execute(&mut holder)
            .await
            .expect("lock the row");
        tokio::time::sleep_until((start + ROW_RELEASED).into()).await;
        sqlx::raw_sql("ROLLBACK")
            .execute(&mut holder)
            .await
            .expect("release the row");
    })
}

/// Run `call` against the two holders and assert it answered by the caller's
/// deadline, after the first holder let go, with the engine's lock timeout.
async fn answers_by_the_deadline<T: std::fmt::Debug>(
    rpc: &str,
    start: Instant,
    call: impl std::future::Future<Output = Result<T, Status>>,
) {
    // The caller's deadline starts when the handler first runs: here.
    let called = Instant::now();
    let answered = tokio::time::timeout(DROPPED_AT, call)
        .await
        .unwrap_or_else(|_| panic!("{rpc}: waited on the locks until it was dropped"));
    let took = called.elapsed();
    assert!(
        took < CALLER,
        "{rpc} answered {took:?} after the call, past the caller's {CALLER:?} deadline: {answered:?}"
    );
    let since_start = start.elapsed();
    assert!(
        since_start > CLAIM_RELEASED,
        "{rpc} answered before the claim holder let go, so it never waited twice: {since_start:?}"
    );
    let status = answered.expect_err("a write past a held row");
    assert_eq!(status.code(), Code::Unavailable, "{rpc}: {status:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_wiki_page_waiting_on_two_locks_answers_by_the_deadline() {
    const NAME: &str = "wiki_db_relock_update";
    let world = World::fresh(NAME).await;
    let id = world.created(&s1(), runbook()).await;
    let start = Instant::now();
    let claim = hold_claim(NAME, "u-relock", start).await;
    let row = hold_row(NAME, id.clone(), start);
    answers_by_the_deadline(
        "UpdateWikiPage",
        start,
        world.db.update_wiki_page(timed(UpdateWikiPageRequest {
            idempotency: Some(Idempotency {
                key: "u-relock".into(),
            }),
            scope: Some(s1()),
            id,
            expect_version: 1,
            page: Some(WikiPage {
                content: "changed".into(),
                ..Default::default()
            }),
            update_mask: Some(prost_types::FieldMask {
                paths: vec!["content".into()],
            }),
            ..Default::default()
        })),
    )
    .await;
    claim.await.expect("claim holder");
    row.await.expect("row holder");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_wiki_page_waiting_on_two_locks_answers_by_the_deadline() {
    const NAME: &str = "wiki_db_relock_delete";
    let world = World::fresh(NAME).await;
    let id = world.created(&s1(), runbook()).await;
    let start = Instant::now();
    let claim = hold_claim(NAME, "d-relock", start).await;
    let row = hold_row(NAME, id.clone(), start);
    answers_by_the_deadline(
        "DeleteWikiPage",
        start,
        world.db.delete_wiki_page(timed(DeleteWikiPageRequest {
            idempotency: Some(Idempotency {
                key: "d-relock".into(),
            }),
            scope: Some(s1()),
            id,
            expect_version: 1,
            ..Default::default()
        })),
    )
    .await;
    claim.await.expect("claim holder");
    row.await.expect("row holder");
}
