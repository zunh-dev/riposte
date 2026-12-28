//! Read-only desktop release update checker with 24-hour local caching.
//!
//! Queries GitHub's public `releases/latest` endpoint exclusively through
//! [`crate::program::ProgramRunner`] (`gh api`), validates the returned tag through
//! [`ReleaseVersion::parse`], ignores untrusted URL fields, and persists the last check timestamp
//! atomically (`0600`) so automatic checks run at most once every 24 hours.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use riposte_core::clean::clean_single_line;
use riposte_core::version::{RELEASE_REPO, ReleaseNotes, ReleaseVersion};
use serde::{Deserialize, Serialize};

use crate::program::{Clock, ProgramRunner, ProgramSpec};
use crate::store::resolve_db_path;

/// Minimum interval between automatic background update checks (`24 hours`).
pub const UPDATE_CHECK_INTERVAL: Duration = Duration::from_hours(24);

const UPDATE_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const UPDATE_CACHE_FILENAME: &str = "update-check.json";
static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Cached result of the most recent successful release check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCache {
    /// Unix epoch seconds when the release endpoint was last successfully queried.
    pub checked_at_epoch_secs: i64,
    /// Validated latest release tag observed during that check, if any.
    pub latest_version: Option<ReleaseVersion>,
    /// Sanitized release highlights extracted from the latest release body, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_notes: Option<ReleaseNotes>,
    /// `true` once `latest_notes` was evaluated from a release payload so legacy cache entries
    /// written before release-notes support trigger one refresh when an update is available.
    #[serde(default)]
    pub notes_loaded: bool,
}

/// Result of running a passive or manual desktop update check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// A newer validated release is available.
    UpdateAvailable {
        /// Running desktop version.
        current: ReleaseVersion,
        /// Latest validated release version.
        latest: ReleaseVersion,
        /// Sanitized summary and highlights from the latest release, when available.
        notes: Option<ReleaseNotes>,
        /// `true` when served from the 24-hour cache without hitting the network.
        cached: bool,
    },
    /// Running version is current (or ahead of the latest published release).
    UpToDate {
        /// Running desktop version.
        current: ReleaseVersion,
        /// Latest validated release version.
        latest: ReleaseVersion,
        /// `true` when served from the 24-hour cache without hitting the network.
        cached: bool,
    },
    /// Automatic check skipped because `[updates].check = false`.
    Disabled,
    /// Release check could not complete (offline, missing `gh`, or malformed tag).
    Unavailable {
        /// Sanitized plain-English explanation.
        reason: String,
    },
}

/// Resolves the default `update-check.json` path inside Riposte's local data directory.
pub fn resolve_update_cache_path() -> Option<PathBuf> {
    let db_path = resolve_db_path(None).ok()?;
    Some(db_path.parent()?.join(UPDATE_CACHE_FILENAME))
}

fn load_cache(path: &Path) -> Option<UpdateCache> {
    let raw = fs::read_to_string(path).ok()?;
    let mut cache: UpdateCache = serde_json::from_str(&raw).ok()?;
    cache.latest_notes = cache.latest_notes.and_then(ReleaseNotes::sanitize);
    Some(cache)
}

fn save_cache(path: &Path, cache: &UpdateCache) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let Ok(bytes) = serde_json::to_vec(cache) else {
        return;
    };
    let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(
        ".{UPDATE_CACHE_FILENAME}.{}.{seq}.tmp",
        std::process::id()
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
}

fn parse_release_payload(
    stdout: &[u8],
    current: ReleaseVersion,
) -> Result<Option<(ReleaseVersion, Option<ReleaseNotes>)>, String> {
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(stdout) else {
        return Err("Release metadata response was not valid JSON.".to_owned());
    };
    if payload.get("draft").and_then(serde_json::Value::as_bool) == Some(true) {
        return Ok(None);
    }
    if payload
        .get("prerelease")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
        && !current.is_prerelease()
    {
        return Ok(None);
    }
    let Some(tag_raw) = payload.get("tag_name").and_then(serde_json::Value::as_str) else {
        return Err("Latest release response did not include a tag name.".to_owned());
    };
    let Some(latest) = ReleaseVersion::parse(tag_raw) else {
        return Err("Latest release tag did not match Riposte's version format.".to_owned());
    };
    let notes = payload
        .get("body")
        .and_then(serde_json::Value::as_str)
        .and_then(ReleaseNotes::parse);
    Ok(Some((latest, notes)))
}

