//! Genuine multi-process SQLite WAL concurrency and `PRAGMA data_version` integration test.
//!
//! Spawns independent OS child processes (re-executing this test binary via the sanctioned
//! `SystemProgramRunner`) that concurrently write to the same temporary SQLite WAL database.

use std::path::PathBuf;
use std::time::Duration;

use jiff::Timestamp;
use riposte_app::program::{ProgramRunner, ProgramSpec, SystemProgramRunner};
use riposte_app::store::{LATEST_SCHEMA_VERSION, SqliteStore, StoredStoryEvent};
use riposte_core::pull::{PrEvent, PrEventKind, PrKey};

const CHILD_DB_ENV: &str = "RIPOSTE_WAL_TEST_DB";
const CHILD_WORKER_ENV: &str = "RIPOSTE_WAL_TEST_WORKER";
const CHILD_EVENTS_ENV: &str = "RIPOSTE_WAL_TEST_EVENTS";
const EVENTS_PER_PROCESS: u32 = 25;
const WORKER_PROCESSES: u32 = 4;
const COLD_START_ITERATIONS: u32 = 5;
const COLD_START_WORKERS: u32 = 6;
const COLD_START_EVENTS_PER_PROCESS: u32 = 15;

fn sha_for_worker(worker: u32) -> String {
    let hex_char = char::from_digit(worker % 16, 16).unwrap_or('a');
    std::iter::repeat_n(hex_char, 40).collect()
}

#[tokio::test]
async fn multiprocess_wal_child_worker() {
    let Ok(db_path) = std::env::var(CHILD_DB_ENV) else {
        // Only performs work when spawned as a child worker by the parent integration tests.
        return;
    };
    let worker_id: u32 = std::env::var(CHILD_WORKER_ENV)
        .expect("worker id env")
        .parse()
        .expect("numeric worker id");
    let event_count: u32 = std::env::var(CHILD_EVENTS_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(EVENTS_PER_PROCESS);

    let store = SqliteStore::open(PathBuf::from(db_path))
        .await
        .expect("child open WAL store");
    let pr_key = PrKey::parse("acme/web-app#95").expect("valid PrKey");

    for seq in 0..event_count {
        let at = Timestamp::from_second(1_766_300_000 + i64::from(worker_id * 1_000 + seq))
            .expect("valid timestamp");
        store
            .insert_story_event(StoredStoryEvent {
                pr_key: pr_key.clone(),
                event: PrEvent {
                    id: format!("proc-{worker_id}-ev-{seq}"),
                    at,
                    kind: PrEventKind::CommitPushed {
                        sha: sha_for_worker(worker_id),
                        author: "jonas".to_owned(),
                    },
                },
            })
            .await
            .expect("child WAL write must succeed without SQLITE_BUSY");
    }
}

#[tokio::test]
async fn multiprocess_wal_writes_and_data_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("riposte").join("riposte.db");

    let observer = SqliteStore::open(&db_path).await.expect("open observer");
    let version_before = observer.data_version().await.expect("initial data_version");

    let exe = std::env::current_exe().expect("current test binary path");
    let exe_str = exe.to_str().expect("utf8 binary path").to_owned();
    let db_str = db_path.to_str().expect("utf8 db path").to_owned();

    let mut tasks = Vec::new();
    for worker_id in 0..WORKER_PROCESSES {
        let exe_clone = exe_str.clone();
        let db_clone = db_str.clone();
        tasks.push(tokio::spawn(async move {
            let runner = SystemProgramRunner;
            let spec = ProgramSpec::new(exe_clone)
                .args(["--exact", "multiprocess_wal_child_worker", "--nocapture"])
                .env(CHILD_DB_ENV, db_clone)
                .env(CHILD_WORKER_ENV, worker_id.to_string())
                .timeout(Some(Duration::from_secs(30)));
            runner.run(&spec).await
        }));
    }

    for task in tasks {
        let output = task
            .await
            .expect("join child task")
            .expect("spawn child process");
        assert!(
            output.success(),
            "child process failed (code {}): stdout={} stderr={}",
            output.status_code,
            output.stdout_lossy(),
            output.stderr_lossy()
        );
    }

    let version_after = observer
        .data_version()
        .await
        .expect("post-child data_version");
    assert!(
        version_after > version_before,
        "PRAGMA data_version must increment across OS processes ({version_before} -> {version_after})"
    );

    let events = observer
        .load_story_events(PrKey::parse("acme/web-app#95").expect("valid key"))
        .await
        .expect("load all events");
    assert_eq!(
        events.len(),
        usize::try_from(WORKER_PROCESSES * EVENTS_PER_PROCESS).expect("fits usize"),
        "all multi-process WAL writes must persist with zero losses"
    );
}

#[tokio::test]
async fn multiprocess_cold_start_initializes_brand_new_wal_without_busy_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let exe = std::env::current_exe().expect("current test binary path");
    let exe_str = exe.to_str().expect("utf8 binary path").to_owned();

    for iter in 0..COLD_START_ITERATIONS {
        // Brand-new, non-existent DB directory and file with NO parent pre-initialization.
        let db_path = dir
            .path()
            .join(format!("cold-iter-{iter}"))
            .join("riposte.db");
        assert!(!db_path.exists());
        let db_str = db_path.to_str().expect("utf8 db path").to_owned();

        let mut tasks = Vec::new();
        for worker_id in 0..COLD_START_WORKERS {
            let exe_clone = exe_str.clone();
            let db_clone = db_str.clone();
            tasks.push(tokio::spawn(async move {
                let runner = SystemProgramRunner;
                let spec = ProgramSpec::new(exe_clone)
                    .args(["--exact", "multiprocess_wal_child_worker", "--nocapture"])
                    .env(CHILD_DB_ENV, db_clone)
                    .env(CHILD_WORKER_ENV, worker_id.to_string())
                    .env(CHILD_EVENTS_ENV, COLD_START_EVENTS_PER_PROCESS.to_string())
                    .timeout(Some(Duration::from_secs(30)));
                runner.run(&spec).await
            }));
        }

        for task in tasks {
            let output = task
                .await
                .expect("join cold-start child task")
                .expect("spawn cold-start child process");
            assert!(
                output.success(),
                "cold-start iter {iter} child failed (code {}): stdout={} stderr={}",
                output.status_code,
                output.stdout_lossy(),
                output.stderr_lossy()
            );
        }

        let verifier = SqliteStore::open(&db_path)
            .await
            .expect("parent open after cold-start");
        assert_eq!(
            verifier.schema_version().await.expect("schema version"),
            LATEST_SCHEMA_VERSION
        );
        let events = verifier
            .load_story_events(PrKey::parse("acme/web-app#95").expect("valid key"))
            .await
            .expect("load cold-start events");
        assert_eq!(
            events.len(),
            usize::try_from(COLD_START_WORKERS * COLD_START_EVENTS_PER_PROCESS)
                .expect("fits usize"),
            "cold-start iter {iter}: every concurrent write must persist with zero losses"
        );
    }
}
