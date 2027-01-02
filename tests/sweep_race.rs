//! W11: "Given two `wiki-db` replicas sweeping one database at once, then
//! every expired tombstone is erased exactly once, neither replica logs an
//! error, and the sum of the two replicas' tombstone counters equals the number
//! erased."
//!
//! The counter is the crate's `yadgar_wiki_db_tombstones_deleted_total`
//! (background plan, "Cross-plan effects", wiki: W11's metric "becomes the
//! crate's"). Its unit is the sweep's unit, a row: page rows, version rows and
//! chunk rows. Its own binary, because the recorder is process-global.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};

use metrics::{SharedString, Unit};
use metrics_util::debugging::{DebugValue, DebuggingRecorder};
use metrics_util::{CompositeKey, MetricKind};
use sqlx::postgres::PgConnectOptions;
use sqlx::ConnectOptions;
use support::wiki::{P_A, U1};
use support::World;
use tokio::sync::Barrier;
use yadgar_sweep::pg::run_pass;
use yadgar_sweep::Outcome;
use yadgar_wiki_db::sweep::{self, TombstoneBatch};

type Rows = Vec<(CompositeKey, Option<Unit>, Option<SharedString>, DebugValue)>;

fn counter(rows: &Rows, name: &str) -> u64 {
    rows.iter()
        .filter(|(key, _, _, _)| key.kind() == MetricKind::Counter && key.key().name() == name)
        .map(|(_, _, _, v)| match v {
            DebugValue::Counter(n) => *n,
            _ => 0,
        })
        .sum()
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// A second replica's pool onto the same database, as another pod's would be.
async fn replica_pool(db: &str) -> sqlx::PgPool {
    let options: PgConnectOptions = format!("{}/{db}", support::base_dsn())
        .parse::<PgConnectOptions>()
        .expect("dsn")
        .disable_statement_logging();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .expect("pool")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_replicas_erase_each_tombstone_once_and_log_no_error() {
    let log = Captured::default();
    tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::TRACE)
        .try_init()
        .expect("one subscriber in this binary");
    let recorder = DebuggingRecorder::new();
    let snap = recorder.snapshotter();
    recorder
        .install()
        .expect("the only recorder in this binary");

    let db = "wiki_db_sweep_race";
    let world = World::fresh(db).await;
    let a = replica_pool(db).await;
    let b = replica_pool(db).await;
    let spec = sweep::tombstone_spec(30).expect("spec");

    for round in 0..4 {
        // 600 tombstones, each with two version rows and one chunk row: 2,400
        // rows, so each replica runs several full batches.
        sqlx::query(
            "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility,
                                    created_by, updated_by, created_at, updated_at, deleted_at,
                                    title, content, content_bytes, forget_enqueued_at)
             SELECT 'yadgar:wiki:r' || $1::text || '-' || g, 2, $2, $3, 1, $3, $3, now(),
                    now(), now() - interval '31 days', 't', 'c', 1, now()
             FROM generate_series(1, 600) g",
        )
        .bind(round)
        .bind(P_A)
        .bind(U1)
        .execute(&world.pool)
        .await
        .expect("tombstones");
        sqlx::query(
            "INSERT INTO wiki_page_version (page_id, version, name, title, content,
                                            content_bytes, category, tags, links, updated_by,
                                            created_at)
             SELECT p.id, v, '', 't', 'c', 1, '', '[]', '[]', p.owner_user_id, now()
             FROM wiki_page p CROSS JOIN generate_series(1, 2) v",
        )
        .execute(&world.pool)
        .await
        .expect("versions");
        sqlx::query(
            "INSERT INTO wiki_page_chunk (page_id, version, ordinal, heading_level,
                                          heading_path, anchor, text, text_sha256, search_text)
             SELECT id, 2, 0, 0, '[]', '', 'x', sha256('x'::bytea), 'x' FROM wiki_page",
        )
        .execute(&world.pool)
        .await
        .expect("chunks");
        let _ = snap.snapshot();

        let barrier = Arc::new(Barrier::new(2));
        let mut tasks = Vec::new();
        for pool in [a.clone(), b.clone()] {
            let (spec, barrier) = (spec.clone(), barrier.clone());
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                run_pass(&pool, &spec, &TombstoneBatch::new(10_000)).await
            }));
        }
        let mut erased = 0;
        for task in tasks {
            let report = task.await.expect("pass task");
            assert_eq!(report.outcome, Outcome::Ok, "round {round}: {report:?}");
            erased += report.deleted;
        }
        assert_eq!(erased, 2400, "round {round}: each row erased once");
        let rows = snap.snapshot().into_vec();
        assert_eq!(
            counter(&rows, "yadgar_wiki_db_tombstones_deleted_total"),
            2400,
            "round {round}: the two replicas' counters sum to the rows erased"
        );
        let left: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM wiki_page), (SELECT count(*) FROM wiki_page_version),
                    (SELECT count(*) FROM wiki_page_chunk)",
        )
        .fetch_one(&world.pool)
        .await
        .expect("count");
        assert_eq!(left, (0, 0, 0), "round {round}");
    }

    let text = String::from_utf8(log.0.lock().expect("log").clone()).expect("utf8");
    for line in text.lines() {
        assert!(
            !line.contains(" WARN ") && !line.contains(" ERROR "),
            "a replica logged: {line}"
        );
    }
}
