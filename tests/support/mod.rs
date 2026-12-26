//! The shared fixture: the engine the suite runs against, and the harness that
//! runs the real binary.
//!
//! **THE SKELETON KEEPS ONLY THE HARNESS.** yadgarhq/task-db's copy of this file
//! also holds `World`, a service and its pool per test, with seeded users and
//! projects. Copy that half when the module's first RPC lands.

#![allow(dead_code)]

use sqlx::Connection;

pub fn dsn() -> String {
    std::env::var("YADGAR_TEST_DSN")
        .expect("YADGAR_TEST_DSN is unset; these tests assert what a real MariaDB does")
}

// ══════════════════════════════════════════════════════════════════════════
// RUNNING THE REAL BINARY (ledger 748, `tests/exit_chain.rs`). Shaped to match
// `yadgarhq/project-db#54`'s own copy of this harness rather than
// `yadgarhq/skeleton`'s — project-db is the sibling `-db` twin whose
// `rotate::watch_set` is the SAME shape this repository's is (listener TLS,
// the database credential, `database.sslCaSecret`'s authority, and the
// mounted schedule document), and its harness is the one already measured
// green against both exit_chain cases in CI. `skeleton` dials no engine before it
// listens, which is NOT true here — see `BOOT_DEADLINE`.
//
// THE MOUNT NAMESPACE IS STILL NEEDED: this binary's own `rotate::
// Configuration::mounted()` is `yadgar_lifecycle::rotate::Configuration::
// mounted`, the same function `skeleton` and `project-db` both call, and it reads
// `/etc/yadgar/config/shared/shared.yaml` unconditionally with no environment
// override. A test cannot write under the host's `/etc`, so every run goes
// through `unshare -rm`, which gives the binary a private mount table in
// which `/etc` is an overlay over the real one, with the document's
// directory bind-mounted into it — the same shape kubelet gives a ConfigMap
// volume, and the only one that lets a test rewrite the file from OUTSIDE the
// namespace afterwards.
//
// NO PROBE, NO SKIP. If the runner forbids unprivileged user namespaces,
// `mount` fails, the script exits non-zero before the binary starts, and
// every wait below reports that with the captured stderr.
// ══════════════════════════════════════════════════════════════════════════

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// The binary under test.
pub const BIN: &str = env!("CARGO_BIN_EXE_yadgar-skeleton-db");

/// The rotation schedule every run is given: poll each second, no splay. A
/// rewrite is therefore noticed within one second and acted on at once.
pub const FIXTURE: &str = "tlsRotation:\n  pollSeconds: 1\n  splayMaxSeconds: 0\n";

/// The poll and splay in [`FIXTURE`], for deadlines derived from them.
pub const POLL: Duration = Duration::from_secs(1);
pub const SPLAY_MAX: Duration = Duration::from_secs(0);

/// What every deadline adds on top of the time the binary is allowed.
/// Generous, because a shared CI runner is slow, a probe and a migration are
/// both real round trips to the engine, and the waits it bounds are seconds
/// long regardless.
pub const MARGIN: Duration = Duration::from_secs(10);

/// How long a boot may take to reach its "listening" line. Longer than
/// `skeleton`'s own: this binary probes AND migrates a real engine before it
/// opens a socket, neither of which a passthrough service does.
pub const BOOT_DEADLINE: Duration = Duration::from_secs(30);

/// The script `unshare` runs. Paths arrive as positional arguments — `$1` the
/// per-test root, `$2` the binary — rather than interpolated into the text.
///
/// The overlay's upper and work directories live on a tmpfs mounted INSIDE the
/// namespace, over `$1/upper`. On disk, tearing the namespace down unmounts
/// the overlay and syncs its upper filesystem, and the process cannot be
/// reaped until that finishes: 1 s to 15 s under dirty-page load, against
/// milliseconds on tmpfs (yaadgar 1162). `-o volatile` is not needed: a tmpfs
/// can be mounted in a user namespace, and it has nothing to sync.
const SCRIPT: &str = r#"set -e
mount -t tmpfs tmpfs "$1/upper"
mkdir "$1/upper/u" "$1/upper/w"
mount -t overlay overlay -o "lowerdir=/etc,upperdir=$1/upper/u,workdir=$1/upper/w" /etc
mkdir -p /etc/yadgar/config/shared
mount --bind "$1/shared" /etc/yadgar/config/shared
exec "$2""#;