/// Checks whether a newer Riposte release is available.
///
/// When `force` is `false`, skips network access if `[updates].check` is disabled or if a
/// successful check occurred fewer than 24 hours ago.
pub async fn check_for_updates(
    current: ReleaseVersion,
    enabled: bool,
    force: bool,
    cache_path: Option<&Path>,
    runner: &dyn ProgramRunner,
    clock: &dyn Clock,
) -> UpdateCheckOutcome {
    if !enabled && !force {
        return UpdateCheckOutcome::Disabled;
    }

    let now_secs = clock.now().as_second();
    let interval_secs = i64::try_from(UPDATE_CHECK_INTERVAL.as_secs()).unwrap_or(86_400);
    let legacy_cached_fallback = if !force
        && let Some(cache) = cache_path.and_then(load_cache)
        && now_secs >= cache.checked_at_epoch_secs
        && now_secs.saturating_sub(cache.checked_at_epoch_secs) < interval_secs
    {
        let cached_latest = cache.latest_version.unwrap_or(current);
        if !cached_latest.is_newer_than(current) || cache.notes_loaded {
            return outcome_for_latest(current, cached_latest, cache.latest_notes, true);
        }
        // Legacy cache predates release notes: try one live refresh, falling back to the cached
        // update rather than returning Unavailable if offline.
        Some(cached_latest)
    } else {
        None
    };

    let endpoint = format!("repos/{RELEASE_REPO}/releases/latest");
    let spec = ProgramSpec::new("gh")
        .args(["api", &endpoint])
        .timeout(Some(UPDATE_COMMAND_TIMEOUT));
    let output = match runner.run(&spec).await {
        Ok(out) if out.success() => out,
        Ok(out) => {
            if let Some(cached_latest) = legacy_cached_fallback {
                return outcome_for_latest(current, cached_latest, None, true);
            }
            let detail = clean_single_line(&String::from_utf8_lossy(&out.stderr));
            let reason = if detail.is_empty() {
                format!(
                    "Could not check for updates (gh exited {}).",
                    out.status_code
                )
            } else {
                format!("Could not check for updates: {detail}")
            };
            return UpdateCheckOutcome::Unavailable { reason };
        }
        Err(err) => {
            if let Some(cached_latest) = legacy_cached_fallback {
                return outcome_for_latest(current, cached_latest, None, true);
            }
            return UpdateCheckOutcome::Unavailable {
                reason: format!(
                    "Could not check for updates: {}",
                    clean_single_line(&err.to_string())
                ),
            };
        }
    };

    let (latest, notes) = match parse_release_payload(&output.stdout, current) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            return UpdateCheckOutcome::UpToDate {
                current,
                latest: current,
                cached: false,
            };
        }
        Err(reason) => {
            if let Some(cached_latest) = legacy_cached_fallback {
                return outcome_for_latest(current, cached_latest, None, true);
            }
            return UpdateCheckOutcome::Unavailable { reason };
        }
    };

    if let Some(path) = cache_path {
        save_cache(
            path,
            &UpdateCache {
                checked_at_epoch_secs: now_secs,
                latest_version: Some(latest),
                latest_notes: notes.clone(),
                notes_loaded: true,
            },
        );
    }

    outcome_for_latest(current, latest, notes, false)
}

