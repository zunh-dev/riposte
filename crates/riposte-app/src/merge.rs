//! Strictly guarded direct pull request merge executor (`gh pr merge --match-head-commit`).
//!
//! This module isolates Riposte's sole permitted GitHub write path behind one auditable boundary:
//! - Only invoked after explicit user confirmation on an idle, open, non-draft, non-stacked,
//!   author-owned, freshly verified merge-ready pull request.
//! - Uses [`ProgramRunner`] strictly via argv arrays (never a shell, never `--admin`, never
//!   `--auto`, never `--delete-branch`, and never requiring a local repository folder).
//! - Validates `head_sha` as a full 40-character lowercase hexadecimal SHA before spawning `gh`.
//! - Leaves all GraphQL access strictly read-only via [`crate::github::ReadOnlyQuery`].

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use riposte_core::agent::{MergeMethod, is_valid_full_sha};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::PrKey;
use thiserror::Error;

use crate::program::{BoxFuture, ProgramError, ProgramRunner, ProgramSpec};

/// Default timeout for a direct `gh pr merge` execution (`30 s`).
pub const MERGE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Error returned by the guarded direct merge executor.
#[derive(Debug, Error)]
pub enum MergeError {
    /// Supplied head commit SHA was not a valid 40-character lowercase hexadecimal SHA.
    #[error("cannot merge without a verified 40-character commit SHA")]
    InvalidHeadSha,
    /// GitHub CLI is not authenticated or credentials expired.
    #[error("GitHub authentication required: {0}")]
    AuthRequired(String),
    /// Network or host connectivity failed before GitHub could process the merge.
    #[error("offline while contacting GitHub: {0}")]
    Offline(String),
    /// GitHub API rate limit prevented executing the merge.
    #[error("GitHub rate limit exceeded: {0}")]
    RateLimited(String),
    /// GitHub rejected `--match-head-commit` because the pull request head changed.
    #[error("New commit pushed. Nothing merged.")]
    HeadChanged(String),
    /// `gh pr merge` rejected the merge (branch protection, behind base, conflict, policy).
    #[error("{0}")]
    CommandFailed(String),
    /// Subprocess runner failure (missing `gh` binary, timeout, or spawn error).
    #[error(transparent)]
    Program(#[from] ProgramError),
}

/// Constructs the strictly argv-only [`ProgramSpec`] for `gh pr merge --match-head-commit`.
///
/// Only validated `PrKey` components, a validated 40-character lowercase hex SHA, and a typed
/// `Option<MergeMethod>` enter the argument vector. Never passes `--admin`, `--auto`, or
/// `--delete-branch`.
///
/// # Errors
/// Returns [`MergeError::InvalidHeadSha`] if `head_sha` is not a valid 40-character lowercase
/// hexadecimal commit SHA.
pub fn build_gh_pr_merge_spec(
    gh_binary: &str,
    pr_key: &PrKey,
    head_sha: &str,
    method: Option<MergeMethod>,
    timeout: Duration,
) -> Result<ProgramSpec, MergeError> {
    if !is_valid_full_sha(head_sha) {
        return Err(MergeError::InvalidHeadSha);
    }

    let mut args = vec![
        "pr".to_owned(),
        "merge".to_owned(),
        pr_key.number().to_string(),
        "--repo".to_owned(),
        pr_key.repo_slug(),
    ];
    if let Some(strategy) = method {
        args.push(strategy.gh_flag().to_owned());
    }
    args.push("--match-head-commit".to_owned());
    args.push(head_sha.to_owned());

    Ok(ProgramSpec::new(gh_binary)
        .args(args)
        .timeout(Some(timeout)))
}

/// Guarded direct merge executor boundary (injectable for deterministic offline backend tests).
pub trait GitHubMerger: fmt::Debug + Send + Sync {
    /// Executes a commit-pinned direct merge for `pr_key` at `head_sha`.
    ///
    /// Pass `method = Some(strategy)` for standard branches, or `method = None` when targeting a
    /// branch that requires GitHub's merge queue.
    fn merge_pr<'a>(
        &'a self,
        pr_key: &'a PrKey,
        head_sha: &'a str,
        method: Option<MergeMethod>,
    ) -> BoxFuture<'a, Result<(), MergeError>>;
}

/// Production [`GitHubMerger`] backed by `gh pr merge` via [`ProgramRunner`].
#[derive(Debug, Clone)]
pub struct GhCliMerger {
    runner: Arc<dyn ProgramRunner>,
    gh_binary: String,
    timeout: Duration,
}