/// `user, password, host, port` out of `mysql://user:password@host:port[/db]`
/// — [`dsn`]'s own format, stated here rather than imported because nothing
/// in this crate parses a DSN. PURE.
///
/// NEVER `{dsn}` IN A PANIC MESSAGE: it carries the credential
/// `YADGAR_TEST_DSN` names, and a panic message is exactly the kind of text
/// that ends up in a captured test log. Every message below names the SHAPE
/// that is missing and never the value that failed to produce it.
fn parse_dsn(dsn: &str) -> (String, String, String, u16) {
    let rest = dsn
        .strip_prefix("mysql://")
        .expect("YADGAR_TEST_DSN must start with mysql://");
    let (creds, host_port) = rest
        .split_once('@')
        .expect("YADGAR_TEST_DSN must carry user:password@host:port");
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let host_port = host_port.split('/').next().unwrap_or(host_port);
    let (host, port) = host_port
        .split_once(':')
        .expect("YADGAR_TEST_DSN must carry host:port");
    (
        user.to_string(),
        password.to_string(),
        host.to_string(),
        port.parse()
            .expect("YADGAR_TEST_DSN's port must be a number"),
    )
}

/// A throwaway database this process creates and the SPAWNED BINARY migrates
/// into — `World::build`'s own DDL, without opening a pool here: the binary
/// owns that pool, not this test.
pub async fn fresh_boot_database(name: &str) {
    let mut root = sqlx::MySqlConnection::connect(&dsn())
        .await
        .expect("connect to create the boot fixture's database");
    for stmt in [
        format!("DROP DATABASE IF EXISTS {name}"),
        format!("CREATE DATABASE {name}"),
    ] {
        // AUDIT: `name` is a literal at every call site in this test target.
        sqlx::raw_sql(sqlx::AssertSqlSafe(stmt))
            .execute(&mut root)
            .await
            .expect("ddl");
    }
}

