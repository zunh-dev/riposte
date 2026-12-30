//! End-to-end binary tests verifying that the compiled `riposte` binary detects non-UTC system
//! time zones via `TZ` (`jiff` `tz-system`) for displayed local times and `riposte doctor`.

use std::fs;
use std::time::Duration;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use riposte_app::program::{ProgramRunner, ProgramSpec, SystemProgramRunner};
use riposte_app::store::{RefreshMetadata, SqliteStore, StoredSnapshot};
use riposte_core::pull::{Mergeability, PrKey, PrLifecycleState, PullRequest};

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn binary_list_known_formats_merged_time_in_non_utc_tz() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let xdg_data = dir.path().join("data");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(xdg_data.join("riposte")).expect("mkdir data");

    let cfg_path = dir.path().join("config.toml");
    fs::write(
        &cfg_path,
        "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n",
    )
    .expect("write config");

    // Pick a non-UTC fixed-offset IANA zone whose local hour right now is strictly in 2..=21
    // (at least 2 hours away from BOTH 00:00 and 24:00) so `now - 5m` is guaranteed to remain on
    // today's local calendar date without any midnight race and always differs from UTC.
    let now = Timestamp::now();
    let (tz_name, selected_tz) = ["Etc/GMT-2", "Etc/GMT-6", "Etc/GMT-10", "Etc/GMT+4"]
        .into_iter()
        .find_map(|name| {
            let tz = TimeZone::get(name).ok()?;
            let hour = tz.to_datetime(now).hour();
            (2..=21).contains(&hour).then_some((name, tz))
        })
        .expect("at least one candidate non-UTC zone is always in 02:00..21:59");

    let merged_at = now
        .checked_sub(SignedDuration::from_mins(5))
        .expect("subtract 5m");
    let created_at = merged_at
        .checked_sub(SignedDuration::from_hours(1))
        .expect("subtract 1h");

    let expected_dt = selected_tz.to_datetime(merged_at);
    let utc_dt = TimeZone::UTC.to_datetime(merged_at);
    let expected_hhmm = format!("{:02}:{:02}", expected_dt.hour(), expected_dt.minute());
    let utc_hhmm = format!("{:02}:{:02}", utc_dt.hour(), utc_dt.minute());
    assert_ne!(
        expected_hhmm, utc_hhmm,
        "non-UTC test zone must differ from UTC"
    );

    let db_path = xdg_data.join("riposte/riposte.db");
    let store = SqliteStore::open(&db_path).await.expect("open store");
    store
        .save_refresh_metadata(RefreshMetadata {
            last_complete_refresh_at: Some(now),
            viewer_login: Some("mina".to_owned()),
            ..RefreshMetadata::default()
        })
        .await
        .expect("save refresh metadata");

    let pr = PullRequest {
        key: PrKey::parse("acme/web-app#95").expect("pr key"),
        title: "WEB-311 Time zone formatting".to_owned(),
        author: "mina".to_owned(),
        author_is_bot: false,
        overview_viewer_involved: false,
        detail_loaded: true,
        state: PrLifecycleState::Merged,
        created_at,
        updated_at: merged_at,
        ready_at: Some(created_at),
        merged_at: Some(merged_at),
        base_branch: "main".to_owned(),
        default_branch: "main".to_owned(),
        head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
        head_pushed_at: Some(created_at),
        checks: None,
        mergeability: Mergeability::Mergeable,
        review_decision: None,
        required_approvals: 1,
        reviews: Vec::new(),
        review_requests: Vec::new(),
        review_requests_total: None,
        review_requests_truncated: false,
        resolved_threads: 0,
        total_threads: 0,
        review_threads: Vec::new(),
        threads_truncated: false,
        reviews_truncated: false,
        repo_merge_methods: None,
        merge_queue_enabled: false,
        in_merge_queue: false,
        viewer_permission: None,
        author_association: None,
        is_cross_repository: false,
        timeline: Vec::new(),
    };
    store
        .upsert_snapshot(StoredSnapshot {
            pr,
            overview_fingerprint: "fp-tz-test".to_owned(),
            updated_at: now,
            detail_refreshed_at: Some(now),
        })
        .await
        .expect("upsert merged pr");
    drop(store);

    let runner = SystemProgramRunner;
    let spec = ProgramSpec::new(env!("CARGO_BIN_EXE_riposte"))
        .args(["--config", &cfg_path.to_string_lossy(), "list", "--known"])
        .env("TZ", tz_name)
        .env("HOME", home.to_string_lossy().into_owned())
        .env("XDG_DATA_HOME", xdg_data.to_string_lossy().into_owned())
        .env("RIPOSTE_VIEWER", "mina")
        .timeout(Some(Duration::from_secs(10)));

    let output = runner.run(&spec).await.expect("run riposte list --known");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status_code, 0,
        "riposte list --known failed (stdout: {stdout}, stderr: {stderr})"
    );
    assert!(
        stdout.contains(&format!("Merged {expected_hhmm}")),
        "expected local time `Merged {expected_hhmm}` under TZ={tz_name}, got:\n{stdout}"
    );
    assert!(
        !stdout.contains(&format!("Merged {utc_hhmm}")),
        "must not fall back to UTC time `Merged {utc_hhmm}` under TZ={tz_name}, got:\n{stdout}"
    );
}

#[tokio::test]
async fn binary_doctor_displays_detected_tz_override() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let xdg_data = dir.path().join("data");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(&xdg_data).expect("mkdir data");

    let cfg_path = dir.path().join("config.toml");
    fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write config");

    let runner = SystemProgramRunner;
    for zone in ["Europe/Helsinki", "America/New_York"] {
        let spec = ProgramSpec::new(env!("CARGO_BIN_EXE_riposte"))
            .args(["--config", &cfg_path.to_string_lossy(), "doctor"])
            .env("TZ", zone)
            .env("HOME", home.to_string_lossy().into_owned())
            .env("XDG_DATA_HOME", xdg_data.to_string_lossy().into_owned())
            .env("PATH", "")
            .timeout(Some(Duration::from_secs(10)));

        let output = runner.run(&spec).await.expect("run riposte doctor");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("Time zone") && stdout.contains(zone),
            "expected doctor to report detected time zone {zone}, got:\n{stdout}"
        );
    }
}