impl GhCliMerger {
    /// Creates a [`GhCliMerger`] invoking `gh` through `runner`.
    pub fn new(runner: Arc<dyn ProgramRunner>) -> Self {
        Self {
            runner,
            gh_binary: "gh".to_owned(),
            timeout: MERGE_COMMAND_TIMEOUT,
        }
    }

    /// Overrides the `gh` executable path (primarily for tests).
    #[must_use]
    pub fn with_binary(mut self, binary: impl Into<String>) -> Self {
        self.gh_binary = binary.into();
        self
    }
}

impl GitHubMerger for GhCliMerger {
    fn merge_pr<'a>(
        &'a self,
        pr_key: &'a PrKey,
        head_sha: &'a str,
        method: Option<MergeMethod>,
    ) -> BoxFuture<'a, Result<(), MergeError>> {
        let key = pr_key.clone();
        let sha = head_sha.to_owned();
        Box::pin(async move {
            let spec = build_gh_pr_merge_spec(&self.gh_binary, &key, &sha, method, self.timeout)?;
            let output = self.runner.run(&spec).await?;
            if output.status_code == 0 {
                return Ok(());
            }
            Err(classify_gh_merge_failure(
                output.status_code,
                &output.stdout_lossy(),
                &output.stderr_lossy(),
            ))
        })
    }
}