/// The environment the chart's `deployment.yaml` renders for a CLEARTEXT
/// deployment against a real engine, with loopback listeners.
///
/// Port 0 on both listeners, because the cases in a target run in parallel.
/// `DB_HOST`/`DB_PORT`/`DB_USER` and the password come straight out of
/// [`YADGAR_TEST_DSN`][dsn] — the same engine every other integration test in
/// this crate already migrates against — so this harness introduces no
/// second source for "which database is real". `password_file` is written by
/// the caller and handed back here only as a path: `CredentialSource::
/// SecretFile` reads it directly and has no mount requirement of its own,
/// unlike the rotation document.
pub fn boot_cleartext_env(db_name: &str, password_file: &Path) -> Vec<(String, String)> {
    let (user, password, host, port) = parse_dsn(&dsn());
    std::fs::write(password_file, &password).expect("the boot fixture's password file");
    vec![
        ("DB_HOST".to_string(), host),
        ("DB_PORT".to_string(), port.to_string()),
        ("DB_NAME".to_string(), db_name.to_string()),
        ("DB_USER".to_string(), user),
        (
            "DB_PASSWORD_FILE".to_string(),
            password_file.display().to_string(),
        ),
        // SMALL ON PURPOSE: this harness opens one pool against one throwaway
        // database, never the sizes a chart renders for a real deployment.
        ("DB_MAX_CONNECTIONS".to_string(), "4".to_string()),
        ("REPLICAS".to_string(), "1".to_string()),
        ("DB_ENGINE_MAX_CONNECTIONS".to_string(), "200".to_string()),
        // CARD C-DB2 (ADR-0837, ADR-0849): no compiled-in default in
        // `yadgar-store` any more, so this harness has to state them like
        // every other knob here. Small and short, same reasoning as
        // `DB_MAX_CONNECTIONS` above — one pool against one throwaway
        // database, never a real deployment's sizes.
        ("DB_ENGINE_OPERATOR_RESERVE".to_string(), "5".to_string()),
        ("DB_ACQUIRE_TIMEOUT_SECONDS".to_string(), "5".to_string()),
        ("DB_IDLE_TIMEOUT_SECONDS".to_string(), "60".to_string()),
        ("DB_MAX_LIFETIME_SECONDS".to_string(), "60".to_string()),
        // The fixture engine speaks no TLS; `disabled` is `parse_ssl_mode`'s
        // own word for that, distinct from the listener's `LISTEN_TLS_ENABLED`
        // below.
        ("DB_SSL_MODE".to_string(), "disabled".to_string()),
        (
            "DB_MIGRATION_LOCK_TIMEOUT_SECONDS".to_string(),
            "60".to_string(),
        ),
        ("LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("METRICS_LISTEN".to_string(), "127.0.0.1:0".to_string()),
        ("LISTEN_TLS_ENABLED".to_string(), "0".to_string()),
        // REQUIRED BESIDE THE SWITCH since B-U5 (ADR-0854): a cleartext
        // listener still refuses to boot without a stated client-auth mode,
        // and `off` is the only mode a cleartext listener accepts.
        ("LISTEN_TLS_CLIENT_AUTH".to_string(), "off".to_string()),
        // THE FIVE LISTENER LIMITS (ADR-1006, yaadgaar #218). The library has no
        // default for any of them, so the binary refuses to boot when one is
        // absent. These are the chart's shipped defaults.
        (
            "LISTEN_MAX_CONCURRENT_STREAMS".to_string(),
            "256".to_string(),
        ),
        (
            "LISTEN_KEEPALIVE_INTERVAL_SECS".to_string(),
            "30".to_string(),
        ),
        (
            "LISTEN_KEEPALIVE_TIMEOUT_SECS".to_string(),
            "10".to_string(),
        ),
        (
            "LISTEN_MAX_HEADER_LIST_BYTES".to_string(),
            "16384".to_string(),
        ),
        (
            "LISTEN_MAX_CONNECTION_AGE_SECS".to_string(),
            "1800".to_string(),
        ),
    ]
}

/// One line the binary wrote, and which stream it came from.
enum Line {
    Out(String),
    Err(String),
}

/// The binary, running in its own mount namespace, with its output pumped.
pub struct Booted {
    child: Child,
    lines: Receiver<Line>,
    seen: Vec<String>,
    root: PathBuf,
}

impl Booted {
    /// Start the binary with exactly `vars` (and `PATH`) in its environment.
    pub fn start(vars: &[(String, String)]) -> Self {
        let root = fresh_root();
        // `unshare`, `mount` and `sh` are found on the caller's PATH; on some
        // hosts none of them is under /usr/bin. A rig with no PATH fails here
        // rather than guessing one.
        let path = std::env::var_os("PATH").expect("the test runner must have a PATH");
        let mut child = Command::new("unshare")
            .args(["-rm", "sh", "-c", SCRIPT, "sh"])
            .arg(&root)
            .arg(BIN)
            .env_clear()
            .env("PATH", path)
            .envs(vars.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("`unshare` could not be started: {e}"));

        // ONE THREAD PER STREAM, pumping for the life of the child. Reading
        // only until the "listening" line would leave the pipe to fill and
        // the binary to block on its next log line.
        let (tx, lines) = mpsc::channel();
        let out = child.stdout.take().expect("stdout was piped");
        let err = child.stderr.take().expect("stderr was piped");
        let tx_err = tx.clone();
        std::thread::spawn(move || pump(out, move |l| tx.send(Line::Out(l)).is_ok()));
        std::thread::spawn(move || pump(err, move |l| tx_err.send(Line::Err(l)).is_ok()));

        Self {
            child,
            lines,
            seen: Vec::new(),
            root,
        }
    }

    /// The binary's pid. `exec` all the way down makes it the direct child.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Wait for a line satisfying `matches`, or fail on `deadline`.
    ///
    /// A child whose output ends first — it exited, or the mount namespace was
    /// refused and it never started — fails at once with what it printed,
    /// rather than as a timeout.
    pub fn wait_for_line(
        &mut self,
        what: &str,
        deadline: Duration,
        matches: impl Fn(&str) -> bool,
    ) -> String {
        let until = Instant::now() + deadline;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(Line::Out(l) | Line::Err(l)) => {
                    self.seen.push(l.clone());
                    if matches(&l) {
                        return l;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.fail(&format!("waited {deadline:?} for {what}; it never came"))
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let status = self.reap(Duration::from_secs(5));
                    self.fail(&format!(
                        "the binary's output ended before {what} ({})",
                        describe(status)
                    ))
                }
            }
        }
    }

    /// Wait for the boot to reach the line `main` logs once the signal
    /// handlers are armed and the server is spawned.
    pub fn wait_until_listening(&mut self) {
        self.wait_for_line("the \"skeleton-db listening\" line", BOOT_DEADLINE, |l| {
            l.contains("\"skeleton-db listening\"")
        });
    }

    /// Send SIGTERM, the way kubelet ends a pod.
    pub fn terminate(&mut self) {
        let status = Command::new("kill")
            .args(["-TERM", &self.pid().to_string()])
            .status()
            .unwrap_or_else(|e| panic!("`kill` could not be started: {e}"));
        if !status.success() {
            self.fail(&format!("`kill -TERM` failed: {status}"));
        }
    }

    /// Wait for the process to exit, or fail on `deadline`.
    pub fn wait_for_exit(&mut self, what: &str, deadline: Duration) -> ExitStatus {
        match self.reap(deadline) {
            Some(status) => {
                self.drain_lines();
                status
            }
            None => self.fail(&format!(
                "waited {deadline:?} for the process to exit {what}; it was still running"
            )),
        }
    }

    /// Replace the mounted `shared.yaml` the way kubelet replaces a projected
    /// file: write a sibling, then rename it over the original.
    pub fn rewrite_shared(&self, contents: &str) {
        let dir = self.root.join("shared");
        let staged = dir.join(".shared.yaml.next");
        std::fs::write(&staged, contents).expect("the staged document must be written");
        std::fs::rename(&staged, dir.join("shared.yaml"))
            .expect("the staged document must replace the mounted one");
    }

    /// Every line the binary has written so far.
    pub fn seen(&self) -> &[String] {
        &self.seen
    }

    /// Fail the test: kill the child, then panic with everything it printed.
    pub fn fail(&mut self, why: &str) -> ! {
        // Read the child's state BEFORE the kill: a process still running at a
        // deadline is either stuck in teardown (state D) or doing real work.
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.child.id()))
            .unwrap_or_else(|e| format!("unreadable: {e}"));
        let why = format!(
            "{why}\n--- /proc/{}/stat ---\n{}",
            self.child.id(),
            stat.trim_end()
        );
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.drain_lines();
        panic!(
            "{why}\n--- everything the binary wrote ---\n{}",
            self.seen.join("\n")
        );
    }

    fn reap(&mut self, deadline: Duration) -> Option<ExitStatus> {
        let until = Instant::now() + deadline;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Some(status),
                Ok(None) if Instant::now() >= until => return None,
                Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => panic!("the child could not be waited on: {e}"),
            }
        }
    }

    fn drain_lines(&mut self) {
        // The pumps end at EOF, which follows the exit closely; a short bound
        // keeps a stray grandchild holding the pipe from hanging the test.
        while let Ok(Line::Out(l) | Line::Err(l)) =
            self.lines.recv_timeout(Duration::from_millis(500))
        {
            self.seen.push(l);
        }
    }
}