fn outcome_for_latest(
    current: ReleaseVersion,
    latest: ReleaseVersion,
    notes: Option<ReleaseNotes>,
    cached: bool,
) -> UpdateCheckOutcome {
    if latest.is_newer_than(current) {
        UpdateCheckOutcome::UpdateAvailable {
            current,
            latest,
            notes,
            cached,
        }
    } else {
        UpdateCheckOutcome::UpToDate {
            current,
            latest,
            cached,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::{
        BoxFuture, CancellationToken, FakeClock, ProgramError, ProgramOutput, ProgramStream,
    };
    use jiff::Timestamp;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct MockRunner {
        response: Mutex<Result<ProgramOutput, ProgramError>>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl MockRunner {
        fn ok(stdout: &str) -> Self {
            Self {
                response: Mutex::new(Ok(ProgramOutput {
                    status_code: 0,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: Vec::new(),
                })),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn call_count(&self) -> usize {
            self.calls.lock().map_or(0, |g| g.len())
        }
    }

    impl ProgramRunner for MockRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                if let Ok(mut calls) = self.calls.lock() {
                    let mut argv = vec![spec.program.clone()];
                    argv.extend(spec.args.clone());
                    calls.push(argv);
                }
                self.response
                    .lock()
                    .expect("mock lock")
                    .as_ref()
                    .map_or_else(
                        |_| {
                            Err(ProgramError::BinaryNotFound {
                                program: spec.program.clone(),
                            })
                        },
                        |out| Ok(out.clone()),
                    )
            })
        }

        fn run_cancellable<'a>(
            &'a self,
            spec: &'a ProgramSpec,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.run(spec)
        }

        fn spawn_stream(&self, spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
            Err(ProgramError::BinaryNotFound {
                program: spec.program.clone(),
            })
        }

        fn run_interactive_handoff<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async move {
                Err(ProgramError::BinaryNotFound {
                    program: spec.program.clone(),
                })
            })
        }
    }

    #[tokio::test]
    async fn detects_newer_release_caches_for_24h_and_allows_force() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("update-check.json");
        let clock = FakeClock::new(Timestamp::from_second(1_766_400_000).expect("ts"));
        let runner = MockRunner::ok(
            r#"{"tag_name":"v0.7.0","html_url":"https://evil.example/phish","draft":false,"body":"Introduces Desktop Inbox.\n\n## What’s new\n\n- **Native Desktop Inbox:** Fast PR triage.\n\n## Downloads\n\n- dmg"}"#,
        );
        let current = ReleaseVersion::parse("0.6.4").expect("v0.6.4");
        let expected_latest = ReleaseVersion::parse("0.7.0").expect("v0.7.0");
        let expected_notes = ReleaseNotes::parse(
            "Introduces Desktop Inbox.\n\n## What’s new\n\n- **Native Desktop Inbox:** Fast PR triage.",
        );

        let first =
            check_for_updates(current, true, false, Some(&cache_path), &runner, &clock).await;
        assert_eq!(
            first,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: expected_notes.clone(),
                cached: false,
            }
        );
        assert_eq!(runner.call_count(), 1);
        assert_eq!(
            expected_latest.github_release_url(),
            "https://github.com/zunh-dev/riposte/releases/tag/v0.7.0"
        );

        // Within 24h, passive check hits cache without spawning gh again and preserves notes.
        clock.advance(Duration::from_hours(1));
        let second =
            check_for_updates(current, true, false, Some(&cache_path), &runner, &clock).await;
        assert_eq!(
            second,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: expected_notes.clone(),
                cached: true,
            }
        );
        assert_eq!(runner.call_count(), 1);

        // Manual check (force = true) queries again even within 24h or when disabled.
        let manual =
            check_for_updates(current, false, true, Some(&cache_path), &runner, &clock).await;
        assert_eq!(
            manual,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: expected_notes.clone(),
                cached: false,
            }
        );
        assert_eq!(runner.call_count(), 2);

        // After 24h, passive check refreshes again.
        clock.advance(Duration::from_hours(24));
        let third =
            check_for_updates(current, true, false, Some(&cache_path), &runner, &clock).await;
        assert_eq!(
            third,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: expected_notes,
                cached: false,
            }
        );
        assert_eq!(runner.call_count(), 3);
    }

    #[tokio::test]
    async fn legacy_cache_without_notes_refreshes_once_and_empty_body_caches_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("update-check.json");
        let clock = FakeClock::new(Timestamp::from_second(1_766_400_000).expect("ts"));
        let current = ReleaseVersion::parse("0.7.2").expect("v0.7.2");
        let expected_latest = ReleaseVersion::parse("0.8.0").expect("v0.8.0");

        // Legacy cache written before release-notes support lacks `latest_notes` and `notes_loaded`.
        fs::write(
            &cache_path,
            r#"{"checked_at_epoch_secs":1766399900,"latest_version":{"major":0,"minor":8,"patch":0,"rc":null}}"#,
        )
        .expect("write legacy cache");

        let runner = MockRunner::ok(r#"{"tag_name":"v0.8.0","draft":false,"body":""}"#);
        let first =
            check_for_updates(current, true, false, Some(&cache_path), &runner, &clock).await;
        assert_eq!(
            first,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: None,
                cached: false,
            }
        );
        assert_eq!(runner.call_count(), 1);

        // Subsequent passive check honors the 24h cache even when the release body was empty.
        clock.advance(Duration::from_hours(1));
        let second =
            check_for_updates(current, true, false, Some(&cache_path), &runner, &clock).await;
        assert_eq!(
            second,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: None,
                cached: true,
            }
        );
        assert_eq!(runner.call_count(), 1);
    }

    #[tokio::test]
    async fn offline_legacy_cache_falls_back_to_cached_update_and_prerelease_ignored_for_stable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cache_path = dir.path().join("update-check.json");
        let clock = FakeClock::new(Timestamp::from_second(1_766_400_000).expect("ts"));
        let current = ReleaseVersion::parse("0.7.2").expect("v0.7.2");
        let expected_latest = ReleaseVersion::parse("0.8.0").expect("v0.8.0");

        fs::write(
            &cache_path,
            r#"{"checked_at_epoch_secs":1766399900,"latest_version":{"major":0,"minor":8,"patch":0,"rc":null}}"#,
        )
        .expect("write legacy cache");

        let offline_runner = MockRunner {
            response: Mutex::new(Ok(ProgramOutput {
                status_code: 1,
                stdout: Vec::new(),
                stderr: b"offline".to_vec(),
            })),
            calls: Mutex::new(Vec::new()),
        };
        let outcome = check_for_updates(
            current,
            true,
            false,
            Some(&cache_path),
            &offline_runner,
            &clock,
        )
        .await;
        assert_eq!(
            outcome,
            UpdateCheckOutcome::UpdateAvailable {
                current,
                latest: expected_latest,
                notes: None,
                cached: true,
            }
        );

        let prerelease_runner = MockRunner::ok(
            r#"{"tag_name":"v0.8.0","draft":false,"prerelease":true,"body":"Beta"}"#,
        );
        let stable_out =
            check_for_updates(current, true, true, None, &prerelease_runner, &clock).await;
        assert_eq!(
            stable_out,
            UpdateCheckOutcome::UpToDate {
                current,
                latest: current,
                cached: false,
            }
        );
    }

    #[tokio::test]
    async fn respects_disabled_and_rejects_malformed_tags() {
        let clock = FakeClock::new(Timestamp::from_second(1_766_400_000).expect("ts"));
        let runner = MockRunner::ok(r#"{"tag_name":"v0.7.0/../../evil"}"#);
        let current = ReleaseVersion::parse("0.6.4").expect("v0.6.4");

        let skipped = check_for_updates(current, false, false, None, &runner, &clock).await;
        assert_eq!(skipped, UpdateCheckOutcome::Disabled);
        assert_eq!(runner.call_count(), 0);

        let bad = check_for_updates(current, true, false, None, &runner, &clock).await;
        assert!(matches!(bad, UpdateCheckOutcome::Unavailable { .. }));
        assert_eq!(runner.call_count(), 1);
    }
}