fn classify_gh_merge_failure(status_code: i32, stdout: &str, stderr: &str) -> MergeError {
    let raw = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let clean_msg = clean_single_line(raw);
    let combined = format!("{stderr} {stdout}").to_ascii_lowercase();

    if combined.contains("gh auth login")
        || combined.contains("not logged into")
        || combined.contains("bad credentials")
        || combined.contains("http 401")
        || combined.contains("requires authentication")
        || combined.contains("token is expired")
        || combined.contains("unauthorized")
    {
        return MergeError::AuthRequired(clean_msg);
    }

    if combined.contains("rate limit")
        || combined.contains("http 429")
        || (combined.contains("http 403") && combined.contains("limit"))
    {
        return MergeError::RateLimited(clean_msg);
    }

    if combined.contains("error connecting to")
        || combined.contains("no such host")
        || combined.contains("network is unreachable")
        || combined.contains("connection refused")
        || combined.contains("dial tcp")
        || combined.contains("i/o timeout")
        || combined.contains("tls handshake timeout")
    {
        return MergeError::Offline(clean_msg);
    }

    if combined.contains("head branch was modified")
        || combined.contains("match-head-commit")
        || combined.contains("expected head oid")
        || (combined.contains("head") && combined.contains("does not match"))
    {
        return MergeError::HeadChanged(clean_msg);
    }

    if clean_msg.is_empty() {
        MergeError::CommandFailed(format!(
            "gh pr merge failed with exit status {status_code}."
        ))
    } else {
        MergeError::CommandFailed(clean_msg)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::program::{ProgramOutput, ProgramRunner, ProgramStream};

    const VALID_SHA: &str = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10";

    #[derive(Debug)]
    struct MockRunner {
        seen: Mutex<Vec<ProgramSpec>>,
        response: Mutex<Result<ProgramOutput, ProgramError>>,
    }

    impl MockRunner {
        fn with_output(status_code: i32, stdout: &str, stderr: &str) -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                response: Mutex::new(Ok(ProgramOutput {
                    status_code,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: stderr.as_bytes().to_vec(),
                })),
            }
        }
    }

    impl ProgramRunner for MockRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.seen.lock().expect("lock").push(spec.clone());
            let res = self.response.lock().expect("lock").as_ref().map_or_else(
                |_| {
                    Err(ProgramError::TimedOut {
                        program: spec.program.clone(),
                        timeout: Duration::from_secs(30),
                    })
                },
                |out| Ok(out.clone()),
            );
            Box::pin(async move { res })
        }

        fn run_cancellable<'a>(
            &'a self,
            spec: &'a ProgramSpec,
            _cancel: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.run(spec)
        }

        fn spawn_stream(&self, _spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
            Err(ProgramError::BinaryNotFound {
                program: "unused".to_owned(),
            })
        }

        fn run_interactive_handoff<'a>(
            &'a self,
            _spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async { Ok(0) })
        }
    }

    #[test]
    fn builds_exact_shell_free_argv_for_each_merge_method_and_merge_queue() {
        let key = PrKey::parse("acme/web-app#95").expect("valid key");

        for (method, expected_flag) in [
            (Some(MergeMethod::Squash), Some("--squash")),
            (Some(MergeMethod::Merge), Some("--merge")),
            (Some(MergeMethod::Rebase), Some("--rebase")),
            (None, None),
        ] {
            let spec = build_gh_pr_merge_spec("gh", &key, VALID_SHA, method, MERGE_COMMAND_TIMEOUT)
                .expect("valid spec");
            assert_eq!(spec.program, "gh");
            assert!(spec.cwd.is_none());
            assert_eq!(spec.timeout, Some(MERGE_COMMAND_TIMEOUT));

            let mut expected = vec![
                "pr".to_owned(),
                "merge".to_owned(),
                "95".to_owned(),
                "--repo".to_owned(),
                "acme/web-app".to_owned(),
            ];
            if let Some(flag) = expected_flag {
                expected.push(flag.to_owned());
            }
            expected.push("--match-head-commit".to_owned());
            expected.push(VALID_SHA.to_owned());
            assert_eq!(spec.args, expected);
            assert!(!spec.args.iter().any(|a| a.contains("--admin")));
            assert!(!spec.args.iter().any(|a| a.contains("--auto")));
            assert!(!spec.args.iter().any(|a| a.contains("--delete-branch")));
        }
    }

    #[tokio::test]
    async fn rejects_invalid_or_short_shas_before_spawning_gh() {
        let runner = Arc::new(MockRunner::with_output(0, "", ""));
        let merger = GhCliMerger::new(runner.clone());
        let key = PrKey::parse("acme/web-app#95").expect("valid key");

        for bad_sha in [
            "",
            "3f9c2ab",
            "3F9C2AB49786ADC0A21B56C0A556EA2193EB5D10",
            "3f9c2ab49786adc0a21b56c0a556ea2193eb5d1g",
            "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10; rm -rf /",
        ] {
            let err = merger
                .merge_pr(&key, bad_sha, Some(MergeMethod::Squash))
                .await
                .expect_err("invalid sha must be rejected");
            assert!(matches!(err, MergeError::InvalidHeadSha));
        }

        assert!(
            runner.seen.lock().expect("lock").is_empty(),
            "gh must never spawn on invalid SHA"
        );
    }

    #[tokio::test]
    async fn classifies_gh_merge_errors_and_sanitizes_ansi_escapes() {
        let key = PrKey::parse("acme/api#118").expect("valid key");

        let auth_merger = GhCliMerger::new(Arc::new(MockRunner::with_output(
            1,
            "",
            "To get started with GitHub CLI, please run:  gh auth login",
        )));
        assert!(matches!(
            auth_merger
                .merge_pr(&key, VALID_SHA, Some(MergeMethod::Squash))
                .await,
            Err(MergeError::AuthRequired(_))
        ));

        let head_merger = GhCliMerger::new(Arc::new(MockRunner::with_output(
            1,
            "",
            "GraphQL: Pull request Head branch was modified. Review and try the merge again.",
        )));
        assert!(matches!(
            head_merger
                .merge_pr(&key, VALID_SHA, Some(MergeMethod::Squash))
                .await,
            Err(MergeError::HeadChanged(_))
        ));

        let offline_merger = GhCliMerger::new(Arc::new(MockRunner::with_output(
            1,
            "",
            "error connecting to api.github.com: dial tcp: no such host",
        )));
        assert!(matches!(
            offline_merger
                .merge_pr(&key, VALID_SHA, Some(MergeMethod::Squash))
                .await,
            Err(MergeError::Offline(_))
        ));

        let policy_merger = GhCliMerger::new(Arc::new(MockRunner::with_output(
            1,
            "",
            "\x1b[31mPull request is not mergeable: branch is out-of-date with base branch\x1b[0m\n",
        )));
        let err = policy_merger
            .merge_pr(&key, VALID_SHA, Some(MergeMethod::Squash))
            .await
            .expect_err("policy error");
        assert!(matches!(err, MergeError::CommandFailed(_)));
        if let MergeError::CommandFailed(msg) = err {
            assert_eq!(
                msg,
                "Pull request is not mergeable: branch is out-of-date with base branch"
            );
            assert!(!msg.contains('\x1b'));
        }
    }
}