impl Drop for Booted {
    fn drop(&mut self) {
        // A panicking test must not leave a server running.
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove_root(&self.root);
    }
}

/// The exit status as a sentence that says whether a signal ended it.
pub fn describe(status: Option<ExitStatus>) -> String {
    match status {
        None => "still running".to_string(),
        Some(s) => format!("code {:?}, signal {:?}", s.code(), s.signal()),
    }
}

/// A per-test directory: the overlay's upper and work dirs, and the directory
/// bind-mounted as `/etc/yadgar/config/shared`.
fn fresh_root() -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "yadgar-skeleton-db-exit-chain-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    for dir in ["upper", "work", "shared"] {
        std::fs::create_dir_all(root.join(dir)).expect("the test root must be created");
    }
    std::fs::write(root.join("shared").join("shared.yaml"), FIXTURE)
        .expect("the fixture document must be written");
    root
}

/// Best effort. Overlayfs leaves `work/work` with mode 0, so it is opened up
/// before the tree is removed.
fn remove_root(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(
        root.join("work").join("work"),
        std::fs::Permissions::from_mode(0o700),
    );
    let _ = std::fs::remove_dir_all(root);
}

fn pump(stream: impl Read, mut send: impl FnMut(String) -> bool) {
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        if !send(line) {
            return;
        }
    }
}
