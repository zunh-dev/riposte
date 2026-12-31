//! Multi-agent CLI adapters, readiness probing, and session lifecycle management.
//!
//! Covers Claude Code, Antigravity, Codex, and Grok Build with provider capability gating,
//! independent next-launch resolution, four-provider readiness probing, repository folder
//! diagnostics, and Rex/non-Rex session lifecycle management.
//!
//! Zero UI or terminal crates live here: every readiness diagnostic, launch resolution, and
//! interactive handoff [`ProgramSpec`] is returned as structured data so CLI, `riposte-tui`, and
//! any future native desktop GUI share identical semantics.

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use jiff::Timestamp;
use riposte_core::agent::{
    AgentActivity, AgentProvider, AgentSessionState, FinishMode, SessionSignal, TerminalPrompt,
    WorkflowKind, is_heartbeat_fresh, resolve_session_signal,
};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{
    PrKey, PullRequest, Viewer, eligible_workflows, is_update_bot,
    should_clamp_default_finish_to_hold,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tracing::debug;

use crate::config::{Config, expand_tilde};
use crate::program::{BoxFuture, Clock, ProgramError, ProgramRunner, ProgramSpec};
use crate::skills::{
    ProviderSkillSummary, SkillEnv, inspect_provider_skills, load_embedded_skills,
};
use crate::store::{
    FinalizeSessionOutcome, RequestCancelPendingLaunchOutcome, SessionLaunchState,
    SessionReservation, StopSessionStoreOutcome, StoreError, StoreHandle, StoredSession,
};

/// Bundled macOS Rex CLI path probed when `rex` is not symlinked onto `PATH` (spike `#12`).
pub const REX_BUNDLED_MACOS_PATH: &str =
    "/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex";

/// Timeout for weekly report sandboxed tool-free print-mode invocation (`45 s`).
pub const PRINT_REPORT_TIMEOUT: Duration = Duration::from_secs(45);

/// Timeout for fast provider auth and Rex status probes (`5 s`).
pub const PROBE_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

static NEXT_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Capabilities & injectable environment probing
// ---------------------------------------------------------------------------

/// Verified per-provider integration capabilities matching `docs/architecture.md`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCapabilities {
    /// Provider exposes a structured JSON session status command (`claude agents --json`).
    pub has_native_status_json: bool,
    /// Provider supports native background session lifecycle (`claude --bg`/`attach`/`stop`, or
    /// `grok persist` when `tmux` is present on `PATH`).
    pub has_native_background: bool,
    /// Provider accepts an explicit `--session-id <uuid>` launch flag.
    pub supports_session_id_flag: bool,
    /// Provider exposes a verified hard tool-disable print mode safe for untrusted PR facts.
    ///
    /// Security invariant (spike `#8`): ONLY Claude Code (`--tools ""`, never `--bare`) satisfies
    /// this today; Antigravity, Codex, and Grok MUST keep this `false` (deterministic facts-only
    /// fallback).
    pub supports_print_report: bool,
}

/// Injectable environment probe abstracting filesystem, `PATH`, `REX_BLOCK`, and Rex binary lookup
/// for deterministic offline testing.
pub trait AgentEnvProbe: fmt::Debug + Send + Sync {
    /// User home directory (`$HOME`).
    fn home_dir(&self) -> Option<PathBuf>;

    /// Optional Codex home directory override (`$CODEX_HOME`).
    fn codex_home(&self) -> Option<PathBuf>;

    /// Optional XDG data directory override (`$XDG_DATA_HOME`).
    fn xdg_data_home(&self) -> Option<PathBuf>;

    /// Returns `true` when `path` exists and is a directory.
    fn is_dir(&self, path: &Path) -> bool;

    /// Returns `true` when `path` exists and is an executable regular file.
    fn is_executable_file(&self, path: &Path) -> bool;

    /// Returns `true` when `binary` resolves to an executable file on `PATH`.
    fn has_binary_on_path(&self, binary: &str) -> bool;

    /// Reads an environment variable (`REX_BLOCK`, `REX_CLIENT`, etc.).
    fn env_var(&self, key: &str) -> Option<String>;

    /// Builds a [`SkillEnv`] consistent with this environment probe.
    fn skill_env(&self) -> SkillEnv {
        SkillEnv::new(self.home_dir(), self.codex_home(), self.xdg_data_home())
    }

    /// Resolves the `rex` binary path, checking `PATH` first and falling back to
    /// [`REX_BUNDLED_MACOS_PATH`] (spike `#12`).
    fn resolve_rex_binary(&self) -> Option<String> {
        if self.has_binary_on_path("rex") {
            return Some("rex".to_owned());
        }
        if self.is_executable_file(Path::new(REX_BUNDLED_MACOS_PATH)) {
            return Some(REX_BUNDLED_MACOS_PATH.to_owned());
        }
        None
    }

    /// Returns `true` when Riposte is executing inside a Rex terminal pane (`REX_BLOCK` set).
    fn in_rex(&self) -> bool {
        self.env_var("REX_BLOCK")
            .is_some_and(|val| !clean_single_line(&val).is_empty())
    }

    /// Detects the active local system time zone (respecting `TZ` and host OS settings).
    ///
    /// Deterministic test probes inherit the default `Ok(TimeZone::UTC)` unless overridden.
    ///
    /// # Errors
    /// Returns `Err(reason)` when the system time zone cannot be detected and Riposte falls back
    /// to UTC.
    fn system_time_zone(&self) -> Result<jiff::tz::TimeZone, String> {
        Ok(jiff::tz::TimeZone::UTC)
    }
}

/// Production [`AgentEnvProbe`] backed by the real OS environment and filesystem.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemAgentEnvProbe;

impl AgentEnvProbe for SystemAgentEnvProbe {
    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
    }

    fn codex_home(&self) -> Option<PathBuf> {
        std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    fn xdg_data_home(&self) -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn is_executable_file(&self, path: &Path) -> bool {
        is_executable_file_fs(path)
    }

    fn has_binary_on_path(&self, binary: &str) -> bool {
        let Some(path_var) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_var).any(|dir| is_executable_file_fs(&dir.join(binary)))
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn system_time_zone(&self) -> Result<jiff::tz::TimeZone, String> {
        jiff::tz::TimeZone::try_system().map_err(|err| err.to_string())
    }
}

fn is_executable_file_fs(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

// ---------------------------------------------------------------------------
// Auth checks, native status, and AgentAdapter trait + 4 implementations
// ---------------------------------------------------------------------------

/// Result of checking whether an installed coding agent CLI is signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthCheckResult {
    /// Agent is authenticated (or check succeeded).
    SignedIn {
        /// Optional sanitized account/status detail.
        detail: Option<String>,
    },
    /// Agent requires interactive sign-in before launching.
    NotSignedIn {
        /// Sanitized explanation from the provider CLI.
        reason: String,
    },
    /// Auth probe could not complete cleanly (timeout or unexpected failure); surfaced in doctor.
    Unknown {
        /// Sanitized diagnostic text.
        reason: String,
    },
}

/// Structured native session status entry parsed from provider JSON output (`claude agents --json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAgentStatus {
    /// Provider-native session identifier.
    pub external_session_id: String,
    /// Whether the provider reports the agent actively executing.
    pub busy: bool,
    /// Optional active work summary.
    pub activity: Option<AgentActivity>,
    /// Optional terminal permission or sign-in prompt state.
    pub terminal_prompt: Option<TerminalPrompt>,
    /// Whether the provider reports the session stopped/exited.
    pub stopped: bool,
}

/// Maximum ASCII length for deterministic workflow tab and native session labels (`rex` window
/// labels accept up to 128 characters).
pub const MAX_AGENT_TAB_LABEL_LEN: usize = 128;

/// Formats a deterministic, title-free ASCII workflow tab label from `(workflow, pr_key)` and the
/// `[look].agent_tab_owner` setting.
///
/// Examples:
/// - `include_owner = true`: `/attack acme/api#118`, `/defend acme/web-app#249`, `/fleche acme/design-kit#64`
/// - `include_owner = false`: `/attack api#118`, `/defend web-app#249`, `/fleche design-kit#64`
///
/// All three workflow prefixes occupy exactly 8 ASCII cells including the trailing space so the PR
/// reference aligns across tabs. When a very long repository name would exceed 128 characters,
/// ONLY the repository component is middle-truncated with `~` while preserving the workflow,
/// owner (when enabled), `#`, and full decimal PR number.
pub fn format_agent_tab_label(
    workflow: WorkflowKind,
    pr_key: &PrKey,
    include_owner: bool,
) -> String {
    let prefix = match workflow {
        WorkflowKind::Attack => "/attack ",
        WorkflowKind::Defend => "/defend ",
        WorkflowKind::Fleche => "/fleche ",
    };
    let owner_part = if include_owner {
        format!("{}/", pr_key.owner())
    } else {
        String::new()
    };
    let num_part = format!("#{}", pr_key.number());
    let repo = pr_key.repo();
    let full_len = prefix.len() + owner_part.len() + repo.len() + num_part.len();
    if full_len <= MAX_AGENT_TAB_LABEL_LEN {
        return format!("{prefix}{owner_part}{repo}{num_part}");
    }

    let fixed_len = prefix.len() + owner_part.len() + num_part.len();
    let budget = MAX_AGENT_TAB_LABEL_LEN.saturating_sub(fixed_len);
    let shortened_repo = if budget <= 1 {
        "~".to_owned()
    } else if budget == 2 {
        format!("{}~", &repo[..1])
    } else {
        let left = budget / 2;
        let right = budget.saturating_sub(left + 1);
        format!("{}~{}", &repo[..left], &repo[repo.len() - right..])
    };
    format!("{prefix}{owner_part}{shortened_repo}{num_part}")
}

/// Unified adapter contract implemented by Claude Code, Antigravity, Codex, and Grok Build.
pub trait AgentAdapter: fmt::Debug + Send + Sync {
    /// Provider enum identity.
    fn provider(&self) -> AgentProvider;

    /// Executable name expected on `PATH`.
    fn binary(&self) -> &'static str {
        self.provider().binary_name()
    }

    /// Returns verified capabilities for this provider under `env`.
    fn capabilities(&self, env: &dyn AgentEnvProbe) -> AgentCapabilities;

    /// Returns ordered skill installation directories for this provider.
    fn skill_dirs(&self, env: &SkillEnv) -> Vec<PathBuf> {
        env.provider_skill_dirs(self.provider()).unwrap_or_default()
    }

    /// Builds the shell-free interactive launch [`ProgramSpec`] executed either inside a Rex tab
    /// or via non-Rex interactive handoff.
    fn build_interactive_launch_spec(
        &self,
        repo_dir: &Path,
        local_session_id: &str,
        external_session_id: Option<&str>,
        session_name: Option<&str>,
        prompt: &str,
    ) -> ProgramSpec;

    /// Builds the non-Rex native background launch [`ProgramSpec`], when the provider natively
    /// supports background launching (`ClaudeAdapter` `--bg`).
    fn build_background_launch_spec(
        &self,
        env: &dyn AgentEnvProbe,
        repo_dir: &Path,
        local_session_id: &str,
        external_session_id: &str,
        session_name: Option<&str>,
        prompt: &str,
    ) -> Option<ProgramSpec>;

    /// Builds the non-Rex attach or resume [`ProgramSpec`] for a known external session ID.
    fn build_attach_spec(
        &self,
        env: &dyn AgentEnvProbe,
        repo_dir: Option<&Path>,
        external_session_id: &str,
    ) -> Option<ProgramSpec>;

    /// Builds the provider-native stop [`ProgramSpec`] for a known external session ID, if
    /// supported (`claude stop <id>`, or `grok persist stop <id>` when `tmux` is on `PATH`).
    fn build_stop_spec(
        &self,
        env: &dyn AgentEnvProbe,
        external_session_id: &str,
    ) -> Option<ProgramSpec>;

    /// Builds the provider-native structured JSON status query, if supported.
    fn build_status_json_spec(&self, cwd: Option<&Path>) -> Option<ProgramSpec>;

    /// Parses stdout from [`Self::build_status_json_spec`], degrading gracefully to an empty list
    /// if the upstream JSON schema changes.
    fn parse_status_json(&self, stdout: &str) -> Vec<NativeAgentStatus>;

    /// Strictly parses stdout from [`Self::build_status_json_spec`], returning `None` on
    /// malformed JSON or unrecognized root shape so callers never mistake a parse error for an
    /// empty session inventory.
    fn parse_status_json_strict(&self, stdout: &str) -> Option<Vec<NativeAgentStatus>> {
        let _ = stdout;
        None
    }

    /// Builds the sandboxed tool-free weekly-report print command inside `empty_temp_cwd`.
    ///
    /// Returns `Some` ONLY when `supports_print_report` is verified `true` (currently Claude Code
    /// only, using `--safe-mode --tools ""`, NEVER `--bare`).
    fn build_print_report_spec(&self, empty_temp_cwd: &Path, prompt: &str) -> Option<ProgramSpec>;

    /// Probes authentication status through [`ProgramRunner`].
    fn check_auth<'a>(&'a self, runner: &'a dyn ProgramRunner) -> BoxFuture<'a, AuthCheckResult>;
}

/// Returns the [`AgentAdapter`] implementation for `provider`.
pub fn adapter_for(provider: AgentProvider) -> Box<dyn AgentAdapter> {
    match provider {
        AgentProvider::Claude => Box::new(ClaudeAdapter),
        AgentProvider::Antigravity => Box::new(AntigravityAdapter),
        AgentProvider::Codex => Box::new(CodexAdapter),
        AgentProvider::Grok => Box::new(GrokAdapter),
    }
}

/// Returns all four provider adapters in canonical picker order (`Claude`, `Antigravity`, `Codex`,
/// `Grok`).
pub fn all_adapters() -> [Box<dyn AgentAdapter>; 4] {
    [
        Box::new(ClaudeAdapter),
        Box::new(AntigravityAdapter),
        Box::new(CodexAdapter),
        Box::new(GrokAdapter),
    ]
}

// --- Claude Code adapter ---

/// Verified adapter for Claude Code (`claude`).
#[derive(Debug, Default, Clone, Copy)]
pub struct ClaudeAdapter;

impl AgentAdapter for ClaudeAdapter {
    fn provider(&self) -> AgentProvider {
        AgentProvider::Claude
    }

    fn capabilities(&self, _env: &dyn AgentEnvProbe) -> AgentCapabilities {
        AgentCapabilities {
            has_native_status_json: true,
            has_native_background: true,
            supports_session_id_flag: true,
            supports_print_report: true,
        }
    }

    fn build_interactive_launch_spec(
        &self,
        repo_dir: &Path,
        local_session_id: &str,
        external_session_id: Option<&str>,
        session_name: Option<&str>,
        prompt: &str,
    ) -> ProgramSpec {
        let mut spec = ProgramSpec::new("claude")
            .cwd(repo_dir)
            .timeout(None)
            .env("RIPOSTE_AGENT", "claude")
            .env("RIPOSTE_SESSION_ID", local_session_id);
        if let Some(label) = session_name.filter(|s| !s.is_empty()) {
            spec = spec.args(["--name", label]);
        }
        if let Some(uuid) = external_session_id {
            spec = spec.args(["--session-id", uuid]);
        }
        spec.arg(prompt)
    }

    fn build_background_launch_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        repo_dir: &Path,
        local_session_id: &str,
        external_session_id: &str,
        session_name: Option<&str>,
        prompt: &str,
    ) -> Option<ProgramSpec> {
        let mut spec = ProgramSpec::new("claude")
            .arg("--bg")
            .cwd(repo_dir)
            .timeout(Some(Duration::from_secs(15)))
            .env("RIPOSTE_AGENT", "claude")
            .env("RIPOSTE_SESSION_ID", local_session_id);
        if let Some(label) = session_name.filter(|s| !s.is_empty()) {
            spec = spec.args(["--name", label]);
        }
        Some(spec.args(["--session-id", external_session_id, prompt]))
    }

    fn build_attach_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        repo_dir: Option<&Path>,
        external_session_id: &str,
    ) -> Option<ProgramSpec> {
        let mut spec = ProgramSpec::new("claude")
            .args(["attach", external_session_id])
            .timeout(None);
        if let Some(dir) = repo_dir {
            spec = spec.cwd(dir);
        }
        Some(spec)
    }

    fn build_stop_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        external_session_id: &str,
    ) -> Option<ProgramSpec> {
        Some(
            ProgramSpec::new("claude")
                .args(["stop", external_session_id])
                .timeout(Some(PROBE_COMMAND_TIMEOUT)),
        )
    }

    fn build_status_json_spec(&self, cwd: Option<&Path>) -> Option<ProgramSpec> {
        let mut spec = ProgramSpec::new("claude")
            .args(["agents", "--json", "--all"])
            .timeout(Some(PROBE_COMMAND_TIMEOUT));
        if let Some(dir) = cwd {
            spec = spec.args(["--cwd", &dir.to_string_lossy()]);
        }
        Some(spec)
    }

    fn parse_status_json(&self, stdout: &str) -> Vec<NativeAgentStatus> {
        self.parse_status_json_strict(stdout).unwrap_or_default()
    }

    fn parse_status_json_strict(&self, stdout: &str) -> Option<Vec<NativeAgentStatus>> {
        let value = serde_json::from_str::<Value>(stdout.trim()).ok()?;
        let items = value
            .as_array()
            .or_else(|| value.get("agents").and_then(Value::as_array))
            .or_else(|| value.get("sessions").and_then(Value::as_array))?;

        let mut out = Vec::new();
        for item in items {
            let Some(id) = item
                .get("id")
                .or_else(|| item.get("session_id"))
                .or_else(|| item.get("sessionId"))
                .and_then(Value::as_str)
                .map(clean_single_line)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let state_raw = item
                .get("status")
                .or_else(|| item.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let terminal_prompt =
                if state_raw.contains("permission") || state_raw.contains("prompt") {
                    Some(TerminalPrompt::Permission)
                } else if state_raw.contains("login") || state_raw.contains("auth") {
                    Some(TerminalPrompt::SignIn)
                } else {
                    None
                };
            // Only explicit process-exit statuses establish an unexpected stop; `"done"` can
            // represent a completed turn rather than a terminated interactive process.
            let stopped = matches!(
                state_raw.as_str(),
                "stopped" | "exited" | "terminated" | "failed" | "crashed"
            );
            let busy = matches!(
                state_raw.as_str(),
                "running" | "working" | "busy" | "active"
            );
            let activity = item
                .get("activity")
                .or_else(|| item.get("summary"))
                .and_then(Value::as_str)
                .map(clean_single_line)
                .filter(|s| !s.is_empty())
                .map(|text| AgentActivity::Custom { text });

            out.push(NativeAgentStatus {
                external_session_id: id,
                busy,
                activity,
                terminal_prompt,
                stopped,
            });
        }
        Some(out)
    }

    fn build_print_report_spec(&self, empty_temp_cwd: &Path, prompt: &str) -> Option<ProgramSpec> {
        // Verified spike #8 invariant: NEVER pass `--bare` (skips OAuth/keychain auth).
        // `--safe-mode` + `--tools ""` + empty temp cwd isolates untrusted PR facts strictly.
        Some(
            ProgramSpec::new("claude")
                .args([
                    "--print",
                    "--safe-mode",
                    "--tools",
                    "",
                    "--disable-slash-commands",
                    "--strict-mcp-config",
                    "--no-session-persistence",
                    "--permission-prompts",
                    "none",
                    "--output-format",
                    "text",
                    prompt,
                ])
                .cwd(empty_temp_cwd)
                .timeout(Some(PRINT_REPORT_TIMEOUT)),
        )
    }

    fn check_auth<'a>(&'a self, runner: &'a dyn ProgramRunner) -> BoxFuture<'a, AuthCheckResult> {
        Box::pin(async move {
            let spec = ProgramSpec::new("claude")
                .args(["auth", "status"])
                .timeout(Some(PROBE_COMMAND_TIMEOUT));
            match runner.run(&spec).await {
                Ok(output) => {
                    let stdout = clean_single_line(&output.stdout_lossy());
                    let stderr = clean_single_line(&output.stderr_lossy());
                    let combined = format!("{stdout} {stderr}").to_ascii_lowercase();

                    if combined.contains("\"loggedin\":false")
                        || combined.contains("\"loggedin\": false")
                        || combined.contains("not logged in")
                        || combined.contains("not authenticated")
                        || combined.contains("please sign in")
                    {
                        return AuthCheckResult::NotSignedIn {
                            reason: first_non_empty(&stderr, &stdout, "not signed in to Claude"),
                        };
                    }
                    if output.success() {
                        return AuthCheckResult::SignedIn {
                            detail: (!stdout.is_empty()).then_some(stdout),
                        };
                    }
                    if combined.contains("unknown command") {
                        return AuthCheckResult::Unknown {
                            reason: "claude auth status subcommand unavailable".to_owned(),
                        };
                    }
                    AuthCheckResult::NotSignedIn {
                        reason: first_non_empty(&stderr, &stdout, "Claude sign-in required"),
                    }
                }
                Err(err) => AuthCheckResult::Unknown {
                    reason: clean_single_line(&err.to_string()),
                },
            }
        })
    }
}

impl ClaudeAdapter {
    /// Builds a `claude --resume <id>` fallback spec for resuming a stopped conversation.
    pub fn build_resume_spec(repo_dir: Option<&Path>, external_session_id: &str) -> ProgramSpec {
        let mut spec = ProgramSpec::new("claude")
            .args(["--resume", external_session_id])
            .timeout(None);
        if let Some(dir) = repo_dir {
            spec = spec.cwd(dir);
        }
        spec
    }
}

// --- Antigravity adapter ---

/// Verified adapter for Antigravity (`agy`).
#[derive(Debug, Default, Clone, Copy)]
pub struct AntigravityAdapter;

impl AgentAdapter for AntigravityAdapter {
    fn provider(&self) -> AgentProvider {
        AgentProvider::Antigravity
    }

    fn capabilities(&self, _env: &dyn AgentEnvProbe) -> AgentCapabilities {
        AgentCapabilities {
            has_native_status_json: false,
            has_native_background: false,
            supports_session_id_flag: false,
            supports_print_report: false,
        }
    }

    fn build_interactive_launch_spec(
        &self,
        repo_dir: &Path,
        local_session_id: &str,
        _external_session_id: Option<&str>,
        _session_name: Option<&str>,
        prompt: &str,
    ) -> ProgramSpec {
        ProgramSpec::new("agy")
            .arg(format!("--prompt-interactive={prompt}"))
            .cwd(repo_dir)
            .timeout(None)
            .env("RIPOSTE_AGENT", "antigravity")
            .env("RIPOSTE_SESSION_ID", local_session_id)
    }

    fn build_background_launch_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        _repo_dir: &Path,
        _local_session_id: &str,
        _external_session_id: &str,
        _session_name: Option<&str>,
        _prompt: &str,
    ) -> Option<ProgramSpec> {
        None
    }

    fn build_attach_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        repo_dir: Option<&Path>,
        external_session_id: &str,
    ) -> Option<ProgramSpec> {
        let mut spec = ProgramSpec::new("agy")
            .args(["--conversation", external_session_id])
            .timeout(None);
        if let Some(dir) = repo_dir {
            spec = spec.cwd(dir);
        }
        Some(spec)
    }

    fn build_stop_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        _external_session_id: &str,
    ) -> Option<ProgramSpec> {
        None
    }

    fn build_status_json_spec(&self, _cwd: Option<&Path>) -> Option<ProgramSpec> {
        None
    }

    fn parse_status_json(&self, _stdout: &str) -> Vec<NativeAgentStatus> {
        Vec::new()
    }

    fn build_print_report_spec(
        &self,
        _empty_temp_cwd: &Path,
        _prompt: &str,
    ) -> Option<ProgramSpec> {
        // Spike #8: no verified hard tool-disable flag; deterministic facts-only fallback.
        None
    }

    fn check_auth<'a>(&'a self, runner: &'a dyn ProgramRunner) -> BoxFuture<'a, AuthCheckResult> {
        Box::pin(async move {
            let spec = ProgramSpec::new("agy")
                .args(["login", "--status"])
                .timeout(Some(PROBE_COMMAND_TIMEOUT));
            match runner.run(&spec).await {
                Ok(output) => {
                    let stdout = clean_single_line(&output.stdout_lossy());
                    let stderr = clean_single_line(&output.stderr_lossy());
                    if output.success() {
                        AuthCheckResult::SignedIn {
                            detail: (!stdout.is_empty()).then_some(stdout),
                        }
                    } else {
                        AuthCheckResult::NotSignedIn {
                            reason: first_non_empty(&stderr, &stdout, "Antigravity sign-in needed"),
                        }
                    }
                }
                Err(err) => AuthCheckResult::Unknown {
                    reason: clean_single_line(&err.to_string()),
                },
            }
        })
    }
}

// --- OpenAI Codex adapter ---

/// Verified adapter for `OpenAI` Codex (`codex`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CodexAdapter;

impl AgentAdapter for CodexAdapter {
    fn provider(&self) -> AgentProvider {
        AgentProvider::Codex
    }

    fn capabilities(&self, _env: &dyn AgentEnvProbe) -> AgentCapabilities {
        AgentCapabilities {
            has_native_status_json: false,
            has_native_background: false,
            supports_session_id_flag: false,
            supports_print_report: false,
        }
    }

    fn build_interactive_launch_spec(
        &self,
        repo_dir: &Path,
        local_session_id: &str,
        _external_session_id: Option<&str>,
        _session_name: Option<&str>,
        prompt: &str,
    ) -> ProgramSpec {
        ProgramSpec::new("codex")
            .args(["-C", &repo_dir.to_string_lossy(), prompt])
            .cwd(repo_dir)
            .timeout(None)
            .env("RIPOSTE_AGENT", "codex")
            .env("RIPOSTE_SESSION_ID", local_session_id)
    }

    fn build_background_launch_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        _repo_dir: &Path,
        _local_session_id: &str,
        _external_session_id: &str,
        _session_name: Option<&str>,
        _prompt: &str,
    ) -> Option<ProgramSpec> {
        None
    }

    fn build_attach_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        repo_dir: Option<&Path>,
        external_session_id: &str,
    ) -> Option<ProgramSpec> {
        let mut spec = ProgramSpec::new("codex")
            .args(["resume", external_session_id])
            .timeout(None);
        if let Some(dir) = repo_dir {
            spec = spec.cwd(dir);
        }
        Some(spec)
    }

    fn build_stop_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        _external_session_id: &str,
    ) -> Option<ProgramSpec> {
        None
    }

    fn build_status_json_spec(&self, _cwd: Option<&Path>) -> Option<ProgramSpec> {
        None
    }

    fn parse_status_json(&self, _stdout: &str) -> Vec<NativeAgentStatus> {
        Vec::new()
    }

    fn build_print_report_spec(
        &self,
        _empty_temp_cwd: &Path,
        _prompt: &str,
    ) -> Option<ProgramSpec> {
        // Spike #8: `codex exec -s read-only` retains read-only tools; deterministic facts-only fallback.
        None
    }

    fn check_auth<'a>(&'a self, runner: &'a dyn ProgramRunner) -> BoxFuture<'a, AuthCheckResult> {
        Box::pin(async move {
            let spec = ProgramSpec::new("codex")
                .args(["login", "status"])
                .timeout(Some(PROBE_COMMAND_TIMEOUT));
            match runner.run(&spec).await {
                Ok(output) => {
                    let stdout = clean_single_line(&output.stdout_lossy());
                    let stderr = clean_single_line(&output.stderr_lossy());
                    let combined = format!("{stdout} {stderr}").to_ascii_lowercase();
                    if output.success() && !combined.contains("not logged in") {
                        AuthCheckResult::SignedIn {
                            detail: (!stdout.is_empty()).then_some(stdout),
                        }
                    } else if combined.contains("unrecognized") || combined.contains("unknown") {
                        AuthCheckResult::Unknown {
                            reason: "codex login status unavailable".to_owned(),
                        }
                    } else {
                        AuthCheckResult::NotSignedIn {
                            reason: first_non_empty(&stderr, &stdout, "Codex sign-in required"),
                        }
                    }
                }
                Err(err) => AuthCheckResult::Unknown {
                    reason: clean_single_line(&err.to_string()),
                },
            }
        })
    }
}

// --- Grok Build adapter ---

/// Verified adapter for Grok Build (`grok`).
#[derive(Debug, Default, Clone, Copy)]
pub struct GrokAdapter;

impl GrokAdapter {
    /// Builds `grok persist list` when `tmux` is present on `PATH`.
    pub fn build_persist_list_spec(env: &dyn AgentEnvProbe) -> Option<ProgramSpec> {
        env.has_binary_on_path("tmux").then(|| {
            ProgramSpec::new("grok")
                .args(["persist", "list"])
                .timeout(Some(PROBE_COMMAND_TIMEOUT))
        })
    }

    /// Builds `grok inspect --json` used for health/doctor diagnostics.
    pub fn build_inspect_spec(cwd: Option<&Path>) -> ProgramSpec {
        let mut spec = ProgramSpec::new("grok")
            .args(["inspect", "--json"])
            .timeout(Some(PROBE_COMMAND_TIMEOUT));
        if let Some(dir) = cwd {
            spec = spec.cwd(dir);
        }
        spec
    }
}

impl AgentAdapter for GrokAdapter {
    fn provider(&self) -> AgentProvider {
        AgentProvider::Grok
    }

    fn capabilities(&self, env: &dyn AgentEnvProbe) -> AgentCapabilities {
        AgentCapabilities {
            has_native_status_json: false,
            has_native_background: env.has_binary_on_path("tmux"),
            supports_session_id_flag: true,
            supports_print_report: false,
        }
    }

    fn build_interactive_launch_spec(
        &self,
        repo_dir: &Path,
        local_session_id: &str,
        external_session_id: Option<&str>,
        _session_name: Option<&str>,
        prompt: &str,
    ) -> ProgramSpec {
        let mut spec = ProgramSpec::new("grok")
            .cwd(repo_dir)
            .timeout(None)
            .env("RIPOSTE_AGENT", "grok")
            .env("RIPOSTE_SESSION_ID", local_session_id);
        if let Some(uuid) = external_session_id {
            spec = spec.args(["--session-id", uuid]);
        }
        spec.args(["--cwd", &repo_dir.to_string_lossy(), prompt])
    }

    fn build_background_launch_spec(
        &self,
        _env: &dyn AgentEnvProbe,
        _repo_dir: &Path,
        _local_session_id: &str,
        _external_session_id: &str,
        _session_name: Option<&str>,
        _prompt: &str,
    ) -> Option<ProgramSpec> {
        // `grok persist` provides `list|attach|stop` (no `start` subcommand); non-Rex launches use
        // interactive handoff while attach/stop use `grok persist` when `tmux` is present.
        None
    }

    fn build_attach_spec(
        &self,
        env: &dyn AgentEnvProbe,
        repo_dir: Option<&Path>,
        external_session_id: &str,
    ) -> Option<ProgramSpec> {
        let mut spec = if env.has_binary_on_path("tmux") {
            ProgramSpec::new("grok").args(["persist", "attach", external_session_id])
        } else {
            ProgramSpec::new("grok").args(["--resume", external_session_id])
        }
        .timeout(None);
        if let Some(dir) = repo_dir {
            spec = spec.cwd(dir);
        }
        Some(spec)
    }

    fn build_stop_spec(
        &self,
        env: &dyn AgentEnvProbe,
        external_session_id: &str,
    ) -> Option<ProgramSpec> {
        env.has_binary_on_path("tmux").then(|| {
            ProgramSpec::new("grok")
                .args(["persist", "stop", external_session_id])
                .timeout(Some(PROBE_COMMAND_TIMEOUT))
        })
    }

    fn build_status_json_spec(&self, _cwd: Option<&Path>) -> Option<ProgramSpec> {
        None
    }

    fn parse_status_json(&self, _stdout: &str) -> Vec<NativeAgentStatus> {
        Vec::new()
    }

    fn build_print_report_spec(
        &self,
        _empty_temp_cwd: &Path,
        _prompt: &str,
    ) -> Option<ProgramSpec> {
        // Spike #8: `--tools ""` and `--tools none` leave built-in tools enabled; deterministic facts-only fallback.
        None
    }

    fn check_auth<'a>(&'a self, runner: &'a dyn ProgramRunner) -> BoxFuture<'a, AuthCheckResult> {
        Box::pin(async move {
            let spec = ProgramSpec::new("grok")
                .args(["whoami", "--format", "json"])
                .timeout(Some(PROBE_COMMAND_TIMEOUT));
            match runner.run(&spec).await {
                Ok(output) => {
                    let stdout = output.stdout_lossy();
                    let stderr = clean_single_line(&output.stderr_lossy());
                    if output.success() {
                        if let Ok(json) = serde_json::from_str::<Value>(&stdout) {
                            let explicitly_false = json
                                .get("authenticated")
                                .and_then(Value::as_bool)
                                .is_some_and(|b| !b)
                                || json
                                    .get("logged_in")
                                    .and_then(Value::as_bool)
                                    .is_some_and(|b| !b)
                                || json
                                    .get("loggedIn")
                                    .and_then(Value::as_bool)
                                    .is_some_and(|b| !b);
                            if explicitly_false {
                                return AuthCheckResult::NotSignedIn {
                                    reason: "not signed in to Grok".to_owned(),
                                };
                            }
                            let detail = json
                                .get("email")
                                .or_else(|| json.get("username"))
                                .or_else(|| json.get("account"))
                                .and_then(Value::as_str)
                                .map(clean_single_line)
                                .filter(|s| !s.is_empty());
                            return AuthCheckResult::SignedIn { detail };
                        }
                        let clean_out = clean_single_line(&stdout);
                        if clean_out.to_ascii_lowercase().contains("not logged in") {
                            return AuthCheckResult::NotSignedIn { reason: clean_out };
                        }
                        return AuthCheckResult::SignedIn {
                            detail: (!clean_out.is_empty()).then_some(clean_out),
                        };
                    }
                    AuthCheckResult::NotSignedIn {
                        reason: first_non_empty(
                            &stderr,
                            &clean_single_line(&stdout),
                            "Grok sign-in required",
                        ),
                    }
                }
                Err(err) => AuthCheckResult::Unknown {
                    reason: clean_single_line(&err.to_string()),
                },
            }
        })
    }
}

fn first_non_empty(primary: &str, secondary: &str, fallback: &str) -> String {
    if !primary.is_empty() {
        primary.to_owned()
    } else if !secondary.is_empty() {
        secondary.to_owned()
    } else {
        fallback.to_owned()
    }
}

// ---------------------------------------------------------------------------
// Next-launch resolution, readiness probing, and repo folder diagnostics (#19)
// ---------------------------------------------------------------------------

/// Configuration level that chose a provider for the next workflow launch (`#19` picker handoff).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderSource {
    /// Explicit CLI `--agent` flag or dashboard agent picker override.
    Picker,
    /// Repository-level `[[repo]].agent` override (carries `owner/repo`).
    Repo(String),
    /// Team-level `[[team]].agent` override (carries team key).
    Team(String),
    /// Global `[agent].default` setting.
    Default,
}

impl fmt::Display for ProviderSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Picker => f.write_str("picker"),
            Self::Repo(slug) => write!(f, "repo {}", clean_single_line(slug)),
            Self::Team(key) => write!(f, "team {}", clean_single_line(key)),
            Self::Default => f.write_str("default"),
        }
    }
}

/// Independent next-launch provider and finish-mode resolution for a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchResolution {
    /// Highest-precedence winning provider.
    pub provider: AgentProvider,
    /// Source that selected `provider`.
    pub winning_source: ProviderSource,
    /// Lower-precedence configured fallbacks in strict precedence order.
    pub fallbacks: Vec<(AgentProvider, ProviderSource)>,
    /// Effective finish mode (`Hold` or `Auto`) from team defaults (or explicit override).
    pub effective_finish: FinishMode,
}

impl LaunchResolution {
    /// Returns a copy with an explicit finish-mode override applied (for example `--auto`).
    #[must_use]
    pub const fn with_finish_override(mut self, finish: Option<FinishMode>) -> Self {
        if let Some(mode) = finish {
            self.effective_finish = mode;
        }
        self
    }

    /// Formats the `Next launch` line shown in the Agent Picker (`docs/design.md`).
    pub fn format_next_launch(&self) -> String {
        format!(
            "{} \u{00B7} {}",
            self.provider.display_name(),
            self.winning_source
        )
    }

    /// Formats the `Fallback` chain shown in the Agent Picker (`docs/design.md`).
    pub fn format_fallbacks(&self) -> Option<String> {
        if self.fallbacks.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .fallbacks
            .iter()
            .map(|(provider, source)| format!("{} \u{00B7} {source}", provider.display_name()))
            .collect();
        Some(parts.join(" \u{2192} "))
    }
}

/// Resolves the coding agent provider, winning source, ordered fallback chain, and effective finish
/// mode for a pull request independently of any active session.
///
/// Precedence: `picker_override` -> `[[repo]].agent` -> `[[team]].agent` -> `[agent].default`.
pub fn resolve_next_launch(
    config: &Config,
    pr_key: &PrKey,
    team_key: Option<&str>,
    picker_override: Option<AgentProvider>,
) -> LaunchResolution {
    let resolved_team = team_key.and_then(|k| config.team_by_key(k)).or_else(|| {
        let slug = pr_key.repo_slug();
        config
            .teams
            .iter()
            .find(|t| t.repos.iter().any(|r| r.eq_ignore_ascii_case(&slug)))
    });

    let mut chain: Vec<(AgentProvider, ProviderSource)> = Vec::with_capacity(4);
    if let Some(provider) = picker_override {
        chain.push((provider, ProviderSource::Picker));
    }
    if let Some(repo) = config.repo_for(pr_key)
        && let Some(provider) = repo.agent
    {
        chain.push((provider, ProviderSource::Repo(repo.name.clone())));
    }
    if let Some(team) = resolved_team
        && let Some(provider) = team.agent
    {
        chain.push((provider, ProviderSource::Team(team.key.clone())));
    }
    chain.push((config.agent.default, ProviderSource::Default));

    let mut iter = chain.into_iter();
    let (provider, winning_source) = iter
        .next()
        .unwrap_or((config.agent.default, ProviderSource::Default));
    let fallbacks = iter.collect();
    let effective_finish = resolved_team.map_or(FinishMode::Hold, |t| t.finish);

    LaunchResolution {
        provider,
        winning_source,
        fallbacks,
        effective_finish,
    }
}

/// Readiness state of a single coding agent provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderReadinessState {
    /// Binary present, signed in, and embedded skills aligned.
    Ready,
    /// Executable binary not found on `PATH`.
    MissingBinary,
    /// Binary present but CLI reports user is not signed in.
    NotSignedIn,
    /// Authentication status probe failed or returned an inconclusive error.
    AuthCheckFailed {
        /// Sanitized diagnostic from the auth probe.
        detail: String,
    },
    /// One or more installed Riposte skills have a different version from the running binary.
    SkillsMismatch {
        /// Installed skill version detected on disk.
        installed_version: String,
        /// Expected version matching this Riposte binary.
        expected_version: String,
    },
    /// Required Riposte workflow skills are not yet installed for this provider.
    SkillsMissing,
    /// Skill status inspection failed (for example corrupted manifest, missing HOME, or unsafe symlink).
    SkillsCheckFailed {
        /// Sanitized diagnostic from skill inspection.
        detail: String,
    },
}

/// Returns the interactive sign-in command recommended for `provider`.
pub const fn provider_login_command(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::Claude => "claude login",
        AgentProvider::Antigravity => "agy login",
        AgentProvider::Codex => "codex login",
        AgentProvider::Grok => "grok login",
    }
}

/// Readiness diagnostic for one provider surfaced in the Agent Picker, `start`, and `doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderReadiness {
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Binary name expected on `PATH`.
    pub binary: String,
    /// Verified capabilities under the current environment.
    pub capabilities: AgentCapabilities,
    /// Readiness state.
    pub state: ProviderReadinessState,
    /// Concise human-readable status label (`Ready`, `Missing grok`, `Sign in`, etc.).
    pub reason: String,
    /// Actionable remediation sentence (`Install codex on PATH or pick another agent`, etc.).
    pub remedy: String,
}

impl ProviderReadiness {
    /// Returns `true` only when this provider is ready to launch.
    pub const fn is_ready(&self) -> bool {
        matches!(self.state, ProviderReadinessState::Ready)
    }
}

/// Probes a single provider's binary, authentication status, and skill installation readiness.
pub async fn probe_provider(
    provider: AgentProvider,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    installed_skills_status: Option<&ProviderSkillSummary>,
) -> ProviderReadiness {
    let adapter = adapter_for(provider);
    let binary = adapter.binary().to_owned();
    let capabilities = adapter.capabilities(env);
    let name = provider.display_name();

    if !env.has_binary_on_path(&binary) {
        return ProviderReadiness {
            provider,
            binary: binary.clone(),
            capabilities,
            state: ProviderReadinessState::MissingBinary,
            reason: format!("Missing {binary}"),
            remedy: format!("Install {binary} on PATH or pick another agent"),
        };
    }

    let login_cmd = provider_login_command(provider);
    match adapter.check_auth(runner).await {
        AuthCheckResult::SignedIn { .. } => {}
        AuthCheckResult::NotSignedIn { .. } => {
            return ProviderReadiness {
                provider,
                binary,
                capabilities,
                state: ProviderReadinessState::NotSignedIn,
                reason: "Sign in".to_owned(),
                remedy: format!("Run `{login_cmd}` to sign in to {name}, then retry"),
            };
        }
        AuthCheckResult::Unknown { reason } => {
            let clean_reason = clean_single_line(&reason);
            return ProviderReadiness {
                provider,
                binary,
                capabilities,
                state: ProviderReadinessState::AuthCheckFailed {
                    detail: clean_reason.clone(),
                },
                reason: format!("Auth check failed ({clean_reason})"),
                remedy: format!("Verify {name} sign-in with `{login_cmd}`, then retry"),
            };
        }
    }

    let owned_summary = if installed_skills_status.is_some() {
        None
    } else {
        let assets = load_embedded_skills();
        match inspect_provider_skills(&env.skill_env(), provider, &assets) {
            Ok(summary) => Some(summary),
            Err(err) => {
                let detail = clean_single_line(&err.to_string());
                return ProviderReadiness {
                    provider,
                    binary,
                    capabilities,
                    state: ProviderReadinessState::SkillsCheckFailed { detail },
                    reason: "Skills check failed".to_owned(),
                    remedy: format!(
                        "Run `riposte skills status --agent {}` to inspect skill errors",
                        provider.id()
                    ),
                };
            }
        }
    };
    let skill_summary = installed_skills_status.or(owned_summary.as_ref());

    if let Some(summary) = skill_summary {
        if let Some((installed_version, expected_version)) = summary.version_mismatch() {
            return ProviderReadiness {
                provider,
                binary,
                capabilities,
                state: ProviderReadinessState::SkillsMismatch {
                    installed_version: installed_version.clone(),
                    expected_version: expected_version.clone(),
                },
                reason: format!("Skills {installed_version} != {expected_version}"),
                remedy: format!("Run `riposte skills install --agent {}`", provider.id()),
            };
        }
        if summary.has_missing_skills() {
            return ProviderReadiness {
                provider,
                binary,
                capabilities,
                state: ProviderReadinessState::SkillsMissing,
                reason: "Missing skills".to_owned(),
                remedy: format!("Run `riposte skills install --agent {}`", provider.id()),
            };
        }
    }

    ProviderReadiness {
        provider,
        binary,
        capabilities,
        state: ProviderReadinessState::Ready,
        reason: "Ready".to_owned(),
        remedy: String::new(),
    }
}

/// Probes all four coding agent providers in canonical picker order (`Claude`, `Antigravity`,
/// `Codex`, `Grok`). Never silently skips an unavailable provider.
pub async fn probe_all_providers(
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    installed_skills_status: Option<&[ProviderSkillSummary]>,
) -> [ProviderReadiness; 4] {
    let find_summary = |provider: AgentProvider| {
        installed_skills_status.and_then(|list| list.iter().find(|s| s.provider == provider))
    };

    let results = tokio::join!(
        probe_provider(
            AgentProvider::Claude,
            runner,
            env,
            find_summary(AgentProvider::Claude)
        ),
        probe_provider(
            AgentProvider::Antigravity,
            runner,
            env,
            find_summary(AgentProvider::Antigravity)
        ),
        probe_provider(
            AgentProvider::Codex,
            runner,
            env,
            find_summary(AgentProvider::Codex)
        ),
        probe_provider(
            AgentProvider::Grok,
            runner,
            env,
            find_summary(AgentProvider::Grok)
        ),
    );

    results.into()
}

/// Repository mapping and local clone folder diagnostic (`#19` handoff).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RepoFolderDiagnostic {
    /// Repository is mapped in `config.toml` and its local directory exists.
    Mapped {
        /// Repository `owner/repo` slug.
        repo_slug: String,
        /// Expanded local clone path.
        folder: PathBuf,
        /// Configured or default Rex session name.
        rex_session: String,
    },
    /// No `[[repo]]` entry exists for this pull request's repository.
    MissingRepoMapping {
        /// Repository `owner/repo` slug.
        repo_slug: String,
    },
    /// A `[[repo]]` entry exists, but the local directory does not exist on disk.
    MissingFolder {
        /// Repository `owner/repo` slug.
        repo_slug: String,
        /// Expanded missing local path.
        folder: PathBuf,
    },
}

impl RepoFolderDiagnostic {
    /// Plain-English remediation sentence when the repository cannot be launched locally.
    pub fn remedy(&self) -> Option<String> {
        match self {
            Self::Mapped { .. } => None,
            Self::MissingRepoMapping { repo_slug } => Some(format!(
                "No folder for {}. Add a [[repo]] entry or run riposte setup.",
                clean_single_line(repo_slug)
            )),
            Self::MissingFolder { repo_slug, folder } => Some(format!(
                "No folder for {}: {} does not exist. Update [[repo]] or run riposte setup.",
                clean_single_line(repo_slug),
                clean_single_line(&folder.to_string_lossy())
            )),
        }
    }
}

/// Diagnoses whether `pr_key`'s repository is mapped in `config` and exists locally under `env`.
pub fn diagnose_repo_folder(
    config: &Config,
    pr_key: &PrKey,
    env: &dyn AgentEnvProbe,
) -> RepoFolderDiagnostic {
    let repo_slug = pr_key.repo_slug();
    let Some(repo_cfg) = config.repo_for(pr_key) else {
        return RepoFolderDiagnostic::MissingRepoMapping { repo_slug };
    };
    let home = env.home_dir();
    let expanded = expand_tilde(&repo_cfg.folder, home.as_deref());
    if !env.is_dir(&expanded) {
        return RepoFolderDiagnostic::MissingFolder {
            repo_slug,
            folder: expanded,
        };
    }
    RepoFolderDiagnostic::Mapped {
        repo_slug,
        folder: expanded,
        rex_session: repo_cfg.rex_session.clone(),
    }
}

// ---------------------------------------------------------------------------
// Rex session helpers (used by both agent launch/focus and setup discovery)
// ---------------------------------------------------------------------------

/// Summary of an existing Rex session discovered via `rex ls --json` / `rex ls`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RexSessionInfo {
    /// Rex session identifier (`session_id`).
    pub id: String,
    /// Human-readable Rex session name / label.
    pub name: String,
}

/// Lists existing Rex sessions through `rex ls --json`, falling back cleanly to plain `rex ls`
/// lines if the JSON schema differs.
///
/// # Errors
/// Returns [`AgentError::Program`] if spawning `rex` fails.
pub async fn list_rex_sessions(
    runner: &dyn ProgramRunner,
    rex_binary: &str,
) -> Result<Vec<RexSessionInfo>, AgentError> {
    let json_spec = ProgramSpec::new(rex_binary)
        .args(["ls", "--json"])
        .timeout(Some(PROBE_COMMAND_TIMEOUT));
    let output = runner.run(&json_spec).await?;
    if output.success() {
        let stdout = output.stdout_lossy();
        if let Some(parsed) = parse_rex_sessions_json(&stdout) {
            return Ok(parsed);
        }
        return Ok(parse_rex_sessions_text(&stdout));
    }

    let plain_spec = ProgramSpec::new(rex_binary)
        .arg("ls")
        .timeout(Some(PROBE_COMMAND_TIMEOUT));
    let plain_out = runner.run(&plain_spec).await?;
    if plain_out.success() {
        return Ok(parse_rex_sessions_text(&plain_out.stdout_lossy()));
    }
    Ok(Vec::new())
}

fn parse_rex_sessions_json(stdout: &str) -> Option<Vec<RexSessionInfo>> {
    let val: Value = serde_json::from_str(stdout).ok()?;
    let arr = val
        .as_array()
        .or_else(|| val.get("sessions").and_then(Value::as_array))?;
    let mut out = Vec::new();
    for item in arr {
        let id = item
            .get("id")
            .or_else(|| item.get("session_id"))
            .and_then(Value::as_str)
            .map(clean_single_line)
            .filter(|s| !s.is_empty());
        let name = item
            .get("name")
            .or_else(|| item.get("label"))
            .and_then(Value::as_str)
            .map(clean_single_line)
            .filter(|s| !s.is_empty());
        match (id, name) {
            (Some(id), Some(name)) => out.push(RexSessionInfo { id, name }),
            (Some(id), None) => out.push(RexSessionInfo {
                name: id.clone(),
                id,
            }),
            (None, Some(name)) => out.push(RexSessionInfo {
                id: name.clone(),
                name,
            }),
            (None, None) => {}
        }
    }
    Some(out)
}

fn parse_rex_sessions_text(stdout: &str) -> Vec<RexSessionInfo> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let cleaned = clean_single_line(line);
        if cleaned.is_empty()
            || cleaned.starts_with("ID ")
            || cleaned.starts_with("SESSION")
            || cleaned.starts_with("---")
        {
            continue;
        }
        let mut parts = cleaned.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        let name = parts.next().unwrap_or(first);
        out.push(RexSessionInfo {
            id: first.to_owned(),
            name: name.to_owned(),
        });
    }
    out
}

fn parse_rex_id_field(stdout: &str, keys: &[&str]) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(found) = extract_rex_id_from_value(&val, keys) {
            return Some(found);
        }
        if let Some(block) = val.get("block")
            && let Some(found) = extract_rex_id_from_value(block, keys)
        {
            return Some(found);
        }
        // Valid JSON without any populated target ID field MUST return None rather than falling
        // through to literal line matching (which would treat `{}` or `{"block_id":null}` as an ID).
        return None;
    }
    trimmed
        .lines()
        .map(clean_single_line)
        .find(|line| is_valid_rex_id_token(line))
}

fn extract_rex_id_from_value(val: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        let Some(field) = val.get(*key) else {
            continue;
        };
        if let Some(found) = field
            .as_str()
            .map(clean_single_line)
            .filter(|s| is_valid_rex_id_token(s))
        {
            return Some(found);
        }
        if let Some(items) = field.as_array()
            && let Some(found) = items.iter().find_map(|item| {
                item.as_str()
                    .map(clean_single_line)
                    .filter(|s| is_valid_rex_id_token(s))
            })
        {
            return Some(found);
        }
    }
    None
}

fn is_valid_rex_id_token(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && !matches!(token, "null" | "true" | "false")
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RexBlockLocation {
    session: String,
    window: Option<String>,
    block: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RexBlockEntry {
    block: String,
    window: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RexBlockLookup {
    /// Block found on the live Rex server with its owning session and optional window.
    Resolved {
        location: RexBlockLocation,
        /// Human-readable Rex session label when already known.
        session_label: Option<String>,
    },
    /// Server returned valid block listings for every session and the block was in none of them.
    NotFound,
    /// Metadata lookup was unavailable or unparsable; keep optional name-matched fallback.
    Unknown { fallback_session_id: Option<String> },
}

fn rex_block_id_matches(candidate: &str, requested: &str) -> bool {
    candidate == requested || (!requested.contains(':') && candidate.ends_with(requested))
}

fn parse_rex_whoami_location(stdout: &str, requested_block_id: &str) -> Option<RexBlockLocation> {
    let val: Value = serde_json::from_str(stdout.trim()).ok()?;
    let session = val
        .get("session_id")
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| is_valid_rex_id_token(s))?;
    let window = val
        .get("window_id")
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| is_valid_rex_id_token(s));
    let block = if let Some(returned) = val
        .get("block_id")
        .and_then(Value::as_str)
        .map(clean_single_line)
        .filter(|s| is_valid_rex_id_token(s))
    {
        // Reject responses belonging to a different block (e.g. an inherited parent `REX_BLOCK`).
        if !rex_block_id_matches(&returned, requested_block_id) {
            return None;
        }
        returned
    } else {
        requested_block_id.to_owned()
    };
    Some(RexBlockLocation {
        session,
        window,
        block,
    })
}

fn parse_rex_blocks_json(stdout: &str) -> Option<Vec<RexBlockEntry>> {
    let val: Value = serde_json::from_str(stdout.trim()).ok()?;
    let arr = if let Some(items) = val.as_array() {
        items
    } else {
        let field = val.get("blocks")?;
        if field.is_null() {
            return Some(Vec::new());
        }
        field.as_array()?
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(block) = item
            .get("block_id")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(clean_single_line)
            .filter(|s| is_valid_rex_id_token(s))
        else {
            continue;
        };
        let window = item
            .get("window_id")
            .and_then(Value::as_str)
            .map(clean_single_line)
            .filter(|s| is_valid_rex_id_token(s));
        out.push(RexBlockEntry { block, window });
    }
    Some(out)
}

fn order_rex_sessions<'a>(
    sessions: &'a [RexSessionInfo],
    preferred_session_name: Option<&str>,
) -> Vec<&'a RexSessionInfo> {
    let Some(preferred) = preferred_session_name else {
        return sessions.iter().collect();
    };
    let is_preferred =
        |s: &&RexSessionInfo| s.name.eq_ignore_ascii_case(preferred) || s.id == preferred;
    sessions
        .iter()
        .filter(is_preferred)
        .chain(sessions.iter().filter(|s| !is_preferred(s)))
        .collect()
}

/// Probes a complete inventory of every live Rex block ID across all Rex sessions.
///
/// Returns `Some(block_ids)` ONLY when `rex ls --json` AND every per-session
/// `rex block ls -s <sid> --json` succeed and parse cleanly. Any failure, timeout, or malformed
/// JSON returns `None` so callers NEVER infer disappearance from an incomplete probe.
pub async fn probe_rex_live_blocks(
    runner: &dyn ProgramRunner,
    rex_binary: &str,
) -> Option<BTreeSet<String>> {
    let ls_spec = ProgramSpec::new(rex_binary)
        .args(["ls", "--json"])
        .env_remove("REX_BLOCK")
        .timeout(Some(PROBE_COMMAND_TIMEOUT));
    let ls_out = runner.run(&ls_spec).await.ok()?;
    if !ls_out.success() {
        return None;
    }
    let sessions = parse_rex_sessions_json(&ls_out.stdout_lossy())?;

    let mut live_blocks = BTreeSet::new();
    for session in sessions {
        let block_spec = ProgramSpec::new(rex_binary)
            .args(["block", "ls", "-s", session.id.as_str(), "--json"])
            .env_remove("REX_BLOCK")
            .timeout(Some(PROBE_COMMAND_TIMEOUT));
        let block_out = runner.run(&block_spec).await.ok()?;
        if !block_out.success() {
            return None;
        }
        let entries = parse_rex_blocks_json(&block_out.stdout_lossy())?;
        for entry in entries {
            live_blocks.insert(entry.block);
        }
    }
    Some(live_blocks)
}

/// Probes Claude Code's structured native session status (`claude agents --json --all`).
///
/// Returns `None` on exec error, timeout, non-zero exit, or unparsable JSON so callers never
/// confuse a failed probe with an empty session list.
pub async fn probe_claude_native_status(
    runner: &dyn ProgramRunner,
    cwd: Option<&Path>,
) -> Option<Vec<NativeAgentStatus>> {
    let adapter = ClaudeAdapter;
    let spec = adapter.build_status_json_spec(cwd)?;
    let out = runner.run(&spec).await.ok()?;
    if !out.success() {
        return None;
    }
    adapter.parse_status_json_strict(&out.stdout_lossy())
}

async fn resolve_rex_block_location(
    runner: &dyn ProgramRunner,
    rex_bin: &str,
    block_id: &str,
    preferred_session_name: Option<&str>,
) -> RexBlockLookup {
    // 1. Fast path: overriding `REX_BLOCK` for `rex whoami --json` asks the Rex server for the
    //    exact owning `session_id` and `window_id` across all sessions in one local RPC.
    let whoami_spec = ProgramSpec::new(rex_bin)
        .args(["whoami", "--json"])
        .env("REX_BLOCK", block_id)
        .timeout(Some(PROBE_COMMAND_TIMEOUT));
    if let Ok(out) = runner.run(&whoami_spec).await
        && out.success()
        && let Some(location) = parse_rex_whoami_location(&out.stdout_lossy(), block_id)
    {
        return RexBlockLookup::Resolved {
            location,
            session_label: None,
        };
    }

    // 2. Fallback: inspect sessions via `rex ls --json` and `rex block ls -s <id> --json`,
    //    probing the configured session first.
    let Ok(rex_sessions) = list_rex_sessions(runner, rex_bin).await else {
        return RexBlockLookup::Unknown {
            fallback_session_id: None,
        };
    };
    if rex_sessions.is_empty() {
        return RexBlockLookup::Unknown {
            fallback_session_id: None,
        };
    }

    let fallback_session_id = preferred_session_name.and_then(|preferred| {
        rex_sessions
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(preferred) || s.id == preferred)
            .map(|s| s.id.clone())
    });

    let mut all_parsed = true;
    let mut suffix_matches: Vec<(RexBlockLocation, String)> = Vec::new();
    for sess in order_rex_sessions(&rex_sessions, preferred_session_name) {
        let blocks_spec = ProgramSpec::new(rex_bin)
            .args(["block", "ls", "-s", &sess.id, "--json"])
            .env_remove("REX_BLOCK")
            .timeout(Some(PROBE_COMMAND_TIMEOUT));
        let Some(blocks) = runner
            .run(&blocks_spec)
            .await
            .ok()
            .filter(crate::program::ProgramOutput::success)
            .and_then(|out| parse_rex_blocks_json(&out.stdout_lossy()))
        else {
            all_parsed = false;
            continue;
        };
        if let Some(exact) = blocks.iter().find(|b| b.block == block_id) {
            return RexBlockLookup::Resolved {
                location: RexBlockLocation {
                    session: sess.id.clone(),
                    window: exact.window.clone(),
                    block: exact.block.clone(),
                },
                session_label: Some(sess.name.clone()),
            };
        }
        if !block_id.contains(':') {
            for b in blocks {
                if b.block.ends_with(block_id) {
                    suffix_matches.push((
                        RexBlockLocation {
                            session: sess.id.clone(),
                            window: b.window,
                            block: b.block,
                        },
                        sess.name.clone(),
                    ));
                }
            }
        }
    }

    if suffix_matches.len() == 1
        && let Some((location, label)) = suffix_matches.into_iter().next()
    {
        return RexBlockLookup::Resolved {
            location,
            session_label: Some(label),
        };
    }

    if all_parsed {
        RexBlockLookup::NotFound
    } else {
        RexBlockLookup::Unknown {
            fallback_session_id,
        }
    }
}

async fn resolve_rex_session_display_name(
    runner: &dyn ProgramRunner,
    rex_bin: &str,
    session_id: Option<&str>,
    resolved_label: Option<&str>,
    fallback_name: &str,
) -> String {
    if let Some(label) = resolved_label
        && !label.is_empty()
    {
        return label.to_owned();
    }
    if let Some(sid) = session_id
        && let Ok(sessions) = list_rex_sessions(runner, rex_bin).await
        && let Some(found) = sessions.iter().find(|s| s.id == sid)
        && !found.name.is_empty()
    {
        return found.name.clone();
    }
    fallback_name.to_owned()
}

async fn run_rex_session_select(
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    rex_bin: &str,
    session_id: &str,
    window_id: Option<&str>,
) -> bool {
    let build_spec = |wid: Option<&str>| {
        let mut args: Vec<String> = Vec::new();
        if let Some(client) = env
            .env_var("REX_CLIENT")
            .map(|c| clean_single_line(&c))
            .filter(|c| !c.is_empty())
        {
            args.push("-C".to_owned());
            args.push(client);
        }
        args.push("do".to_owned());
        args.push("session.select".to_owned());
        args.push(format!("session_id={session_id}"));
        if let Some(w) = wid {
            args.push(format!("window_id={w}"));
        }
        ProgramSpec::new(rex_bin)
            .args(args)
            .env_remove("REX_BLOCK")
            .timeout(Some(PROBE_COMMAND_TIMEOUT))
    };

    let primary = build_spec(window_id);
    match runner.run(&primary).await {
        Ok(out) if out.success() => true,
        Ok(out) => {
            // Compatibility fallback: if an older Rex client rejects `window_id` specifically,
            // retry once with `session_id` alone (after `rex focus -s` has already moved the
            // session's active window on the server).
            if window_id.is_some() {
                let err_text =
                    format!("{} {}", out.stderr_lossy(), out.stdout_lossy()).to_ascii_lowercase();
                if err_text.contains("window_id") {
                    let retry = build_spec(None);
                    return runner.run(&retry).await.is_ok_and(|r| r.success());
                }
            }
            false
        }
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Session lifecycle: start, list, focus/attach, stop
// ---------------------------------------------------------------------------

/// Typed error returned by multi-agent session operations.
#[derive(Debug, Error)]
pub enum AgentError {
    /// Requested workflow is not permitted on this pull request (for example `defend` on teammate PR).
    #[error("{0}")]
    IneligibleWorkflow(String),
    /// Winning provider failed pre-launch readiness check (missing binary, not signed in, skills).
    #[error("{}: {}", readiness.reason, readiness.remedy)]
    ProviderNotReady {
        /// Full provider readiness diagnostic.
        readiness: Box<ProviderReadiness>,
    },
    /// Repository has no local mapping or folder does not exist.
    #[error("{remedy}")]
    RepoUnavailable {
        /// Structured repo/folder diagnostic.
        diagnostic: RepoFolderDiagnostic,
        /// Exact plain-English remedy.
        remedy: String,
    },
    /// No active linked session exists for the requested pull request.
    #[error("No active session for {}.", pr_key.slug())]
    NoActiveSession {
        /// Target pull request.
        pr_key: PrKey,
    },
    /// Targeted local session identifier is stale, already stopped, or belongs to a different PR.
    #[error("{0}")]
    SessionStaleOrEnded(String),
    /// External program failed to spawn or exited unexpectedly.
    #[error(transparent)]
    Program(#[from] ProgramError),
    /// Local SQLite store error.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// Rex or provider launch command exited non-zero.
    #[error("{0}")]
    LaunchFailed(String),
    /// External provider or Rex stop command failed; SQLite session remains active for retry.
    #[error("{0}")]
    StopFailed(String),
}

/// Stable identity targeting a specific linked session for attach or stop (`#19` invariant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTarget {
    /// Stable local session identifier stored in SQLite.
    pub session_id: String,
    /// Pull request linked to `session_id`.
    pub pr_key: PrKey,
}

/// Request inputs for [`start_workflow_session`].
#[derive(Debug, Clone)]
pub struct StartSessionRequest {
    /// Pull request to work on.
    pub pr_key: PrKey,
    /// Workflow skill to launch (`attack`, `defend`, or `fleche`).
    pub workflow: WorkflowKind,
    /// Optional explicit provider override (`--agent` or dashboard picker).
    pub picker_override: Option<AgentProvider>,
    /// Optional explicit finish mode override (`--auto` or lowercase/uppercase dashboard key).
    pub finish_override: Option<FinishMode>,
    /// Optional team key already resolved for this pull request.
    pub team_key: Option<String>,
    /// Optional pull request metadata for contextual workflow eligibility validation.
    pub pull_request: Option<PullRequest>,
    /// Optional viewer identity paired with `pull_request` for eligibility validation.
    pub viewer: Option<Viewer>,
    /// Optional pre-probed provider skill summaries (avoids redundant disk reads in tests/TUI).
    pub skills_override: Option<Vec<ProviderSkillSummary>>,
}

/// Outcome of focusing or attaching to an existing linked session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachOutcome {
    /// Focused the session's Rex pane/session cleanly.
    FocusedRex {
        /// Linked session record.
        session: Box<StoredSession>,
        /// Target Rex block or session identifier.
        destination: String,
    },
    /// Caller should suspend any TUI and execute this interactive child [`ProgramSpec`].
    InteractiveHandoff {
        /// Linked session record.
        session: Box<StoredSession>,
        /// Shell-free argv spec to run interactively.
        spec: ProgramSpec,
    },
    /// Direct focusing was unavailable (for example Rex Remote Control disabled); show safe hint.
    FallbackHint {
        /// Linked session record.
        session: Box<StoredSession>,
        /// Sanitized plain-English guidance naming the session or folder.
        hint: String,
    },
}

/// Outcome returned by [`start_workflow_session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartSessionOutcome {
    /// An active session was already linked to this PR; focused/attached instead of duplicating.
    FocusedExisting {
        /// Existing active session.
        session: Box<StoredSession>,
        /// Focus/attach result.
        attach: AttachOutcome,
    },
    /// Launched a new session inside a Rex tab/block.
    StartedInRex {
        /// Newly persisted session record.
        session: Box<StoredSession>,
        /// Target Rex session name.
        rex_session: String,
        /// Created Rex block ID when returned by `rex run --json`.
        block_id: Option<String>,
    },
    /// Launched a new native background session outside Rex (`claude --bg`).
    StartedBackground {
        /// Newly persisted session record.
        session: Box<StoredSession>,
    },
    /// Reserved a new active session and returned a shell-free interactive [`ProgramSpec`] for
    /// handoff.
    ///
    /// Callers MUST invoke [`StoreHandle::release_session_reservation`] if spawning `spec` fails
    /// so no phantom active session blocks retrying `start`.
    InteractiveHandoff {
        /// Newly persisted session record.
        session: Box<StoredSession>,
        /// Interactive child command to execute.
        spec: ProgramSpec,
    },
}

/// Outcome returned by [`stop_session_by_id`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopSessionOutcome {
    /// Stopped session record.
    pub session: StoredSession,
    /// Number of open holds closed as `Gone`.
    pub closed_holds: usize,
    /// Number of open or answered questions settled.
    pub settled_questions: usize,
    /// Optional note if provider/Rex termination emitted a non-fatal warning.
    pub provider_note: Option<String>,
}

/// Rich frontend-agnostic session view model for CLI `sessions`, TUI, and future GUI (`#19`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionViewInfo {
    /// Persisted session record.
    pub session: StoredSession,
    /// Resolved plain-English status sentence.
    pub status_sentence: String,
    /// Whether focusing/attaching is available.
    pub can_attach: bool,
    /// Whether stopping is available (`!session.stopped`).
    pub can_stop: bool,
    /// Host destination label (Rex session/block or native background ID), if known.
    pub host_destination: Option<String>,
    /// Fallback hint when direct focus is unavailable.
    pub fallback_hint: Option<String>,
}

/// Validates contextual workflow eligibility (`defend` on own PR, `attack` on teammate/bot PR,
/// `fleche` on bot PR, never on closed/merged PRs).
///
/// # Errors
/// Returns [`AgentError::IneligibleWorkflow`] with a plain-English explanation when rejected.
pub fn check_workflow_eligibility(
    workflow: WorkflowKind,
    pr: &PullRequest,
    viewer: &Viewer,
    update_bots: &[String],
) -> Result<(), AgentError> {
    if !pr.state.is_active() {
        return Err(AgentError::IneligibleWorkflow(format!(
            "Pull request {} is no longer open.",
            pr.key.slug()
        )));
    }
    let allowed = eligible_workflows(pr, viewer, update_bots);
    if allowed.contains(&workflow) {
        return Ok(());
    }
    let msg = match workflow {
        WorkflowKind::Defend => "Defend is for your own PRs.",
        WorkflowKind::Attack => "Attack is for teammate or bot PRs.",
        WorkflowKind::Fleche => "Fl\u{00E8}che is for bot-authored package updates.",
    };
    Err(AgentError::IneligibleWorkflow(msg.to_owned()))
}

/// Builds the clean, shell-free initial skill invocation prompt for a workflow.
pub fn build_workflow_prompt(workflow: WorkflowKind, pr_key: &PrKey, finish: FinishMode) -> String {
    match finish {
        FinishMode::Hold => format!("/{} {}", workflow.id(), pr_key.slug()),
        FinishMode::Auto => format!("/{} {} --auto", workflow.id(), pr_key.slug()),
    }
}

/// Starts a workflow session for `req.pr_key`, enforcing:
/// 1. At most one active session per PR (focuses/attaches if one already exists).
/// 2. Contextual workflow eligibility when PR metadata is available.
/// 3. Strict next-launch resolution without silently skipping unavailable winners.
/// 4. Local repo mapping and folder existence.
/// 5. Winning provider binary, auth, and skill readiness.
///
/// # Errors
/// Returns [`AgentError`] describing the exact unmet prerequisite or runtime failure.
#[allow(clippy::too_many_lines)]
pub async fn start_workflow_session(
    req: StartSessionRequest,
    config: &Config,
    store: &StoreHandle,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
) -> Result<StartSessionOutcome, AgentError> {
    start_workflow_session_on(req, config, store, runner, env, clock, SessionHost::System).await
}

/// Where a newly reserved interactive workflow should run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionHost {
    /// Prefer Rex and provider background launches when available.
    #[default]
    System,
    /// Hand off an argv vector to the owning desktop PTY.
    Embedded,
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn start_workflow_session_on(
    req: StartSessionRequest,
    config: &Config,
    store: &StoreHandle,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
    host: SessionHost,
) -> Result<StartSessionOutcome, AgentError> {
    // 1. One active session per PR: focus/attach to existing non-stopped session (or reject if a
    //    prior launch is still cancelling so no duplicate spawns during cleanup).
    let existing_sessions = store.load_sessions().await?;
    if let Some(active) = find_active_session_for_pr(&existing_sessions, &req.pr_key) {
        if active.launch_state == SessionLaunchState::Cancelling {
            return Err(AgentError::LaunchFailed(format!(
                "A previous {} session on {} is still cancelling; retry once cleanup completes.",
                active.provider.display_name(),
                active.pr_key.slug(),
            )));
        }
        let target = SessionTarget {
            session_id: active.session_id.clone(),
            pr_key: active.pr_key.clone(),
        };
        let attach =
            focus_or_attach_session_by_id(store, Some(config), &target, runner, env).await?;
        return Ok(StartSessionOutcome::FocusedExisting {
            session: Box::new(active.clone()),
            attach,
        });
    }

    // 2. Enforce contextual workflow eligibility (fail closed — never skip!).
    let pr_meta = match req.pull_request {
        Some(pr) => Some(pr),
        None => store
            .load_snapshot(req.pr_key.clone())
            .await?
            .map(|snap| snap.pr),
    };
    let Some(pr) = pr_meta.as_ref() else {
        return Err(AgentError::IneligibleWorkflow(format!(
            "Cannot verify eligibility for {}: pull request metadata is unavailable.",
            req.pr_key.slug()
        )));
    };
    if !pr.state.is_active() {
        return Err(AgentError::IneligibleWorkflow(format!(
            "Pull request {} is no longer open.",
            pr.key.slug()
        )));
    }
    let clean_viewer = req
        .viewer
        .as_ref()
        .filter(|v| !clean_single_line(&v.login).is_empty());
    match req.workflow {
        WorkflowKind::Attack | WorkflowKind::Defend => {
            let Some(viewer) = clean_viewer else {
                return Err(AgentError::IneligibleWorkflow(format!(
                    "Cannot verify {} eligibility for {}: GitHub viewer identity is unavailable.",
                    req.workflow.id(),
                    pr.key.slug()
                )));
            };
            check_workflow_eligibility(req.workflow, pr, viewer, &config.update_bots)?;
        }
        WorkflowKind::Fleche => {
            if let Some(viewer) = clean_viewer {
                check_workflow_eligibility(req.workflow, pr, viewer, &config.update_bots)?;
            } else if !is_update_bot(&pr.author, &config.update_bots) {
                return Err(AgentError::IneligibleWorkflow(
                    "Fl\u{00E8}che is for bot-authored package updates.".to_owned(),
                ));
            }
        }
    }

    // 3. Resolve provider and effective finish mode (never silently skip unavailable winner).
    // External contributor PRs (and overview-only non-author PRs without trust metadata) clamp
    // default finish mode to Hold even on `finish = "auto"` teams.
    let mut resolution = resolve_next_launch(
        config,
        &req.pr_key,
        req.team_key.as_deref(),
        req.picker_override,
    );
    let empty_viewer = Viewer::new("");
    let clamp_viewer = clean_viewer.unwrap_or(&empty_viewer);
    if should_clamp_default_finish_to_hold(pr, clamp_viewer, &config.update_bots) {
        resolution.effective_finish = FinishMode::Hold;
    }
    let resolution = resolution.with_finish_override(req.finish_override);

    // 4. Verify local repository mapping and folder existence.
    let folder_diag = diagnose_repo_folder(config, &req.pr_key, env);
    let (repo_dir, rex_session) = match folder_diag {
        RepoFolderDiagnostic::Mapped {
            folder,
            rex_session,
            ..
        } => (folder, rex_session),
        other => {
            let remedy = other
                .remedy()
                .unwrap_or_else(|| "Repository folder is unavailable.".to_owned());
            return Err(AgentError::RepoUnavailable {
                diagnostic: other,
                remedy,
            });
        }
    };

    // 5. Verify winning provider readiness (binary, auth, skills).
    let preprobed_skills = req
        .skills_override
        .as_deref()
        .and_then(|list| list.iter().find(|s| s.provider == resolution.provider));
    let readiness = probe_provider(resolution.provider, runner, env, preprobed_skills).await;
    if !readiness.is_ready() {
        return Err(AgentError::ProviderNotReady {
            readiness: Box::new(readiness),
        });
    }

    // 6. Atomically reserve the single active session slot for `req.pr_key` BEFORE spawning any
    //    external process so concurrent starts can never launch duplicate agents.
    let now = clock.now();
    let adapter = adapter_for(resolution.provider);
    let caps = adapter.capabilities(env);
    let local_session_id = generate_local_session_id(resolution.provider, &req.pr_key, now);
    let generated_uuid = caps.supports_session_id_flag.then(|| generate_uuid_v4(now));
    let prompt = build_workflow_prompt(req.workflow, &req.pr_key, resolution.effective_finish);
    let tab_label = format_agent_tab_label(req.workflow, &req.pr_key, config.look.agent_tab_owner);

    let rex_bin = (host == SessionHost::System && env.in_rex())
        .then(|| env.resolve_rex_binary())
        .flatten();
    let bg_spec = if host == SessionHost::System && rex_bin.is_none() {
        generated_uuid.as_deref().and_then(|ext_id| {
            adapter.build_background_launch_spec(
                env,
                &repo_dir,
                &local_session_id,
                ext_id,
                Some(&tab_label),
                &prompt,
            )
        })
    } else {
        None
    };
    let launch_state = if rex_bin.is_some() || bg_spec.is_some() {
        SessionLaunchState::Pending
    } else {
        SessionLaunchState::Active
    };

    let reservation_candidate = StoredSession {
        session_id: local_session_id.clone(),
        pr_key: req.pr_key.clone(),
        provider: resolution.provider,
        role: req.workflow.role(),
        finish_mode: resolution.effective_finish,
        external_session_id: if launch_state == SessionLaunchState::Pending {
            None
        } else {
            generated_uuid.clone()
        },
        rex_block_id: None,
        activity: Some(initial_activity_for_workflow(req.workflow)),
        watching: false,
        terminal_prompt: None,
        stopped: false,
        launch_state,
        unexpected_exit_at: None,
        heartbeat_at: Some(now),
        state_changed_at: now,
        created_at: now,
        updated_at: now,
    };

    let reserved = match store.reserve_active_session(reservation_candidate).await? {
        SessionReservation::Reserved(session) => session,
        SessionReservation::AlreadyActive(active) => {
            if active.launch_state == SessionLaunchState::Cancelling {
                return Err(AgentError::LaunchFailed(format!(
                    "A previous {} session on {} is still cancelling; retry once cleanup completes.",
                    active.provider.display_name(),
                    active.pr_key.slug(),
                )));
            }
            let target = SessionTarget {
                session_id: active.session_id.clone(),
                pr_key: active.pr_key.clone(),
            };
            let attach =
                focus_or_attach_session_by_id(store, Some(config), &target, runner, env).await?;
            return Ok(StartSessionOutcome::FocusedExisting {
                session: Box::new(active),
                attach,
            });
        }
    };

    // 7. Launch through Rex, native background, or interactive handoff. On any spawn/launch
    //    failure, ALWAYS release the SQLite reservation so retries are never blocked. On
    //    concurrent cancellation during finalization, ALWAYS terminate the newly spawned handle
    //    before releasing the PR slot so no agent is ever orphaned.
    if let Some(rex_bin) = rex_bin {
        let rex_launch: Result<(String, Option<String>, Option<String>), AgentError> = async {
            let target_rex_session =
                ensure_rex_session_exists(runner, &rex_bin, &rex_session, &repo_dir).await?;
            let agent_spec = adapter.build_interactive_launch_spec(
                &repo_dir,
                &local_session_id,
                generated_uuid.as_deref(),
                Some(&tab_label),
                &prompt,
            );
            let mut rex_args = vec![
                "run".to_owned(),
                "--shell=none".to_owned(),
                "-s".to_owned(),
                target_rex_session.clone(),
                "-c".to_owned(),
                repo_dir.to_string_lossy().into_owned(),
                "--label".to_owned(),
                tab_label.clone(),
                "--env".to_owned(),
                format!("RIPOSTE_AGENT={}", resolution.provider.id()),
                "--env".to_owned(),
                format!("RIPOSTE_SESSION_ID={local_session_id}"),
                "--json".to_owned(),
                "--".to_owned(),
                agent_spec.program,
            ];
            rex_args.extend(agent_spec.args);

            let rex_run_spec = ProgramSpec::new(&rex_bin)
                .args(rex_args)
                .env_remove("REX_BLOCK")
                .timeout(Some(Duration::from_secs(15)));
            let run_out = runner.run(&rex_run_spec).await?;
            if !run_out.success() {
                let err_msg = first_non_empty(
                    &clean_single_line(&run_out.stderr_lossy()),
                    &clean_single_line(&run_out.stdout_lossy()),
                    "rex run failed",
                );
                return Err(AgentError::LaunchFailed(format!(
                    "Failed to launch {} in Rex session {}: {err_msg}",
                    resolution.provider.display_name(),
                    clean_single_line(&rex_session)
                )));
            }
            let stdout = run_out.stdout_lossy();
            let block_id = parse_rex_id_field(
                &stdout,
                &["block_id", "blockId", "block_ids", "blockIds", "id"],
            );
            let window_id = parse_rex_id_field(&stdout, &["window_id", "windowId"]);
            Ok((target_rex_session, block_id, window_id))
        }
        .await;

        let (target_rex_session, block_id, window_id) = match rex_launch {
            Ok(launched) => launched,
            Err(err) => {
                let _ = store
                    .release_session_reservation(reserved.session_id, reserved.pr_key)
                    .await;
                return Err(err);
            }
        };

        // Best-effort Rex window rename so the Rex sidebar tab matches `--label` (`rex run --label`
        // names only the block, leaving the window titled `Window <hex>`). Never fail or duplicate
        // a launch if renaming is unsupported or rejected.
        if let Some(ref wid) = window_id {
            let rename_spec = ProgramSpec::new(&rex_bin)
                .args([
                    "window",
                    "rename",
                    "-s",
                    target_rex_session.as_str(),
                    wid.as_str(),
                    tab_label.as_str(),
                ])
                .env_remove("REX_BLOCK")
                .timeout(Some(PROBE_COMMAND_TIMEOUT));
            if let Err(err) = runner.run(&rename_spec).await {
                debug!(error = %err, "best-effort rex window rename failed");
            }
        }

        // Only persist `external_session_id` alongside a verified `block_id` on Rex launches so
        // an unidentified Rex pane (`block_id == None`) can never be misrouted to `claude stop`.
        let rex_external_id = block_id.as_ref().and(generated_uuid);
        let finalize_res = store
            .finalize_session_launch(
                reserved.session_id.clone(),
                reserved.pr_key.clone(),
                rex_external_id,
                block_id.clone(),
                clock.now(),
            )
            .await;
        match finalize_res {
            Ok(FinalizeSessionOutcome::Finalized(finalized)) => {
                return Ok(StartSessionOutcome::StartedInRex {
                    session: finalized,
                    rex_session,
                    block_id,
                });
            }
            Ok(FinalizeSessionOutcome::CancelledWhileLaunching(maybe_row)) => {
                return Err(cleanup_cancelled_rex_launch(
                    &rex_bin,
                    &target_rex_session,
                    block_id.as_deref(),
                    &reserved,
                    maybe_row.is_some(),
                    store,
                    runner,
                    clock,
                )
                .await);
            }
            Err(store_err) => {
                if let Some(ref blk) = block_id {
                    let close_spec = ProgramSpec::new(&rex_bin)
                        .args([
                            "block",
                            "close",
                            "-s",
                            target_rex_session.as_str(),
                            blk.as_str(),
                        ])
                        .env_remove("REX_BLOCK")
                        .timeout(Some(PROBE_COMMAND_TIMEOUT));
                    let _ = runner.run(&close_spec).await;
                }
                return Err(store_err.into());
            }
        }
    }

    // Outside Rex: prefer verified native background launch (Claude `--bg`), otherwise return
    // interactive handoff ProgramSpec cleanly.
    if let Some(bg_spec) = bg_spec
        && let Some(ext_id) = generated_uuid.as_deref()
    {
        let bg_launch: Result<String, AgentError> = async {
            let out = runner.run(&bg_spec).await?;
            if !out.success() {
                let err_msg = first_non_empty(
                    &clean_single_line(&out.stderr_lossy()),
                    &clean_single_line(&out.stdout_lossy()),
                    "background launch failed",
                );
                return Err(AgentError::LaunchFailed(format!(
                    "Failed to start {} in background: {err_msg}",
                    resolution.provider.display_name()
                )));
            }
            let returned_id = out
                .stdout_lossy()
                .lines()
                .map(clean_single_line)
                .find(|line| !line.is_empty() && !line.contains(' '))
                .unwrap_or_else(|| ext_id.to_owned());
            Ok(returned_id)
        }
        .await;

        let returned_id = match bg_launch {
            Ok(id) => id,
            Err(err) => {
                let _ = store
                    .release_session_reservation(reserved.session_id, reserved.pr_key)
                    .await;
                return Err(err);
            }
        };

        let finalize_res = store
            .finalize_session_launch(
                reserved.session_id.clone(),
                reserved.pr_key.clone(),
                Some(returned_id.clone()),
                None,
                clock.now(),
            )
            .await;
        match finalize_res {
            Ok(FinalizeSessionOutcome::Finalized(finalized)) => {
                return Ok(StartSessionOutcome::StartedBackground { session: finalized });
            }
            Ok(FinalizeSessionOutcome::CancelledWhileLaunching(maybe_row)) => {
                return Err(cleanup_cancelled_bg_launch(
                    adapter.as_ref(),
                    &returned_id,
                    &reserved,
                    maybe_row.is_some(),
                    store,
                    runner,
                    env,
                    clock,
                )
                .await);
            }
            Err(store_err) => {
                if let Some(stop_spec) = adapter.build_stop_spec(env, &returned_id) {
                    let _ = runner.run(&stop_spec).await;
                }
                return Err(store_err.into());
            }
        }
    }

    let interactive_spec = adapter.build_interactive_launch_spec(
        &repo_dir,
        &local_session_id,
        generated_uuid.as_deref(),
        Some(&tab_label),
        &prompt,
    );
    Ok(StartSessionOutcome::InteractiveHandoff {
        session: Box::new(reserved),
        spec: interactive_spec,
    })
}

#[allow(clippy::too_many_arguments)]
async fn cleanup_cancelled_rex_launch(
    rex_bin: &str,
    rex_session: &str,
    block_id: Option<&str>,
    reserved: &StoredSession,
    has_active_cancelling_row: bool,
    store: &StoreHandle,
    runner: &dyn ProgramRunner,
    clock: &dyn Clock,
) -> AgentError {
    // A successful `rex run` with empty or unparsable stdout still may have spawned a Rex pane.
    // Never mark the session stopped without a verified block ID to close, so duplicate launches
    // remain blocked until cleanup or stale reaping resolves it.
    let Some(blk) = block_id else {
        return AgentError::LaunchFailed(format!(
            "Launch of {} on {} was cancelled while starting, but `rex run` returned no block ID so the spawned pane could not be stopped automatically. Session left active to prevent duplicate launches.",
            reserved.provider.display_name(),
            reserved.pr_key.slug(),
        ));
    };

    let close_spec = ProgramSpec::new(rex_bin)
        .args(["block", "close", "-s", rex_session, blk])
        .env_remove("REX_BLOCK")
        .timeout(Some(PROBE_COMMAND_TIMEOUT));
    let mut ignored_note = None;
    if let Err(stop_err) = run_external_stop(
        runner,
        &close_spec,
        &format!("Rex block {}", clean_single_line(blk)),
        &mut ignored_note,
    )
    .await
    {
        return AgentError::LaunchFailed(format!(
            "Launch of {} on {} was cancelled while starting, and cleanup failed: {stop_err}",
            reserved.provider.display_name(),
            reserved.pr_key.slug(),
        ));
    }

    if has_active_cancelling_row {
        let _ = store
            .stop_session_matching(
                reserved.session_id.clone(),
                reserved.pr_key.clone(),
                clock.now(),
            )
            .await;
    }
    AgentError::LaunchFailed(format!(
        "Launch of {} on {} was cancelled while starting; spawned session was stopped.",
        reserved.provider.display_name(),
        reserved.pr_key.slug(),
    ))
}

#[allow(clippy::too_many_arguments)]
async fn cleanup_cancelled_bg_launch(
    adapter: &dyn AgentAdapter,
    returned_id: &str,
    reserved: &StoredSession,
    has_active_cancelling_row: bool,
    store: &StoreHandle,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
) -> AgentError {
    let Some(stop_spec) = adapter.build_stop_spec(env, returned_id) else {
        return AgentError::LaunchFailed(format!(
            "Launch of {} on {} was cancelled while starting, and no stop command is available for {}. Session left active to prevent duplicate launches.",
            reserved.provider.display_name(),
            reserved.pr_key.slug(),
            reserved.provider.display_name(),
        ));
    };

    let mut ignored_note = None;
    if let Err(stop_err) = run_external_stop(
        runner,
        &stop_spec,
        &format!(
            "{} session {}",
            reserved.provider.display_name(),
            clean_single_line(returned_id)
        ),
        &mut ignored_note,
    )
    .await
    {
        return AgentError::LaunchFailed(format!(
            "Launch of {} on {} was cancelled while starting, and cleanup failed: {stop_err}",
            reserved.provider.display_name(),
            reserved.pr_key.slug(),
        ));
    }

    if has_active_cancelling_row {
        let _ = store
            .stop_session_matching(
                reserved.session_id.clone(),
                reserved.pr_key.clone(),
                clock.now(),
            )
            .await;
    }
    AgentError::LaunchFailed(format!(
        "Launch of {} on {} was cancelled while starting; spawned background session was stopped.",
        reserved.provider.display_name(),
        reserved.pr_key.slug(),
    ))
}

async fn ensure_rex_session_exists(
    runner: &dyn ProgramRunner,
    rex_bin: &str,
    rex_session: &str,
    repo_dir: &Path,
) -> Result<String, AgentError> {
    let existing = list_rex_sessions(runner, rex_bin).await.unwrap_or_default();
    if let Some(matched) = existing
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(rex_session) || s.id == rex_session)
    {
        return Ok(matched.id.clone());
    }
    let create_spec = ProgramSpec::new(rex_bin)
        .args([
            "new",
            rex_session,
            "-c",
            &repo_dir.to_string_lossy(),
            "--json",
        ])
        .timeout(Some(PROBE_COMMAND_TIMEOUT));
    let out = runner.run(&create_spec).await?;
    if !out.success() {
        let msg = first_non_empty(
            &clean_single_line(&out.stderr_lossy()),
            &clean_single_line(&out.stdout_lossy()),
            "rex new failed",
        );
        return Err(AgentError::LaunchFailed(format!(
            "Failed to create Rex session {}: {msg}",
            clean_single_line(rex_session)
        )));
    }
    Ok(
        parse_rex_id_field(&out.stdout_lossy(), &["session_id", "sessionId", "id"])
            .unwrap_or_else(|| rex_session.to_owned()),
    )
}

/// Focuses or prepares an interactive attach handoff targeting a specific stable local `session_id`
/// verified against `pr_key`.
///
/// Rejects stale, stopped, or PR-mismatched session targets so a replacement session can never
/// inherit a pending attach action.
///
/// # Errors
/// Returns [`AgentError::SessionStaleOrEnded`] if the session no longer matches or already ended.
#[allow(clippy::too_many_lines)]
pub async fn focus_or_attach_session_by_id(
    store: &StoreHandle,
    config: Option<&Config>,
    target: &SessionTarget,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
) -> Result<AttachOutcome, AgentError> {
    let Some(session) = store.load_session(target.session_id.clone()).await? else {
        return Err(AgentError::SessionStaleOrEnded(
            "Session ended. Nothing opened.".to_owned(),
        ));
    };
    if session.pr_key != target.pr_key || session.stopped {
        return Err(AgentError::SessionStaleOrEnded(
            "Session ended. Nothing opened.".to_owned(),
        ));
    }
    if session.launch_state == SessionLaunchState::Cancelling {
        return Err(AgentError::SessionStaleOrEnded(
            "Session is stopping. Nothing opened.".to_owned(),
        ));
    }

    let repo_cfg = config.and_then(|c| c.repo_for(&session.pr_key));
    let repo_dir = repo_cfg.map(|r| expand_tilde(&r.folder, env.home_dir().as_deref()));
    let rex_session_name = repo_cfg.map_or_else(
        || session.pr_key.repo().to_owned(),
        |r| r.rex_session.clone(),
    );

    if session.launch_state == SessionLaunchState::Pending {
        let hint = format!(
            "{} session {} is still starting on {} (Rex session \"{}\").",
            session.provider.display_name(),
            clean_single_line(&session.session_id),
            session.pr_key.slug(),
            clean_single_line(&rex_session_name),
        );
        return Ok(AttachOutcome::FallbackHint {
            session: Box::new(session),
            hint,
        });
    }

    // 1. Rex pane focus + client session.select (passing exact session_id and window_id so Rex
    //    moves to the target tab rather than whichever tab was previously active in that session).
    if let Some(block_id) = session.rex_block_id.as_deref()
        && let Some(rex_bin) = env.resolve_rex_binary()
    {
        let clean_block = clean_single_line(block_id);
        let lookup =
            resolve_rex_block_location(runner, &rex_bin, block_id, Some(&rex_session_name)).await;

        let (target_session_id, target_window_id, target_block_id, resolved_label) = match lookup {
            RexBlockLookup::Resolved {
                location,
                session_label,
            } => (
                Some(location.session),
                location.window,
                location.block,
                session_label,
            ),
            RexBlockLookup::NotFound => {
                return Ok(AttachOutcome::FallbackHint {
                    session: Box::new(session),
                    hint: format!(
                        "Rex tab (block {clean_block}) is no longer open; open Rex session \"{}\" manually.",
                        clean_single_line(&rex_session_name),
                    ),
                });
            }
            RexBlockLookup::Unknown {
                fallback_session_id,
            } => (fallback_session_id, None, block_id.to_owned(), None),
        };

        // Scope `rex focus` with `-s <session_id>` and clear Riposte's own inherited `REX_BLOCK`
        // so running Riposte inside a different Rex session never hides the target block.
        let mut focus_spec = ProgramSpec::new(&rex_bin)
            .env_remove("REX_BLOCK")
            .timeout(Some(PROBE_COMMAND_TIMEOUT));
        if let Some(ref sid) = target_session_id {
            focus_spec = focus_spec.args(["focus", "-s", sid.as_str(), target_block_id.as_str()]);
        } else {
            focus_spec = focus_spec.args(["focus", target_block_id.as_str()]);
        }
        let focus_ok = runner.run(&focus_spec).await.is_ok_and(|out| out.success());

        // Never invoke `session.select` after a failed focus: switching sessions without a valid
        // target pane would move the user onto an unrelated tab in that session.
        if !focus_ok {
            let hint_session = resolve_rex_session_display_name(
                runner,
                &rex_bin,
                target_session_id.as_deref(),
                resolved_label.as_deref(),
                &rex_session_name,
            )
            .await;
            return Ok(AttachOutcome::FallbackHint {
                session: Box::new(session),
                hint: format!(
                    "Could not focus Rex block {clean_block} in session \"{}\"; open that tab manually.",
                    clean_single_line(&hint_session),
                ),
            });
        }

        let select_refused = if let Some(ref sid) = target_session_id {
            !run_rex_session_select(runner, env, &rex_bin, sid, target_window_id.as_deref()).await
        } else {
            false
        };

        if !select_refused {
            return Ok(AttachOutcome::FocusedRex {
                session: Box::new(session),
                destination: clean_block,
            });
        }

        let hint_session = resolve_rex_session_display_name(
            runner,
            &rex_bin,
            target_session_id.as_deref(),
            resolved_label.as_deref(),
            &rex_session_name,
        )
        .await;
        return Ok(AttachOutcome::FallbackHint {
            session: Box::new(session),
            hint: format!(
                "Open Rex session \"{}\" (block {clean_block}) manually; Rex Remote Control did not switch clients automatically.",
                clean_single_line(&hint_session),
            ),
        });
    }

    // 2. Non-Rex attach or resume command via provider adapter.
    let adapter = adapter_for(session.provider);
    if let Some(ext_id) = session.external_session_id.as_deref()
        && let Some(spec) = adapter.build_attach_spec(env, repo_dir.as_deref(), ext_id)
    {
        return Ok(AttachOutcome::InteractiveHandoff {
            session: Box::new(session),
            spec,
        });
    }

    let hint = format!(
        "{} session {} is linked to {} (Rex session \"{}\"). Open that terminal tab to resume.",
        session.provider.display_name(),
        clean_single_line(&session.session_id),
        session.pr_key.slug(),
        clean_single_line(&rex_session_name),
    );
    Ok(AttachOutcome::FallbackHint {
        session: Box::new(session),
        hint,
    })
}

/// Resolves the active session for `pr_key` and delegates to [`focus_or_attach_session_by_id`].
///
/// # Errors
/// Returns [`AgentError::NoActiveSession`] if no active session is linked to `pr_key`.
pub async fn focus_pr_session(
    store: &StoreHandle,
    config: Option<&Config>,
    pr_key: &PrKey,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
) -> Result<AttachOutcome, AgentError> {
    let sessions = store.load_sessions().await?;
    let Some(active) = find_active_session_for_pr(&sessions, pr_key) else {
        return Err(AgentError::NoActiveSession {
            pr_key: pr_key.clone(),
        });
    };
    let target = SessionTarget {
        session_id: active.session_id.clone(),
        pr_key: active.pr_key.clone(),
    };
    focus_or_attach_session_by_id(store, config, &target, runner, env).await
}

/// Stops a specific active linked session targeting its stable local `session_id` verified
/// against `pr_key`.
///
/// Refuses stale, stopped, or mismatched targets before spawning any provider/Rex stop command,
/// then atomically transitions SQLite via [`StoreHandle::stop_session_matching`].
///
/// # Errors
/// Returns [`AgentError::SessionStaleOrEnded`] if the session already ended or belongs to a
/// different pull request.
#[allow(clippy::too_many_lines)]
pub async fn stop_session_by_id(
    store: &StoreHandle,
    target: &SessionTarget,
    runner: &dyn ProgramRunner,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
) -> Result<StopSessionOutcome, AgentError> {
    let session = match store
        .request_cancel_pending_launch(
            target.session_id.clone(),
            target.pr_key.clone(),
            clock.now(),
        )
        .await?
    {
        RequestCancelPendingLaunchOutcome::StaleOrEnded => {
            if let Some(existing) = store.load_session(target.session_id.clone()).await?
                && existing.pr_key == target.pr_key
                && existing.unexpected_exit_at.is_some()
                && let StopSessionStoreOutcome::Stopped {
                    closed_holds,
                    settled_questions,
                } = store
                    .stop_session_matching(
                        target.session_id.clone(),
                        target.pr_key.clone(),
                        clock.now(),
                    )
                    .await?
            {
                let mut dismissed = existing;
                dismissed.unexpected_exit_at = None;
                dismissed.updated_at = clock.now();
                return Ok(StopSessionOutcome {
                    session: dismissed,
                    closed_holds,
                    settled_questions,
                    provider_note: None,
                });
            }
            return Err(AgentError::SessionStaleOrEnded(
                "Session ended. Nothing stopped.".to_owned(),
            ));
        }
        RequestCancelPendingLaunchOutcome::CancelRequested(pending) => {
            // If the in-flight launcher crashed (heartbeat >= 90 s stale), reap the reservation
            // immediately. Otherwise keep `stopped = 0` in `Cancelling` state so no duplicate
            // launch can race while the launcher catches cancellation and stops its spawned handle.
            if !is_heartbeat_fresh(pending.heartbeat_at, clock.now()) {
                let outcome = store
                    .stop_session_matching(
                        target.session_id.clone(),
                        target.pr_key.clone(),
                        clock.now(),
                    )
                    .await?;
                return match outcome {
                    StopSessionStoreOutcome::Stopped {
                        closed_holds,
                        settled_questions,
                    } => {
                        let mut stopped_session = *pending;
                        stopped_session.stopped = true;
                        stopped_session.watching = false;
                        stopped_session.activity = None;
                        stopped_session.launch_state = SessionLaunchState::Active;
                        stopped_session.updated_at = clock.now();
                        Ok(StopSessionOutcome {
                            session: stopped_session,
                            closed_holds,
                            settled_questions,
                            provider_note: Some("Reaped stale pending launch.".to_owned()),
                        })
                    }
                    StopSessionStoreOutcome::AlreadyStopped
                    | StopSessionStoreOutcome::NotFound
                    | StopSessionStoreOutcome::PrMismatch { .. } => {
                        Err(AgentError::SessionStaleOrEnded(
                            "Session ended. Nothing stopped.".to_owned(),
                        ))
                    }
                };
            }
            return Ok(StopSessionOutcome {
                session: *pending,
                closed_holds: 0,
                settled_questions: 0,
                provider_note: Some(
                    "Launch is still starting; cancellation recorded and the spawned agent will be stopped when launch finishes."
                        .to_owned(),
                ),
            });
        }
        RequestCancelPendingLaunchOutcome::ReadyToStop(session) => *session,
    };

    let mut provider_note: Option<String> = None;
    let adapter = adapter_for(session.provider);
    if let Some(block_id) = session.rex_block_id.as_deref() {
        // Sessions launched inside a Rex pane/tab are interactive panes and MUST be closed via
        // `rex block close`, NEVER `claude stop` or `grok persist stop`.
        let Some(rex_bin) = env.resolve_rex_binary() else {
            return Err(AgentError::StopFailed(format!(
                "Failed to close Rex block {}: rex binary not found. Session left active so you can retry.",
                clean_single_line(block_id)
            )));
        };
        let lookup = resolve_rex_block_location(runner, &rex_bin, block_id, None).await;
        match lookup {
            RexBlockLookup::NotFound => {
                provider_note = Some(format!(
                    "Rex block {} was already closed.",
                    clean_single_line(block_id)
                ));
            }
            RexBlockLookup::Resolved { location, .. } => {
                let close_spec = ProgramSpec::new(&rex_bin)
                    .args([
                        "block",
                        "close",
                        "-s",
                        location.session.as_str(),
                        location.block.as_str(),
                    ])
                    .env_remove("REX_BLOCK")
                    .timeout(Some(PROBE_COMMAND_TIMEOUT));
                run_external_stop(
                    runner,
                    &close_spec,
                    &format!("Rex block {}", clean_single_line(block_id)),
                    &mut provider_note,
                )
                .await?;
            }
            RexBlockLookup::Unknown { .. } => {
                let close_spec = ProgramSpec::new(&rex_bin)
                    .args(["block", "close", block_id])
                    .env_remove("REX_BLOCK")
                    .timeout(Some(PROBE_COMMAND_TIMEOUT));
                run_external_stop(
                    runner,
                    &close_spec,
                    &format!("Rex block {}", clean_single_line(block_id)),
                    &mut provider_note,
                )
                .await?;
            }
        }
    } else if let Some(ext_id) = session.external_session_id.as_deref()
        && let Some(stop_spec) = adapter.build_stop_spec(env, ext_id)
    {
        run_external_stop(
            runner,
            &stop_spec,
            &format!(
                "{} session {}",
                session.provider.display_name(),
                clean_single_line(ext_id)
            ),
            &mut provider_note,
        )
        .await?;
    }

    let outcome = store
        .stop_session_matching(
            target.session_id.clone(),
            target.pr_key.clone(),
            clock.now(),
        )
        .await?;
    match outcome {
        StopSessionStoreOutcome::Stopped {
            closed_holds,
            settled_questions,
        } => {
            let mut stopped_session = session;
            stopped_session.stopped = true;
            stopped_session.watching = false;
            stopped_session.activity = None;
            stopped_session.updated_at = clock.now();
            Ok(StopSessionOutcome {
                session: stopped_session,
                closed_holds,
                settled_questions,
                provider_note,
            })
        }
        StopSessionStoreOutcome::AlreadyStopped
        | StopSessionStoreOutcome::NotFound
        | StopSessionStoreOutcome::PrMismatch { .. } => Err(AgentError::SessionStaleOrEnded(
            "Session ended. Nothing stopped.".to_owned(),
        )),
    }
}

async fn run_external_stop(
    runner: &dyn ProgramRunner,
    spec: &ProgramSpec,
    target_label: &str,
    provider_note: &mut Option<String>,
) -> Result<(), AgentError> {
    match runner.run(spec).await {
        Ok(out) if out.success() => Ok(()),
        Ok(out) => {
            let stdout = clean_single_line(&out.stdout_lossy());
            let stderr = clean_single_line(&out.stderr_lossy());
            let detail = first_non_empty(&stderr, &stdout, "stop command returned non-zero status");
            if is_already_gone_stop_output(&stdout, &stderr) {
                *provider_note = Some(detail);
                Ok(())
            } else {
                Err(AgentError::StopFailed(format!(
                    "Failed to stop {target_label}: {detail}. Session left active so you can retry."
                )))
            }
        }
        Err(err) => Err(AgentError::StopFailed(format!(
            "Failed to stop {target_label}: {}. Session left active so you can retry.",
            clean_single_line(&err.to_string())
        ))),
    }
}

fn is_already_gone_stop_output(stdout: &str, stderr: &str) -> bool {
    // Never mistake transport, IPC, daemon, binary, or filesystem errors (for example
    // "Rex IPC socket not found" or "no such file or directory") for an already-stopped target.
    const INFRA_ERROR_MARKERS: [&str; 12] = [
        "socket",
        "ipc",
        "daemon",
        "server",
        "connection",
        "refused",
        "command not found",
        "executable",
        "no such file",
        "permission denied",
        "timed out",
        "timeout",
    ];
    const TARGET_GONE_MARKERS: [&str; 15] = [
        "session not found",
        "block not found",
        "no such session",
        "no such block",
        "session does not exist",
        "block does not exist",
        "session doesn't exist",
        "block doesn't exist",
        "session already stopped",
        "session already exited",
        "block already closed",
        "block already exited",
        "session not running",
        "unknown block",
        "unknown session",
    ];

    let combined = format!("{stdout} {stderr}").to_ascii_lowercase();
    if INFRA_ERROR_MARKERS
        .iter()
        .any(|marker| combined.contains(marker))
    {
        return false;
    }

    let rex_target_not_found = combined.contains("not found")
        && (combined.contains("block target")
            || combined.contains("block or window target")
            || combined.contains("session target"));

    rex_target_not_found
        || TARGET_GONE_MARKERS
            .iter()
            .any(|needle| combined.contains(needle))
}

/// Finds the active (non-stopped) session linked to `pr_key`, if any.
pub fn find_active_session_for_pr<'a>(
    sessions: &'a [StoredSession],
    pr_key: &PrKey,
) -> Option<&'a StoredSession> {
    sessions.iter().find(|s| &s.pr_key == pr_key && !s.stopped)
}

/// Resolves the active session for `pr_key` to a stable [`SessionTarget`].
///
/// # Errors
/// Returns [`AgentError::NoActiveSession`] if no active session is linked to `pr_key`.
pub async fn active_session_target_for_pr(
    store: &StoreHandle,
    pr_key: &PrKey,
) -> Result<(StoredSession, SessionTarget), AgentError> {
    let sessions = store.load_sessions().await?;
    let Some(active) = find_active_session_for_pr(&sessions, pr_key) else {
        return Err(AgentError::NoActiveSession {
            pr_key: pr_key.clone(),
        });
    };
    let target = SessionTarget {
        session_id: active.session_id.clone(),
        pr_key: active.pr_key.clone(),
    };
    Ok((active.clone(), target))
}

/// Builds a frontend-agnostic [`SessionViewInfo`] describing attach/stop capabilities and status.
pub fn build_session_view_info(
    session: StoredSession,
    config: Option<&Config>,
    env: &dyn AgentEnvProbe,
    now: Timestamp,
) -> SessionViewInfo {
    let agent_state: AgentSessionState = session.clone().into_agent_state(None, None);
    let signal: SessionSignal = resolve_session_signal(&agent_state, now);
    let status_sentence = clean_single_line(&signal.status_sentence());

    let repo_cfg = config.and_then(|c| c.repo_for(&session.pr_key));
    let rex_session_name = repo_cfg.map_or_else(
        || session.pr_key.repo().to_owned(),
        |r| r.rex_session.clone(),
    );

    let adapter = adapter_for(session.provider);
    let has_rex_focus = session.rex_block_id.is_some() && env.resolve_rex_binary().is_some();
    let has_native_attach = session
        .external_session_id
        .as_deref()
        .is_some_and(|ext| adapter.build_attach_spec(env, None, ext).is_some());
    let is_unresolved_unexpected = session.stopped && session.unexpected_exit_at.is_some();
    let can_attach = !session.stopped && (has_rex_focus || has_native_attach);
    let can_stop = !session.stopped || is_unresolved_unexpected;

    let host_destination = if let Some(block) = &session.rex_block_id {
        Some(format!(
            "Rex {} ({})",
            clean_single_line(&rex_session_name),
            clean_single_line(block)
        ))
    } else {
        session.external_session_id.as_ref().map(|ext| {
            format!(
                "{} {}",
                session.provider.display_name(),
                clean_single_line(ext)
            )
        })
    };

    let fallback_hint = (!can_attach && !session.stopped).then(|| {
        format!(
            "Open Rex session \"{}\" manually",
            clean_single_line(&rex_session_name)
        )
    });

    SessionViewInfo {
        session,
        status_sentence,
        can_attach,
        can_stop,
        host_destination,
        fallback_hint,
    }
}

/// Loads all linked sessions from SQLite and builds [`SessionViewInfo`] entries.
///
/// # Errors
/// Returns [`AgentError::Store`] if SQLite reads fail.
pub async fn list_session_views(
    store: &StoreHandle,
    config: Option<&Config>,
    env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
) -> Result<Vec<SessionViewInfo>, AgentError> {
    let sessions = store.load_sessions().await?;
    let now = clock.now();
    Ok(sessions
        .into_iter()
        .map(|s| build_session_view_info(s, config, env, now))
        .collect())
}

/// Formats `riposte sessions` output with sanitized fields.
pub fn format_sessions_list(views: &[SessionViewInfo]) -> String {
    let active: Vec<&SessionViewInfo> = views.iter().filter(|v| !v.session.stopped).collect();
    if active.is_empty() {
        return "No active agent sessions.\n".to_owned();
    }

    let mut out = String::new();
    let _ = writeln!(out, "Active agent sessions ({}):", active.len());
    for view in active {
        let s = &view.session;
        let _ = writeln!(
            out,
            "  {} \u{00B7} {} \u{00B7} {} \u{00B7} {} \u{00B7} {} [id: {}]",
            s.provider.display_name(),
            s.pr_key.slug(),
            s.role.as_str(),
            s.finish_mode.as_str(),
            clean_single_line(&view.status_sentence),
            clean_single_line(&s.session_id),
        );
    }
    out
}

/// Polls native structured JSON status for Claude Code, returning an empty list cleanly on
/// unavailable binary or schema changes so callers seamlessly fall back to SQLite heartbeats.
pub async fn poll_native_claude_status(
    runner: &dyn ProgramRunner,
    cwd: Option<&Path>,
) -> Vec<NativeAgentStatus> {
    let adapter = ClaudeAdapter;
    let Some(spec) = adapter.build_status_json_spec(cwd) else {
        return Vec::new();
    };
    match runner.run(&spec).await {
        Ok(output) if output.success() => adapter.parse_status_json(&output.stdout_lossy()),
        _ => Vec::new(),
    }
}

const fn initial_activity_for_workflow(workflow: WorkflowKind) -> AgentActivity {
    match workflow {
        WorkflowKind::Attack => AgentActivity::Reviewing,
        WorkflowKind::Defend | WorkflowKind::Fleche => AgentActivity::Working,
    }
}

fn generate_local_session_id(provider: AgentProvider, pr_key: &PrKey, now: Timestamp) -> String {
    let seq = NEXT_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    let secs = u64::try_from(now.as_second().max(0)).unwrap_or(0);
    format!(
        "{}:{}:{secs:x}-{:x}-{seq:x}",
        provider.id(),
        pr_key.slug(),
        std::process::id()
    )
}

/// Generates a deterministic, syntactically valid RFC 4122 UUID v4 string without extra crate
/// dependencies.
fn generate_uuid_v4(now: Timestamp) -> String {
    let seq = NEXT_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = u128::try_from(now.as_nanosecond().max(0)).unwrap_or(0);
    let nanos_bytes = nanos.to_be_bytes();
    let nanos_hi = u64::from_be_bytes([
        nanos_bytes[0],
        nanos_bytes[1],
        nanos_bytes[2],
        nanos_bytes[3],
        nanos_bytes[4],
        nanos_bytes[5],
        nanos_bytes[6],
        nanos_bytes[7],
    ]);
    let nanos_lo = u64::from_be_bytes([
        nanos_bytes[8],
        nanos_bytes[9],
        nanos_bytes[10],
        nanos_bytes[11],
        nanos_bytes[12],
        nanos_bytes[13],
        nanos_bytes[14],
        nanos_bytes[15],
    ]);
    let pid = u64::from(std::process::id());
    let hi = nanos_lo.wrapping_mul(6_364_136_223_846_793_005) ^ pid;
    let lo = seq.wrapping_mul(1_442_695_040_888_963_407) ^ nanos_hi.rotate_left(17);

    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&hi.to_be_bytes());
    bytes[8..].copy_from_slice(&lo.to_be_bytes());
    // RFC 4122 version 4 and variant 1 bits.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    use riposte_core::agent::Role;
    use riposte_core::pull::{Mergeability, PrLifecycleState};
    use tokio_util::sync::CancellationToken;

    use crate::program::{FakeClock, ProgramOutput, ProgramStream};
    use crate::skills::install_skills;
    use crate::store::SqliteStore;

    use super::*;

    #[derive(Debug, Default)]
    struct StubEnv {
        home: Option<PathBuf>,
        codex_home: Option<PathBuf>,
        xdg_data_home: Option<PathBuf>,
        dirs: BTreeSet<PathBuf>,
        executables: BTreeSet<PathBuf>,
        binaries: BTreeSet<String>,
        vars: BTreeMap<String, String>,
    }

    impl AgentEnvProbe for StubEnv {
        fn home_dir(&self) -> Option<PathBuf> {
            self.home.clone()
        }

        fn codex_home(&self) -> Option<PathBuf> {
            self.codex_home.clone()
        }

        fn xdg_data_home(&self) -> Option<PathBuf> {
            self.xdg_data_home.clone()
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.dirs.contains(path) || path.is_dir()
        }

        fn is_executable_file(&self, path: &Path) -> bool {
            self.executables.contains(path)
        }

        fn has_binary_on_path(&self, binary: &str) -> bool {
            self.binaries.contains(binary)
        }

        fn env_var(&self, key: &str) -> Option<String> {
            self.vars.get(key).cloned()
        }
    }

    #[derive(Debug, Default)]
    struct FakeRunner {
        recorded: Mutex<Vec<ProgramSpec>>,
        responses: Mutex<BTreeMap<(String, Vec<String>), ProgramOutput>>,
        prefix_responses: Mutex<Vec<(String, Vec<String>, ProgramOutput)>>,
        timeouts: Mutex<BTreeSet<(String, Vec<String>)>>,
    }

    impl FakeRunner {
        fn set_timeout(&self, program: &str, args: &[&str]) {
            if let Ok(mut set) = self.timeouts.lock() {
                set.insert((
                    program.to_owned(),
                    args.iter().map(|a| (*a).to_owned()).collect(),
                ));
            }
        }

        fn set_response(
            &self,
            program: &str,
            args: &[&str],
            status: i32,
            stdout: &str,
            stderr: &str,
        ) {
            if let Ok(mut map) = self.responses.lock() {
                map.insert(
                    (
                        program.to_owned(),
                        args.iter().map(|a| (*a).to_owned()).collect(),
                    ),
                    ProgramOutput {
                        status_code: status,
                        stdout: stdout.as_bytes().to_vec(),
                        stderr: stderr.as_bytes().to_vec(),
                    },
                );
            }
        }

        fn set_prefix_response(
            &self,
            program: &str,
            prefix: &[&str],
            status: i32,
            stdout: &str,
            stderr: &str,
        ) {
            if let Ok(mut list) = self.prefix_responses.lock() {
                list.push((
                    program.to_owned(),
                    prefix.iter().map(|a| (*a).to_owned()).collect(),
                    ProgramOutput {
                        status_code: status,
                        stdout: stdout.as_bytes().to_vec(),
                        stderr: stderr.as_bytes().to_vec(),
                    },
                ));
            }
        }

        fn recorded(&self) -> Vec<ProgramSpec> {
            self.recorded
                .lock()
                .map_or_else(|_| Vec::new(), |g| g.clone())
        }
    }

    impl ProgramRunner for FakeRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
                if let Ok(mut rec) = self.recorded.lock() {
                    rec.push(spec.clone());
                }
                if let Ok(set) = self.timeouts.lock()
                    && set.contains(&(spec.program.clone(), spec.args.clone()))
                {
                    return Err(ProgramError::TimedOut {
                        program: spec.program.clone(),
                        timeout: PROBE_COMMAND_TIMEOUT,
                    });
                }
                if let Ok(map) = self.responses.lock()
                    && let Some(out) = map.get(&(spec.program.clone(), spec.args.clone()))
                {
                    return Ok(out.clone());
                }
                if let Ok(list) = self.prefix_responses.lock() {
                    for (prog, prefix, out) in list.iter() {
                        if prog == &spec.program && spec.args.starts_with(prefix) {
                            return Ok(out.clone());
                        }
                    }
                }
                Ok(ProgramOutput {
                    status_code: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                })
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
                if let Ok(mut rec) = self.recorded.lock() {
                    rec.push(spec.clone());
                }
                if let Ok(set) = self.timeouts.lock()
                    && set.contains(&(spec.program.clone(), spec.args.clone()))
                {
                    return Err(ProgramError::TimedOut {
                        program: spec.program.clone(),
                        timeout: PROBE_COMMAND_TIMEOUT,
                    });
                }
                Ok(0)
            })
        }
    }

    fn sample_config() -> Config {
        Config::parse_str(
            r#"
owners = ["acme"]

[agent]
default = "claude"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "hold"
agent = "antigravity"

[[team]]
key = "WEB"
repos = ["acme/web-app"]
finish = "auto"

[[repo]]
name = "acme/api"
folder = "~/code/api"
rex_session = "backend"
agent = "codex"

[[repo]]
name = "acme/web-app"
folder = "~/code/web-app"
"#,
            Path::new("/tmp/config.toml"),
        )
        .expect("valid sample config")
    }

    fn sample_pr(slug: &str, author: &str, is_bot: bool, state: PrLifecycleState) -> PullRequest {
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        PullRequest {
            key: PrKey::parse(slug).expect("key"),
            title: "API-402 Retry webhook".to_owned(),
            author: author.to_owned(),
            author_is_bot: is_bot,
            overview_viewer_involved: false,
            detail_loaded: true,
            state,
            created_at: now,
            updated_at: now,
            ready_at: Some(now),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "a".repeat(40),
            head_pushed_at: Some(now),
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
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn capability_matrix_and_print_report_flags_match_verified_spike_8() {
        let no_tmux = StubEnv::default();
        let with_tmux = StubEnv {
            binaries: BTreeSet::from(["tmux".to_owned()]),
            ..StubEnv::default()
        };

        let claude = ClaudeAdapter;
        let claude_caps = claude.capabilities(&no_tmux);
        assert!(claude_caps.has_native_status_json);
        assert!(claude_caps.has_native_background);
        assert!(claude_caps.supports_session_id_flag);
        assert!(claude_caps.supports_print_report);

        let print_spec = claude
            .build_print_report_spec(Path::new("/tmp/empty"), "Draft weekly report")
            .expect("claude print report spec");
        assert_eq!(print_spec.program, "claude");
        assert!(print_spec.args.contains(&"--print".to_owned()));
        assert!(print_spec.args.contains(&"--safe-mode".to_owned()));
        assert!(print_spec.args.contains(&"--tools".to_owned()));
        assert!(print_spec.args.contains(&String::new()));
        assert!(
            print_spec
                .args
                .contains(&"--disable-slash-commands".to_owned())
        );
        assert!(print_spec.args.contains(&"--strict-mcp-config".to_owned()));
        assert!(
            print_spec
                .args
                .contains(&"--no-session-persistence".to_owned())
        );
        assert!(print_spec.args.contains(&"--permission-prompts".to_owned()));
        assert!(!print_spec.args.contains(&"--bare".to_owned()));

        let agy = AntigravityAdapter;
        assert_eq!(
            agy.capabilities(&with_tmux),
            AgentCapabilities {
                has_native_status_json: false,
                has_native_background: false,
                supports_session_id_flag: false,
                supports_print_report: false,
            }
        );
        assert!(
            agy.build_print_report_spec(Path::new("/tmp/empty"), "x")
                .is_none()
        );
        let agy_launch = agy.build_interactive_launch_spec(
            Path::new("/code/api"),
            "loc-1",
            None,
            Some("/attack acme/api#118"),
            "/attack acme/api#118",
        );
        assert_eq!(agy_launch.program, "agy");
        assert_eq!(
            agy_launch.args,
            vec!["--prompt-interactive=/attack acme/api#118"]
        );

        let codex = CodexAdapter;
        assert!(!codex.capabilities(&with_tmux).supports_print_report);
        assert!(
            codex
                .build_print_report_spec(Path::new("/tmp/empty"), "x")
                .is_none()
        );
        let codex_launch = codex.build_interactive_launch_spec(
            Path::new("/code/api"),
            "loc-2",
            None,
            Some("/attack acme/api#118"),
            "/attack acme/api#118",
        );
        assert_eq!(codex_launch.program, "codex");
        assert_eq!(
            codex_launch.args,
            vec!["-C", "/code/api", "/attack acme/api#118"]
        );

        let grok = GrokAdapter;
        let grok_no_tmux = grok.capabilities(&no_tmux);
        assert!(!grok_no_tmux.has_native_background);
        assert!(grok_no_tmux.supports_session_id_flag);
        assert!(!grok_no_tmux.supports_print_report);
        assert!(
            grok.build_print_report_spec(Path::new("/tmp/empty"), "x")
                .is_none()
        );
        assert!(grok.build_stop_spec(&no_tmux, "ext-1").is_none());
        assert_eq!(
            grok.build_attach_spec(&no_tmux, None, "ext-1")
                .expect("resume fallback")
                .args,
            vec!["--resume", "ext-1"]
        );

        let grok_tmux = grok.capabilities(&with_tmux);
        assert!(grok_tmux.has_native_background);
        assert_eq!(
            grok.build_attach_spec(&with_tmux, None, "ext-1")
                .expect("persist attach")
                .args,
            vec!["persist", "attach", "ext-1"]
        );
        assert_eq!(
            grok.build_stop_spec(&with_tmux, "ext-1")
                .expect("persist stop")
                .args,
            vec!["persist", "stop", "ext-1"]
        );
    }

    #[test]
    fn resolve_next_launch_follows_strict_precedence_and_exposes_fallbacks() {
        let cfg = sample_config();
        let api_pr = PrKey::parse("acme/api#118").expect("key");

        let from_repo = resolve_next_launch(&cfg, &api_pr, Some("API"), None);
        assert_eq!(from_repo.provider, AgentProvider::Codex);
        assert_eq!(
            from_repo.winning_source,
            ProviderSource::Repo("acme/api".to_owned())
        );
        assert_eq!(
            from_repo.fallbacks,
            vec![
                (
                    AgentProvider::Antigravity,
                    ProviderSource::Team("API".to_owned())
                ),
                (AgentProvider::Claude, ProviderSource::Default),
            ]
        );
        assert_eq!(from_repo.effective_finish, FinishMode::Hold);
        assert_eq!(
            from_repo.format_next_launch(),
            "Codex \u{00B7} repo acme/api"
        );
        assert_eq!(
            from_repo.format_fallbacks().as_deref(),
            Some("Antigravity \u{00B7} team API \u{2192} Claude \u{00B7} default")
        );

        let from_picker =
            resolve_next_launch(&cfg, &api_pr, Some("API"), Some(AgentProvider::Grok));
        assert_eq!(from_picker.provider, AgentProvider::Grok);
        assert_eq!(from_picker.winning_source, ProviderSource::Picker);
        assert_eq!(from_picker.fallbacks.len(), 3);

        let web_pr = PrKey::parse("acme/web-app#95").expect("key");
        let from_default = resolve_next_launch(&cfg, &web_pr, Some("WEB"), None);
        assert_eq!(from_default.provider, AgentProvider::Claude);
        assert_eq!(from_default.winning_source, ProviderSource::Default);
        assert_eq!(from_default.effective_finish, FinishMode::Auto);
    }

    #[tokio::test]
    async fn probe_all_providers_reports_canonical_order_and_exact_failure_states() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let assets = load_embedded_skills();
        // Install skills for Claude and Codex only; leave Grok missing; put mismatched version for Claude.
        let _ = install_skills(
            &skill_env,
            &[AgentProvider::Claude, AgentProvider::Codex],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install");
        fs::write(
            home.join(".claude/skills/attack/SKILL.md"),
            "---\nname: attack\nmetadata:\n  riposte-version: \"0.0.9\"\n---\n\n# Old\n",
        )
        .expect("write outdated");

        let env = StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            binaries: BTreeSet::from(["claude".to_owned(), "agy".to_owned(), "codex".to_owned()]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response("agy", &["login", "--status"], 1, "", "not logged in");
        runner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        runner.set_response("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");

        let probes = probe_all_providers(&runner, &env, None).await;
        assert_eq!(
            probes.iter().map(|p| p.provider).collect::<Vec<_>>(),
            vec![
                AgentProvider::Claude,
                AgentProvider::Antigravity,
                AgentProvider::Codex,
                AgentProvider::Grok,
            ]
        );
        assert!(matches!(
            probes[0].state,
            ProviderReadinessState::SkillsMismatch { .. }
        ));
        assert_eq!(probes[1].state, ProviderReadinessState::NotSignedIn);
        assert_eq!(probes[2].state, ProviderReadinessState::Ready);
        assert_eq!(probes[3].state, ProviderReadinessState::MissingBinary);
        assert!(probes[3].remedy.contains("grok"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn start_enforces_eligibility_one_session_per_pr_and_stable_session_id_stop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/api");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let _ = install_skills(
            &skill_env,
            &AgentProvider::ALL,
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let env = StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir.clone()]),
            binaries: BTreeSet::from(["claude".to_owned(), "codex".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "blk-main".to_owned())]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        runner.set_response("rex", &["ls", "--json"], 0, "[]", "");
        runner.set_prefix_response("rex", &["new"], 0, "{\"id\":\"sess-1\"}", "");
        runner.set_prefix_response("rex", &["run"], 0, "{\"block_id\":\"blk-42\"}", "");
        runner.set_prefix_response("rex", &["focus"], 0, "", "");
        runner.set_prefix_response("rex", &["block", "close"], 0, "", "");

        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("open store");
        let cfg = sample_config();
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let teammate_pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        let viewer = Viewer::new("Mina");

        // Reject defend on teammate PR.
        let bad = start_workflow_session(
            StartSessionRequest {
                pr_key: pr_key.clone(),
                workflow: WorkflowKind::Defend,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(teammate_pr.clone()),
                viewer: Some(viewer.clone()),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect_err("defend on teammate PR must fail");
        assert!(matches!(bad, AgentError::IneligibleWorkflow(_)));

        // Start attack in Rex -> creates session and opens block blk-42.
        let started = start_workflow_session(
            StartSessionRequest {
                pr_key: pr_key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(teammate_pr.clone()),
                viewer: Some(viewer.clone()),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("start attack");
        let first_session = match started {
            StartSessionOutcome::StartedInRex {
                session, block_id, ..
            } => {
                assert_eq!(block_id.as_deref(), Some("blk-42"));
                assert_eq!(session.provider, AgentProvider::Codex);
                *session
            }
            other => {
                assert!(
                    matches!(other, StartSessionOutcome::StartedInRex { .. }),
                    "expected StartedInRex, got {other:?}"
                );
                return;
            }
        };

        // Starting again on same PR focuses existing session instead of duplicating!
        let second = start_workflow_session(
            StartSessionRequest {
                pr_key: pr_key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: Some(AgentProvider::Claude),
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(teammate_pr.clone()),
                viewer: Some(viewer.clone()),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("focus existing");
        assert!(matches!(
            second,
            StartSessionOutcome::FocusedExisting { .. }
        ));
        assert_eq!(store.load_sessions().await.expect("sessions").len(), 1);

        // Stop first session by stable ID, then start replacement session; stale target targeting
        // first_session MUST fail without stopping the replacement!
        let first_target = SessionTarget {
            session_id: first_session.session_id.clone(),
            pr_key: pr_key.clone(),
        };
        let stopped = stop_session_by_id(&store, &first_target, &runner, &env, &clock)
            .await
            .expect("stop first");
        assert!(stopped.session.stopped);

        clock.advance(Duration::from_secs(5));
        let replacement = start_workflow_session(
            StartSessionRequest {
                pr_key: pr_key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(teammate_pr),
                viewer: Some(viewer),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("start replacement");
        let replacement_id = match replacement {
            StartSessionOutcome::StartedInRex { session, .. } => session.session_id,
            other => {
                assert!(
                    matches!(other, StartSessionOutcome::StartedInRex { .. }),
                    "expected replacement StartedInRex, got {other:?}"
                );
                return;
            }
        };
        assert_ne!(replacement_id, first_session.session_id);

        // Stale attach and stale stop targeting first_session both fail cleanly!
        let stale_attach =
            focus_or_attach_session_by_id(&store, Some(&cfg), &first_target, &runner, &env)
                .await
                .expect_err("stale attach rejected");
        assert!(matches!(stale_attach, AgentError::SessionStaleOrEnded(_)));

        let stale_stop = stop_session_by_id(&store, &first_target, &runner, &env, &clock)
            .await
            .expect_err("stale stop rejected");
        assert!(matches!(stale_stop, AgentError::SessionStaleOrEnded(_)));

        // Replacement session remains active!
        let live = store
            .load_session(replacement_id)
            .await
            .expect("load replacement")
            .expect("exists");
        assert!(!live.stopped);
        let rex_runs: Vec<ProgramSpec> = runner
            .recorded()
            .into_iter()
            .filter(|spec| {
                spec.program == "rex" && spec.args.first().map(String::as_str) == Some("run")
            })
            .collect();
        assert_ne!(rex_runs.len(), 0);
        for run_spec in rex_runs {
            assert_eq!(
                run_spec.args.get(1).map(String::as_str),
                Some("--shell=none"),
                "rex run must disable intermediate shell via --shell=none: {:?}",
                run_spec.args
            );
        }
    }

    #[tokio::test]
    async fn rex_remote_control_refusal_returns_clean_fallback_hint() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let session = StoredSession {
            session_id: "codex:acme/api#118:1".to_owned(),
            pr_key: pr_key.clone(),
            provider: AgentProvider::Codex,
            role: Role::Reviewer,
            finish_mode: FinishMode::Hold,
            external_session_id: None,
            rex_block_id: Some("blk-99".to_owned()),
            activity: Some(AgentActivity::Reviewing),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        };
        store.upsert_session(session.clone()).await.expect("upsert");

        let env = StubEnv {
            executables: BTreeSet::from([PathBuf::from(REX_BUNDLED_MACOS_PATH)]),
            vars: BTreeMap::from([("REX_CLIENT".to_owned(), "iphone-1".to_owned())]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response(
            REX_BUNDLED_MACOS_PATH,
            &["whoami", "--json"],
            0,
            "{\"session_id\":\"rex-sess-9\",\"window_id\":\"win-99\",\"block_id\":\"blk-99\"}",
            "",
        );
        runner.set_response(
            REX_BUNDLED_MACOS_PATH,
            &["focus", "-s", "rex-sess-9", "blk-99"],
            0,
            "",
            "",
        );
        runner.set_response(
            REX_BUNDLED_MACOS_PATH,
            &["ls", "--json"],
            0,
            "[{\"id\":\"rex-sess-9\",\"name\":\"backend\"}]",
            "",
        );
        runner.set_prefix_response(
            REX_BUNDLED_MACOS_PATH,
            &[
                "-C",
                "iphone-1",
                "do",
                "session.select",
                "session_id=rex-sess-9",
                "window_id=win-99",
            ],
            1,
            "",
            "remote control disabled",
        );

        let outcome = focus_or_attach_session_by_id(
            &store,
            Some(&sample_config()),
            &SessionTarget {
                session_id: session.session_id,
                pr_key,
            },
            &runner,
            &env,
        )
        .await
        .expect("fallback hint instead of crash");
        match outcome {
            AttachOutcome::FallbackHint { hint, .. } => {
                assert!(hint.contains("backend"));
                assert!(hint.contains("blk-99"));
            }
            other => {
                assert!(
                    matches!(other, AttachOutcome::FallbackHint { .. }),
                    "expected FallbackHint, got {other:?}"
                );
            }
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn start_never_silently_skips_unavailable_winner_and_diagnoses_repo_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let api_dir = home.join("code/api");
        fs::create_dir_all(&api_dir).expect("mkdir api");

        let cfg = Config::parse_str(
            r#"
owners = ["acme"]

[agent]
default = "claude"

[[repo]]
name = "acme/api"
folder = "~/code/api"
agent = "grok"

[[repo]]
name = "acme/web-app"
folder = "~/code/missing-web-app"
"#,
            Path::new("/tmp/config.toml"),
        )
        .expect("config");

        let env = StubEnv {
            home: Some(home.clone()),
            xdg_data_home: Some(data.clone()),
            dirs: BTreeSet::from([api_dir.clone()]),
            binaries: BTreeSet::from(["claude".to_owned()]),
            ..StubEnv::default()
        };

        // Diagnose all three RepoFolderDiagnostic variants.
        assert!(matches!(
            diagnose_repo_folder(&cfg, &PrKey::parse("acme/api#118").expect("key"), &env),
            RepoFolderDiagnostic::Mapped { ref repo_slug, .. } if repo_slug == "acme/api"
        ));
        assert!(matches!(
            diagnose_repo_folder(&cfg, &PrKey::parse("acme/web-app#95").expect("key"), &env),
            RepoFolderDiagnostic::MissingFolder { ref repo_slug, .. } if repo_slug == "acme/web-app"
        ));
        assert!(matches!(
            diagnose_repo_folder(
                &cfg,
                &PrKey::parse("acme/design-kit#64").expect("key"),
                &env
            ),
            RepoFolderDiagnostic::MissingRepoMapping { ref repo_slug } if repo_slug == "acme/design-kit"
        ));

        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home), None, Some(data));
        let _ = install_skills(
            &skill_env,
            &[AgentProvider::Claude],
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install claude skills");

        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let runner = FakeRunner::default();
        runner.set_response("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");

        // Repo winner is Grok (missing binary), default is Claude (ready): MUST fail with
        // ProviderNotReady for Grok, NEVER silently launch Claude!
        let err = start_workflow_session(
            StartSessionRequest {
                pr_key: PrKey::parse("acme/api#118").expect("key"),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: None,
                pull_request: Some(sample_pr(
                    "acme/api#118",
                    "Jonas",
                    false,
                    PrLifecycleState::Open,
                )),
                viewer: Some(Viewer::new("Mina")),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect_err("unavailable winner must not be silently skipped");
        assert!(matches!(
            err,
            AgentError::ProviderNotReady { ref readiness }
                if readiness.provider == AgentProvider::Grok
                    && readiness.state == ProviderReadinessState::MissingBinary
        ));
        assert_eq!(store.load_sessions().await.expect("sessions").len(), 0);

        // Missing folder blocks launch cleanly.
        let folder_err = start_workflow_session(
            StartSessionRequest {
                pr_key: PrKey::parse("acme/web-app#95").expect("key"),
                workflow: WorkflowKind::Defend,
                picker_override: None,
                finish_override: None,
                team_key: None,
                pull_request: Some(sample_pr(
                    "acme/web-app#95",
                    "Mina",
                    false,
                    PrLifecycleState::Open,
                )),
                viewer: Some(Viewer::new("Mina")),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect_err("missing folder must reject launch");
        assert!(matches!(
            folder_err,
            AgentError::RepoUnavailable {
                diagnostic: RepoFolderDiagnostic::MissingFolder { .. },
                ..
            }
        ));
    }

    #[test]
    fn workflow_eligibility_and_claude_json_status_parsing_cover_edge_cases() {
        let viewer = Viewer::new("Mina");
        let bots = vec!["acme-renovate".to_owned()];

        let own_pr = sample_pr("acme/web-app#95", "Mina", false, PrLifecycleState::Open);
        assert!(check_workflow_eligibility(WorkflowKind::Defend, &own_pr, &viewer, &bots).is_ok());
        assert!(check_workflow_eligibility(WorkflowKind::Attack, &own_pr, &viewer, &bots).is_err());
        assert!(check_workflow_eligibility(WorkflowKind::Fleche, &own_pr, &viewer, &bots).is_err());

        let teammate_pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        assert!(
            check_workflow_eligibility(WorkflowKind::Attack, &teammate_pr, &viewer, &bots).is_ok()
        );
        assert!(
            check_workflow_eligibility(WorkflowKind::Defend, &teammate_pr, &viewer, &bots).is_err()
        );
        assert!(
            check_workflow_eligibility(WorkflowKind::Fleche, &teammate_pr, &viewer, &bots).is_err()
        );

        let bot_pr = sample_pr(
            "acme/design-kit#64",
            "acme-renovate[bot]",
            true,
            PrLifecycleState::Open,
        );
        assert!(check_workflow_eligibility(WorkflowKind::Fleche, &bot_pr, &viewer, &bots).is_ok());
        assert!(check_workflow_eligibility(WorkflowKind::Attack, &bot_pr, &viewer, &bots).is_ok());
        assert!(check_workflow_eligibility(WorkflowKind::Defend, &bot_pr, &viewer, &bots).is_err());

        let merged_pr = sample_pr("acme/web-app#94", "Mina", false, PrLifecycleState::Merged);
        assert!(
            check_workflow_eligibility(WorkflowKind::Defend, &merged_pr, &viewer, &bots).is_err()
        );

        // Claude native JSON status parsing + sanitization + graceful fallback on malformed JSON.
        let claude = ClaudeAdapter;
        let parsed = claude.parse_status_json(
            r#"{"agents":[
                {"id":"s-1","status":"running","activity":"\u001b[31mchecking tests\u001b[0m"},
                {"id":"s-2","status":"permission_required"},
                {"id":"s-3","status":"stopped"}
            ]}"#,
        );
        assert_eq!(parsed.len(), 3);
        assert!(parsed[0].busy);
        assert_eq!(
            parsed[0].activity,
            Some(AgentActivity::Custom {
                text: "checking tests".to_owned()
            })
        );
        assert_eq!(parsed[1].terminal_prompt, Some(TerminalPrompt::Permission));
        assert!(parsed[2].stopped);
        assert_eq!(claude.parse_status_json("not valid json").len(), 0);
    }

    #[tokio::test]
    async fn grok_auth_check_parses_json_signed_in_and_signed_out() {
        let grok = GrokAdapter;
        let runner = FakeRunner::default();

        runner.set_response(
            "grok",
            &["whoami", "--format", "json"],
            0,
            r#"{"authenticated":true,"email":"mina@acme.test"}"#,
            "",
        );
        assert!(matches!(
            grok.check_auth(&runner).await,
            AuthCheckResult::SignedIn { detail: Some(ref s) } if s == "mina@acme.test"
        ));

        runner.set_response(
            "grok",
            &["whoami", "--format", "json"],
            0,
            r#"{"authenticated":false}"#,
            "",
        );
        assert!(matches!(
            grok.check_auth(&runner).await,
            AuthCheckResult::NotSignedIn { .. }
        ));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn concurrent_start_workflow_launches_strictly_one_agent_and_releases_on_launch_failure()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("concurrent-start.db");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/api");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let _ = install_skills(
            &skill_env,
            &AgentProvider::ALL,
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let env = std::sync::Arc::new(StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["codex".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "blk-main".to_owned())]),
            ..StubEnv::default()
        });
        let runner = std::sync::Arc::new(FakeRunner::default());
        runner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        runner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "[{\"id\":\"r-1\",\"name\":\"backend\"}]",
            "",
        );
        runner.set_prefix_response("rex", &["run"], 0, "{\"block_id\":\"blk-race\"}", "");
        runner.set_prefix_response("rex", &["focus"], 0, "", "");
        runner.set_prefix_response("rex", &["do", "session.select"], 0, "", "");

        let store1 = SqliteStore::open(&db_path).await.expect("store1");
        let store2 = SqliteStore::open(&db_path).await.expect("store2");
        let cfg = std::sync::Arc::new(sample_config());
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        let viewer = Viewer::new("Mina");

        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let make_req = || StartSessionRequest {
            pr_key: pr_key.clone(),
            workflow: WorkflowKind::Attack,
            picker_override: None,
            finish_override: None,
            team_key: Some("API".to_owned()),
            pull_request: Some(pr.clone()),
            viewer: Some(viewer.clone()),
            skills_override: None,
        };

        let (b1, s1, c1, r1, e1, req1) = (
            barrier.clone(),
            store1.clone(),
            cfg.clone(),
            runner.clone(),
            env.clone(),
            make_req(),
        );
        let task1 = tokio::spawn(async move {
            let clk = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
            b1.wait().await;
            start_workflow_session(req1, &c1, &s1, r1.as_ref(), e1.as_ref(), &clk).await
        });
        let (b2, s2, c2, r2, e2, req2) = (
            barrier,
            store2.clone(),
            cfg.clone(),
            runner.clone(),
            env.clone(),
            make_req(),
        );
        let task2 = tokio::spawn(async move {
            let clk = FakeClock::new(Timestamp::from_second(1_766_320_001).expect("ts"));
            b2.wait().await;
            start_workflow_session(req2, &c2, &s2, r2.as_ref(), e2.as_ref(), &clk).await
        });

        let out1 = task1.await.expect("join 1").expect("start 1");
        let out2 = task2.await.expect("join 2").expect("start 2");
        let started_count = usize::from(matches!(out1, StartSessionOutcome::StartedInRex { .. }))
            + usize::from(matches!(out2, StartSessionOutcome::StartedInRex { .. }));
        let focused_count =
            usize::from(matches!(out1, StartSessionOutcome::FocusedExisting { .. }))
                + usize::from(matches!(out2, StartSessionOutcome::FocusedExisting { .. }));
        assert_eq!(started_count, 1, "strictly one racing start may launch");
        assert_eq!(focused_count, 1, "second racing start must attach/focus");

        let rex_run_calls = runner
            .recorded()
            .into_iter()
            .filter(|spec| {
                spec.program == "rex" && spec.args.first().map(String::as_str) == Some("run")
            })
            .count();
        assert_eq!(rex_run_calls, 1, "only one external rex run may be spawned");

        // Launch failure on a new PR MUST release the reservation so retrying succeeds!
        let fail_runner = FakeRunner::default();
        fail_runner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        fail_runner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "[{\"id\":\"r-1\",\"name\":\"backend\"}]",
            "",
        );
        fail_runner.set_prefix_response("rex", &["run"], 1, "", "rex server busy");
        let pr2 = sample_pr("acme/api#119", "Jonas", false, PrLifecycleState::Open);
        let fail_req = StartSessionRequest {
            pr_key: pr2.key.clone(),
            workflow: WorkflowKind::Attack,
            picker_override: None,
            finish_override: None,
            team_key: Some("API".to_owned()),
            pull_request: Some(pr2),
            viewer: Some(viewer),
            skills_override: None,
        };
        let err = start_workflow_session(
            fail_req.clone(),
            &cfg,
            &store1,
            &fail_runner,
            env.as_ref(),
            &clock,
        )
        .await
        .expect_err("failed rex run must error");
        assert!(matches!(err, AgentError::LaunchFailed(_)));
        assert!(
            store1
                .load_sessions()
                .await
                .expect("sessions")
                .iter()
                .all(|s| s.pr_key != fail_req.pr_key),
            "failed launch must release its SQLite reservation"
        );
        // Retry succeeds cleanly with healthy runner.
        let retry = start_workflow_session(
            fail_req,
            &cfg,
            &store1,
            runner.as_ref(),
            env.as_ref(),
            &clock,
        )
        .await
        .expect("retry after released reservation");
        assert!(matches!(retry, StartSessionOutcome::StartedInRex { .. }));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn stop_routes_rex_hosted_claude_and_grok_to_rex_block_close_and_keeps_active_on_failure()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("stop-routing.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = FakeClock::new(now);

        // 1. Rex-hosted Claude session (has BOTH rex_block_id AND external_session_id).
        let pr_claude = PrKey::parse("acme/web-app#95").expect("key");
        let claude_rex_sess = StoredSession {
            session_id: "claude:acme/web-app#95:rex-1".to_owned(),
            pr_key: pr_claude.clone(),
            provider: AgentProvider::Claude,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("11111111-1111-4111-8111-111111111111".to_owned()),
            rex_block_id: Some("blk-claude-1".to_owned()),
            activity: Some(AgentActivity::Working),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        };
        store
            .upsert_session(claude_rex_sess.clone())
            .await
            .expect("upsert claude rex");

        let env = StubEnv {
            binaries: BTreeSet::from([
                "claude".to_owned(),
                "grok".to_owned(),
                "tmux".to_owned(),
                "rex".to_owned(),
            ]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response(
            "rex",
            &["whoami", "--json"],
            0,
            "{\"session_id\":\"session:01a2-web\",\"window_id\":\"window:01a2-w1\",\"block_id\":\"blk-claude-1\"}",
            "",
        );
        runner.set_response(
            "rex",
            &["block", "close", "-s", "session:01a2-web", "blk-claude-1"],
            0,
            "",
            "",
        );

        let stopped_claude = stop_session_by_id(
            &store,
            &SessionTarget {
                session_id: claude_rex_sess.session_id.clone(),
                pr_key: pr_claude,
            },
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("stop Rex-hosted Claude");
        assert!(stopped_claude.session.stopped);
        let calls = runner.recorded();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].program, "rex");
        assert_eq!(calls[0].args, vec!["whoami", "--json"]);
        assert!(
            calls[0]
                .env_overrides
                .contains(&("REX_BLOCK".to_owned(), "blk-claude-1".to_owned()))
        );
        assert_eq!(calls[1].program, "rex");
        assert_eq!(
            calls[1].args,
            vec!["block", "close", "-s", "session:01a2-web", "blk-claude-1"]
        );
        assert!(calls[1].env_removals.iter().any(|k| k == "REX_BLOCK"));

        // 2. Rex-hosted Grok session WITH tmux on PATH -> MUST invoke `rex block close`, NEVER `grok persist stop`.
        let pr_grok = PrKey::parse("acme/api#118").expect("key");
        let grok_rex_sess = StoredSession {
            session_id: "grok:acme/api#118:rex-2".to_owned(),
            pr_key: pr_grok.clone(),
            provider: AgentProvider::Grok,
            role: Role::Reviewer,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("22222222-2222-4222-8222-222222222222".to_owned()),
            rex_block_id: Some("blk-grok-2".to_owned()),
            activity: Some(AgentActivity::Reviewing),
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        };
        store
            .upsert_session(grok_rex_sess.clone())
            .await
            .expect("upsert grok rex");

        let grok_runner = FakeRunner::default();
        // First simulate external termination failure -> SQLite session MUST remain active!
        grok_runner.set_response(
            "rex",
            &["block", "close", "blk-grok-2"],
            1,
            "",
            "IPC connection refused",
        );
        let grok_target = SessionTarget {
            session_id: grok_rex_sess.session_id.clone(),
            pr_key: pr_grok.clone(),
        };
        let fail_err = stop_session_by_id(&store, &grok_target, &grok_runner, &env, &clock)
            .await
            .expect_err("failed external stop must return retryable error");
        assert!(matches!(fail_err, AgentError::StopFailed(_)));
        let still_active = store
            .load_session(grok_rex_sess.session_id.clone())
            .await
            .expect("load")
            .expect("exists");
        assert!(
            !still_active.stopped,
            "SQLite session must remain active when external termination fails"
        );
        assert!(
            grok_runner.recorded().iter().all(|c| c.program == "rex"),
            "must never invoke grok persist stop for Rex-hosted Grok"
        );

        // Retry after Rex recovers -> succeeds and marks SQLite stopped.
        grok_runner.set_response("rex", &["block", "close", "blk-grok-2"], 0, "", "");
        let retried = stop_session_by_id(&store, &grok_target, &grok_runner, &env, &clock)
            .await
            .expect("retry stop succeeds");
        assert!(retried.session.stopped);

        // 3. Non-Rex background Claude session whose external session is already gone -> marks stopped with note.
        let pr_bg = PrKey::parse("acme/design-kit#64").expect("key");
        let bg_sess = StoredSession {
            session_id: "claude:acme/design-kit#64:bg-1".to_owned(),
            pr_key: pr_bg.clone(),
            provider: AgentProvider::Claude,
            role: Role::Lander,
            finish_mode: FinishMode::Hold,
            external_session_id: Some("bg-gone-99".to_owned()),
            rex_block_id: None,
            activity: None,
            watching: false,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        };
        store.upsert_session(bg_sess.clone()).await.expect("upsert");
        let bg_runner = FakeRunner::default();
        bg_runner.set_response(
            "claude",
            &["stop", "bg-gone-99"],
            1,
            "",
            "session not found",
        );
        let bg_stopped = stop_session_by_id(
            &store,
            &SessionTarget {
                session_id: bg_sess.session_id,
                pr_key: pr_bg,
            },
            &bg_runner,
            &env,
            &clock,
        )
        .await
        .expect("already-gone external session cleanly marks stopped");
        assert!(bg_stopped.session.stopped);
        assert!(bg_stopped.provider_note.is_some());
    }

    #[tokio::test]
    async fn start_workflow_fails_closed_on_missing_pr_inactive_pr_or_missing_viewer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("eligibility.db"))
            .await
            .expect("store");
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let cfg = sample_config();
        let env = StubEnv::default();
        let runner = FakeRunner::default();

        // 1. Missing PR metadata fails closed (never skips eligibility).
        let err_missing = start_workflow_session(
            StartSessionRequest {
                pr_key: PrKey::parse("acme/api#118").expect("key"),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: None,
                pull_request: None,
                viewer: Some(Viewer::new("Mina")),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect_err("missing PR metadata must fail closed");
        assert!(matches!(err_missing, AgentError::IneligibleWorkflow(_)));

        // 2. Merged PR fails unconditionally even when viewer is None!
        let merged_pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Merged);
        let err_merged = start_workflow_session(
            StartSessionRequest {
                pr_key: merged_pr.key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: None,
                pull_request: Some(merged_pr),
                viewer: None,
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect_err("merged PR must be rejected even without viewer");
        assert!(matches!(err_merged, AgentError::IneligibleWorkflow(_)));
        assert!(err_merged.to_string().contains("no longer open"));

        // 3. Open PR with missing viewer fails closed for Attack and Defend.
        let open_pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        for workflow in [WorkflowKind::Attack, WorkflowKind::Defend] {
            let err_viewer = start_workflow_session(
                StartSessionRequest {
                    pr_key: open_pr.key.clone(),
                    workflow,
                    picker_override: None,
                    finish_override: None,
                    team_key: None,
                    pull_request: Some(open_pr.clone()),
                    viewer: None,
                    skills_override: None,
                },
                &cfg,
                &store,
                &runner,
                &env,
                &clock,
            )
            .await
            .expect_err("missing viewer must fail closed");
            assert!(matches!(err_viewer, AgentError::IneligibleWorkflow(_)));
        }

        // 4. Fleche on non-bot PR fails closed even when viewer is None.
        let err_fleche = start_workflow_session(
            StartSessionRequest {
                pr_key: open_pr.key.clone(),
                workflow: WorkflowKind::Fleche,
                picker_override: None,
                finish_override: None,
                team_key: None,
                pull_request: Some(open_pr),
                viewer: None,
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect_err("fleche on non-bot PR must fail closed");
        assert!(matches!(err_fleche, AgentError::IneligibleWorkflow(_)));
    }

    #[tokio::test]
    async fn probe_all_providers_never_reports_ready_on_failed_auth_or_skill_inspection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let clock = FakeClock::new(Timestamp::from_second(1_766_320_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let _ = install_skills(
            &skill_env,
            &AgentProvider::ALL,
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let env = StubEnv {
            home: Some(home),
            xdg_data_home: Some(data.clone()),
            binaries: BTreeSet::from([
                "claude".to_owned(),
                "agy".to_owned(),
                "codex".to_owned(),
                "grok".to_owned(),
            ]),
            ..StubEnv::default()
        };

        // 1. Inconclusive/failed auth probes MUST report AuthCheckFailed with provider login remedies.
        let auth_fail_runner = FakeRunner::default();
        auth_fail_runner.set_response("claude", &["auth", "status"], 1, "", "unknown command");
        auth_fail_runner.set_timeout("agy", &["login", "--status"]);
        auth_fail_runner.set_response("codex", &["login", "status"], 1, "", "unrecognized");
        auth_fail_runner.set_timeout("grok", &["whoami", "--format", "json"]);

        let probes = probe_all_providers(&auth_fail_runner, &env, None).await;
        for (probe, expected_cmd) in
            probes
                .iter()
                .zip(["claude login", "agy login", "codex login", "grok login"])
        {
            assert!(!probe.is_ready(), "{} must not report Ready", probe.binary);
            assert!(
                matches!(probe.state, ProviderReadinessState::AuthCheckFailed { .. }),
                "expected AuthCheckFailed for {}, got {:?}",
                probe.binary,
                probe.state
            );
            assert!(
                probe.remedy.contains(expected_cmd),
                "remedy for {} should mention {expected_cmd}: {}",
                probe.binary,
                probe.remedy
            );
        }

        // 2. Corrupted skill manifest MUST report SkillsCheckFailed (never Ready).
        fs::write(data.join("riposte/skills-manifest.json"), "{corrupted-json").expect("corrupt");
        let ok_auth_runner = FakeRunner::default();
        ok_auth_runner.set_response("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        ok_auth_runner.set_response("agy", &["login", "--status"], 0, "Signed in", "");
        ok_auth_runner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        ok_auth_runner.set_response(
            "grok",
            &["whoami", "--format", "json"],
            0,
            "{\"authenticated\":true}",
            "",
        );

        let skill_err_probes = probe_all_providers(&ok_auth_runner, &env, None).await;
        for probe in &skill_err_probes {
            assert!(!probe.is_ready(), "{} must not report Ready", probe.binary);
            assert!(
                matches!(
                    probe.state,
                    ProviderReadinessState::SkillsCheckFailed { .. }
                ),
                "expected SkillsCheckFailed for {}, got {:?}",
                probe.binary,
                probe.state
            );
            assert!(probe.remedy.contains("riposte skills status"));
        }
    }

    #[derive(Debug)]
    struct GatedLaunchRunner {
        inner: FakeRunner,
        gate_program: String,
        gate_subcmd: String,
        entered: std::sync::Arc<tokio::sync::Notify>,
        release: std::sync::Arc<tokio::sync::Notify>,
        gated_once: std::sync::atomic::AtomicBool,
    }

    impl ProgramRunner for GatedLaunchRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            let should_gate = spec.program == self.gate_program
                && spec.args.first().map(String::as_str) == Some(self.gate_subcmd.as_str())
                && !self.gated_once.swap(true, Ordering::SeqCst);
            let entered = self.entered.clone();
            let release = self.release.clone();
            Box::pin(async move {
                if should_gate {
                    entered.notify_waiters();
                    release.notified().await;
                }
                self.inner.run(spec).await
            })
        }

        fn run_cancellable<'a>(
            &'a self,
            spec: &'a ProgramSpec,
            cancel: &'a tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            self.inner.run_cancellable(spec, cancel)
        }

        fn spawn_stream(
            &self,
            spec: &ProgramSpec,
        ) -> Result<crate::program::ProgramStream, ProgramError> {
            self.inner.spawn_stream(spec)
        }

        fn run_interactive_handoff<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            self.inner.run_interactive_handoff(spec)
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn stopping_during_in_flight_rex_launch_cancels_cleanly_without_orphaning_or_duplicates()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let api_dir = home.join("code/api");
        fs::create_dir_all(&api_dir).expect("mkdir");
        let store = SqliteStore::open(dir.path().join("cancel-inflight.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = FakeClock::new(now);

        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let assets = load_embedded_skills();
        crate::skills::install_skills(
            &skill_env,
            &[AgentProvider::Codex],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install codex skills");

        let cfg = sample_config();
        let env = std::sync::Arc::new(StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([api_dir]),
            binaries: BTreeSet::from(["codex".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "blk-parent".to_owned())]),
            ..StubEnv::default()
        });

        let inner = FakeRunner::default();
        inner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        inner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "[{\"id\":\"r-1\",\"name\":\"backend\"}]",
            "",
        );
        inner.set_prefix_response(
            "rex",
            &["run"],
            0,
            "{\"block_id\":\"blk-codex-cancelled\"}",
            "",
        );
        inner.set_response(
            "rex",
            &["block", "close", "-s", "r-1", "blk-codex-cancelled"],
            0,
            "",
            "",
        );

        let entered = std::sync::Arc::new(tokio::sync::Notify::new());
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let runner = std::sync::Arc::new(GatedLaunchRunner {
            inner,
            gate_program: "rex".to_owned(),
            gate_subcmd: "run".to_owned(),
            entered: entered.clone(),
            release: release.clone(),
            gated_once: std::sync::atomic::AtomicBool::new(false),
        });

        let pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        let viewer = Viewer {
            login: "Mina".to_owned(),
            teams: Vec::new(),
        };
        let make_req = || StartSessionRequest {
            pr_key: pr.key.clone(),
            workflow: WorkflowKind::Attack,
            picker_override: None,
            finish_override: None,
            team_key: Some("API".to_owned()),
            pull_request: Some(pr.clone()),
            viewer: Some(viewer.clone()),
            skills_override: None,
        };

        // 1. Start Codex in Rex and wait until `rex run` is suspended mid-flight.
        let entered_wait = entered.notified();
        let start_store = store.clone();
        let start_cfg = cfg.clone();
        let start_runner = runner.clone();
        let start_env = env.clone();
        let start_req = make_req();
        let start_task = tokio::spawn(async move {
            let clk = FakeClock::new(now);
            start_workflow_session(
                start_req,
                &start_cfg,
                &start_store,
                start_runner.as_ref(),
                start_env.as_ref(),
                &clk,
            )
            .await
        });
        entered_wait.await;

        // Reservation must be explicitly Pending before `rex run` completes.
        let pending_sessions = store.load_sessions().await.expect("load sessions");
        assert_eq!(pending_sessions.len(), 1);
        let pending = &pending_sessions[0];
        assert_eq!(pending.launch_state, SessionLaunchState::Pending);
        assert!(!pending.stopped);
        assert!(pending.rex_block_id.is_none());

        // 2. Concurrent `stop_session_by_id` marks the pending launch Cancelling without releasing
        //    the active PR slot prematurely.
        let stop_out = stop_session_by_id(
            &store,
            &SessionTarget {
                session_id: pending.session_id.clone(),
                pr_key: pr.key.clone(),
            },
            runner.as_ref(),
            env.as_ref(),
            &clock,
        )
        .await
        .expect("stop requests cancellation");
        assert!(!stop_out.session.stopped);
        assert_eq!(
            stop_out.session.launch_state,
            SessionLaunchState::Cancelling
        );
        assert!(stop_out.provider_note.is_some());

        // 3. While launch cancellation is still in flight, a second `start` MUST NOT spawn a
        //    duplicate agent.
        let dup_err = start_workflow_session(
            make_req(),
            &cfg,
            &store,
            runner.as_ref(),
            env.as_ref(),
            &clock,
        )
        .await
        .expect_err("duplicate start while cancelling must fail");
        assert!(matches!(dup_err, AgentError::LaunchFailed(_)));

        // 4. Release `rex run` -> finalization observes Cancelling, closes `blk-codex-cancelled`,
        //    marks the row stopped, and returns Err (NEVER Ok).
        release.notify_waiters();
        let start_err = start_task
            .await
            .expect("join start")
            .expect_err("cancelled launch must fail rather than returning Ok");
        assert!(matches!(start_err, AgentError::LaunchFailed(_)));

        let closed_block = runner.inner.recorded().into_iter().any(|spec| {
            spec.program == "rex"
                && spec.args == vec!["block", "close", "-s", "r-1", "blk-codex-cancelled"]
                && spec.env_removals.iter().any(|k| k == "REX_BLOCK")
        });
        assert!(
            closed_block,
            "finalization MUST close the newly spawned Rex block when cancelled mid-launch"
        );
        let after = store
            .load_session(pending.session_id.clone())
            .await
            .expect("load after")
            .expect("row exists");
        assert!(
            after.stopped,
            "cancelled launch row must be marked stopped after cleanup"
        );
        assert_eq!(after.rex_block_id.as_deref(), Some("blk-codex-cancelled"));

        // 5. After cleanup completes, starting a fresh session succeeds cleanly.
        let fresh = start_workflow_session(
            make_req(),
            &cfg,
            &store,
            runner.as_ref(),
            env.as_ref(),
            &clock,
        )
        .await
        .expect("fresh start after cancellation cleanup");
        assert!(matches!(fresh, StartSessionOutcome::StartedInRex { .. }));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn failed_cleanup_on_cancelled_launch_persists_block_id_for_retry_stop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let api_dir = home.join("code/api");
        fs::create_dir_all(&api_dir).expect("mkdir");
        let store = SqliteStore::open(dir.path().join("cancel-retry.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = FakeClock::new(now);

        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let assets = load_embedded_skills();
        crate::skills::install_skills(
            &skill_env,
            &[AgentProvider::Codex],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install codex skills");

        let cfg = sample_config();
        let env = std::sync::Arc::new(StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([api_dir]),
            binaries: BTreeSet::from(["codex".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "blk-parent".to_owned())]),
            ..StubEnv::default()
        });

        let inner = FakeRunner::default();
        inner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        inner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "[{\"id\":\"r-1\",\"name\":\"backend\"}]",
            "",
        );
        inner.set_prefix_response("rex", &["run"], 0, "{\"block_id\":\"blk-retry-close\"}", "");
        // Simulate transient Rex IPC failure during cancellation cleanup.
        inner.set_response(
            "rex",
            &["block", "close", "-s", "r-1", "blk-retry-close"],
            1,
            "",
            "rex IPC busy",
        );

        let entered = std::sync::Arc::new(tokio::sync::Notify::new());
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let runner = std::sync::Arc::new(GatedLaunchRunner {
            inner,
            gate_program: "rex".to_owned(),
            gate_subcmd: "run".to_owned(),
            entered: entered.clone(),
            release: release.clone(),
            gated_once: std::sync::atomic::AtomicBool::new(false),
        });

        let pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        let viewer = Viewer {
            login: "Mina".to_owned(),
            teams: Vec::new(),
        };
        let req = StartSessionRequest {
            pr_key: pr.key.clone(),
            workflow: WorkflowKind::Attack,
            picker_override: None,
            finish_override: None,
            team_key: Some("API".to_owned()),
            pull_request: Some(pr.clone()),
            viewer: Some(viewer),
            skills_override: None,
        };

        let entered_wait = entered.notified();
        let s_store = store.clone();
        let s_cfg = cfg.clone();
        let s_runner = runner.clone();
        let s_env = env.clone();
        let start_task = tokio::spawn(async move {
            let clk = FakeClock::new(now);
            start_workflow_session(
                req,
                &s_cfg,
                &s_store,
                s_runner.as_ref(),
                s_env.as_ref(),
                &clk,
            )
            .await
        });
        entered_wait.await;

        let pending = &store.load_sessions().await.expect("sessions")[0];
        let target = SessionTarget {
            session_id: pending.session_id.clone(),
            pr_key: pr.key.clone(),
        };
        stop_session_by_id(&store, &target, runner.as_ref(), env.as_ref(), &clock)
            .await
            .expect("cancel requested");

        release.notify_waiters();
        let err = start_task
            .await
            .expect("join")
            .expect_err("cleanup failure returns LaunchFailed");
        assert!(matches!(err, AgentError::LaunchFailed(_)));

        // Block ID MUST stay persisted on the still-active Cancelling row for retry stop.
        let kept = store
            .load_session(target.session_id.clone())
            .await
            .expect("load")
            .expect("exists");
        assert!(!kept.stopped);
        assert_eq!(kept.launch_state, SessionLaunchState::Cancelling);
        assert_eq!(kept.rex_block_id.as_deref(), Some("blk-retry-close"));

        // Retry `stop_session_by_id` once Rex recovers -> closes block and marks stopped.
        runner.inner.set_response(
            "rex",
            &["whoami", "--json"],
            0,
            "{\"session_id\":\"r-1\",\"window_id\":\"w-1\",\"block_id\":\"blk-retry-close\"}",
            "",
        );
        runner.inner.set_response(
            "rex",
            &["block", "close", "-s", "r-1", "blk-retry-close"],
            0,
            "",
            "",
        );
        let retried = stop_session_by_id(&store, &target, runner.as_ref(), env.as_ref(), &clock)
            .await
            .expect("retry stop closes persisted block");
        assert!(retried.session.stopped);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cancelled_rex_launch_without_block_id_or_with_ipc_socket_not_found_keeps_reservation()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let api_dir = home.join("code/api");
        fs::create_dir_all(&api_dir).expect("mkdir");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = FakeClock::new(now);

        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let assets = load_embedded_skills();
        crate::skills::install_skills(
            &skill_env,
            &[AgentProvider::Codex],
            &assets,
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install codex skills");

        let cfg = sample_config();
        let env = std::sync::Arc::new(StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([api_dir]),
            binaries: BTreeSet::from(["codex".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "blk-parent".to_owned())]),
            ..StubEnv::default()
        });
        let viewer = Viewer {
            login: "Mina".to_owned(),
            teams: Vec::new(),
        };

        // Case A: `rex run` exits 0 with empty stdout (no block_id). Cancelled launch MUST keep
        // `stopped = false` in `Cancelling` state and block duplicate starts.
        {
            let store = SqliteStore::open(dir.path().join("empty-stdout.db"))
                .await
                .expect("store");
            let inner = FakeRunner::default();
            inner.set_response("codex", &["login", "status"], 0, "Logged in", "");
            inner.set_response(
                "rex",
                &["ls", "--json"],
                0,
                "[{\"id\":\"r-1\",\"name\":\"backend\"}]",
                "",
            );
            inner.set_prefix_response("rex", &["run"], 0, "", "");

            let entered = std::sync::Arc::new(tokio::sync::Notify::new());
            let release = std::sync::Arc::new(tokio::sync::Notify::new());
            let runner = std::sync::Arc::new(GatedLaunchRunner {
                inner,
                gate_program: "rex".to_owned(),
                gate_subcmd: "run".to_owned(),
                entered: entered.clone(),
                release: release.clone(),
                gated_once: std::sync::atomic::AtomicBool::new(false),
            });

            let pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
            let make_req = || StartSessionRequest {
                pr_key: pr.key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(pr.clone()),
                viewer: Some(viewer.clone()),
                skills_override: None,
            };

            let entered_wait = entered.notified();
            let (s_store, s_cfg, s_runner, s_env, s_req) = (
                store.clone(),
                cfg.clone(),
                runner.clone(),
                env.clone(),
                make_req(),
            );
            let start_task = tokio::spawn(async move {
                let clk = FakeClock::new(now);
                start_workflow_session(
                    s_req,
                    &s_cfg,
                    &s_store,
                    s_runner.as_ref(),
                    s_env.as_ref(),
                    &clk,
                )
                .await
            });
            entered_wait.await;

            let pending = &store.load_sessions().await.expect("sessions")[0];
            let target = SessionTarget {
                session_id: pending.session_id.clone(),
                pr_key: pr.key.clone(),
            };
            stop_session_by_id(&store, &target, runner.as_ref(), env.as_ref(), &clock)
                .await
                .expect("cancel requested");

            release.notify_waiters();
            let err = start_task
                .await
                .expect("join")
                .expect_err("missing block id must fail cleanup");
            assert!(matches!(err, AgentError::LaunchFailed(_)));

            let kept = store
                .load_session(target.session_id)
                .await
                .expect("load")
                .expect("row exists");
            assert!(
                !kept.stopped,
                "missing Rex block ID must NOT mark session stopped"
            );
            assert_eq!(kept.launch_state, SessionLaunchState::Cancelling);

            // Duplicate start MUST stay blocked.
            let dup = start_workflow_session(
                make_req(),
                &cfg,
                &store,
                runner.as_ref(),
                env.as_ref(),
                &clock,
            )
            .await
            .expect_err("duplicate launch must stay blocked");
            assert!(matches!(dup, AgentError::LaunchFailed(_)));
        }

        // Case B: `rex block close` fails with "Rex IPC socket not found". Must NOT be mistaken
        // for an already-stopped target; reservation stays active and blocks duplicates.
        {
            let store = SqliteStore::open(dir.path().join("ipc-not-found.db"))
                .await
                .expect("store");
            let inner = FakeRunner::default();
            inner.set_response("codex", &["login", "status"], 0, "Logged in", "");
            inner.set_response(
                "rex",
                &["ls", "--json"],
                0,
                "[{\"id\":\"r-1\",\"name\":\"backend\"}]",
                "",
            );
            inner.set_prefix_response("rex", &["run"], 0, "{\"block_id\":\"blk-ipc-missing\"}", "");
            inner.set_response(
                "rex",
                &["block", "close", "-s", "r-1", "blk-ipc-missing"],
                1,
                "",
                "Rex IPC socket not found",
            );

            let entered = std::sync::Arc::new(tokio::sync::Notify::new());
            let release = std::sync::Arc::new(tokio::sync::Notify::new());
            let runner = std::sync::Arc::new(GatedLaunchRunner {
                inner,
                gate_program: "rex".to_owned(),
                gate_subcmd: "run".to_owned(),
                entered: entered.clone(),
                release: release.clone(),
                gated_once: std::sync::atomic::AtomicBool::new(false),
            });

            let pr = sample_pr("acme/api#119", "Jonas", false, PrLifecycleState::Open);
            let make_req = || StartSessionRequest {
                pr_key: pr.key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(pr.clone()),
                viewer: Some(viewer.clone()),
                skills_override: None,
            };

            let entered_wait = entered.notified();
            let (s_store, s_cfg, s_runner, s_env, s_req) = (
                store.clone(),
                cfg.clone(),
                runner.clone(),
                env.clone(),
                make_req(),
            );
            let start_task = tokio::spawn(async move {
                let clk = FakeClock::new(now);
                start_workflow_session(
                    s_req,
                    &s_cfg,
                    &s_store,
                    s_runner.as_ref(),
                    s_env.as_ref(),
                    &clk,
                )
                .await
            });
            entered_wait.await;

            let pending = &store.load_sessions().await.expect("sessions")[0];
            let target = SessionTarget {
                session_id: pending.session_id.clone(),
                pr_key: pr.key.clone(),
            };
            stop_session_by_id(&store, &target, runner.as_ref(), env.as_ref(), &clock)
                .await
                .expect("cancel requested");

            release.notify_waiters();
            let err = start_task
                .await
                .expect("join")
                .expect_err("IPC socket error must fail cleanup");
            assert!(matches!(err, AgentError::LaunchFailed(_)));

            let kept = store
                .load_session(target.session_id.clone())
                .await
                .expect("load")
                .expect("row exists");
            assert!(
                !kept.stopped,
                "Rex IPC socket not found must NOT release reservation"
            );
            assert_eq!(kept.launch_state, SessionLaunchState::Cancelling);
            assert_eq!(kept.rex_block_id.as_deref(), Some("blk-ipc-missing"));

            // Also verify direct infrastructure/unrelated error phrases and JSON null/empty outputs.
            assert_eq!(parse_rex_id_field("{}", &["block_id", "id"]), None);
            assert_eq!(
                parse_rex_id_field("{\"block_id\":null}", &["block_id", "id"]),
                None
            );
            assert_eq!(
                parse_rex_id_field("{\"block\":{}}", &["block_id", "id"]),
                None
            );
            assert_eq!(parse_rex_id_field("null", &["block_id", "id"]), None);
            assert_eq!(
                parse_rex_id_field("{\"block_id\":\"blk-ok-1\"}", &["block_id", "id"]).as_deref(),
                Some("blk-ok-1")
            );
            assert!(!is_already_gone_stop_output("", "Rex IPC socket not found"));
            assert!(!is_already_gone_stop_output(
                "",
                "helper process already exited"
            ));
            assert!(!is_already_gone_stop_output("", "rex: command not found"));
            assert!(!is_already_gone_stop_output(
                "",
                "no such file or directory: /tmp/rex.sock"
            ));
            assert!(!is_already_gone_stop_output("", "rex server not running"));
            assert!(is_already_gone_stop_output("", "session not found"));
            assert!(is_already_gone_stop_output("", "unknown block blk-1"));
            assert!(is_already_gone_stop_output("", "session already exited"));
            assert!(is_already_gone_stop_output("", "block already exited"));
            assert!(is_already_gone_stop_output(
                "",
                "Error: block target \"block:01a29d01-5f04-7be2-a498-8d8a91e98b64\" not found"
            ));
            assert!(is_already_gone_stop_output(
                "",
                "Error: block or window target \"block:01a29d01-5f04-7be2-a498-8d8a91e98b64\" not found"
            ));
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn rex_focus_resolves_target_session_and_window_for_sibling_tabs_in_same_session() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("rex-tabs.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");

        let pr_249 = PrKey::parse("acme/web-app#249").expect("key");
        let pr_252 = PrKey::parse("acme/web-app#252").expect("key");
        let block_249 = "block:01a29d01-2490-7249-8249-000000000249";
        let block_252 = "block:01a29d01-2520-7252-8252-000000000252";
        let session_web = "session:01a29d01-1111-7111-8111-111111111111";
        let window_252 = "window:01a29d01-2520-7252-8252-111111111252";

        for (id, pr_key, block_id) in [
            ("claude:acme/web-app#249:1", pr_249, block_249),
            ("claude:acme/web-app#252:1", pr_252.clone(), block_252),
        ] {
            store
                .upsert_session(StoredSession {
                    session_id: id.to_owned(),
                    pr_key,
                    provider: AgentProvider::Claude,
                    role: Role::Author,
                    finish_mode: FinishMode::Hold,
                    external_session_id: None,
                    rex_block_id: Some(block_id.to_owned()),
                    activity: None,
                    watching: true,
                    terminal_prompt: None,
                    stopped: false,
                    launch_state: SessionLaunchState::Active,
                    unexpected_exit_at: None,
                    heartbeat_at: Some(now),
                    state_changed_at: now,
                    created_at: now,
                    updated_at: now,
                })
                .await
                .expect("upsert");
        }

        // Riposte itself runs inside a separate `riposte` Rex session (`REX_BLOCK` differs).
        let env = StubEnv {
            binaries: BTreeSet::from(["rex".to_owned()]),
            vars: BTreeMap::from([(
                "REX_BLOCK".to_owned(),
                "block:01a29d01-0000-7000-8000-000000000001".to_owned(),
            )]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response(
            "rex",
            &["whoami", "--json"],
            0,
            &format!(
                "{{\"session_id\":\"{session_web}\",\"window_id\":\"{window_252}\",\"block_id\":\"{block_252}\"}}"
            ),
            "",
        );
        // Simulate real Rex failing `rex focus <block>` when `-s` is omitted across sessions.
        runner.set_response(
            "rex",
            &["focus", block_252],
            3,
            "",
            &format!("Error: block or window target \"{block_252}\" not found"),
        );
        runner.set_response("rex", &["focus", "-s", session_web, block_252], 0, "", "");
        runner.set_response(
            "rex",
            &[
                "do",
                "session.select",
                &format!("session_id={session_web}"),
                &format!("window_id={window_252}"),
            ],
            0,
            "",
            "",
        );

        let outcome = focus_or_attach_session_by_id(
            &store,
            Some(&sample_config()),
            &SessionTarget {
                session_id: "claude:acme/web-app#252:1".to_owned(),
                pr_key: pr_252,
            },
            &runner,
            &env,
        )
        .await
        .expect("focus #252 tab");

        assert!(
            matches!(
                outcome,
                AttachOutcome::FocusedRex { ref destination, .. } if destination == block_252
            ),
            "expected FocusedRex targeting #252 block, got {outcome:?}"
        );

        let calls = runner.recorded();
        assert_eq!(
            calls.len(),
            3,
            "happy path uses whoami, focus -s, session.select"
        );
        assert_eq!(calls[0].args, vec!["whoami", "--json"]);
        assert!(
            calls[0]
                .env_overrides
                .contains(&("REX_BLOCK".to_owned(), block_252.to_owned()))
        );
        assert_eq!(calls[1].args, vec!["focus", "-s", session_web, block_252]);
        assert!(calls[1].env_removals.iter().any(|k| k == "REX_BLOCK"));
        assert_eq!(
            calls[2].args,
            vec![
                "do".to_owned(),
                "session.select".to_owned(),
                format!("session_id={session_web}"),
                format!("window_id={window_252}"),
            ]
        );
        assert!(calls[2].env_removals.iter().any(|k| k == "REX_BLOCK"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn rex_focus_falls_back_to_block_ls_and_never_selects_session_when_block_missing_or_focus_fails()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SqliteStore::open(dir.path().join("rex-fallback.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let pr_key = PrKey::parse("acme/web-app#252").expect("key");
        let block_252 = "block:01a29d01-2520-7252-8252-000000000252";
        let actual_session = "session:01a29d01-9999-7999-8999-999999999999";
        let actual_window = "window:01a29d01-2520-7252-8252-111111111252";

        let session = StoredSession {
            session_id: "claude:acme/web-app#252:1".to_owned(),
            pr_key: pr_key.clone(),
            provider: AgentProvider::Claude,
            role: Role::Author,
            finish_mode: FinishMode::Hold,
            external_session_id: None,
            rex_block_id: Some(block_252.to_owned()),
            activity: None,
            watching: true,
            terminal_prompt: None,
            stopped: false,
            launch_state: SessionLaunchState::Active,
            unexpected_exit_at: None,
            heartbeat_at: Some(now),
            state_changed_at: now,
            created_at: now,
            updated_at: now,
        };
        store.upsert_session(session.clone()).await.expect("upsert");

        let env = StubEnv {
            binaries: BTreeSet::from(["rex".to_owned()]),
            ..StubEnv::default()
        };
        let target = SessionTarget {
            session_id: session.session_id.clone(),
            pr_key: pr_key.clone(),
        };

        // Case A: `whoami` returns a mismatched block_id (must be rejected) -> falls back to
        // `rex ls` + `rex block ls -s` and locates the block in a differently named session!
        {
            let runner = FakeRunner::default();
            runner.set_response(
                "rex",
                &["whoami", "--json"],
                0,
                "{\"session_id\":\"session:wrong\",\"window_id\":\"window:wrong\",\"block_id\":\"block:parent\"}",
                "",
            );
            runner.set_response(
                "rex",
                &["ls", "--json"],
                0,
                &format!(
                    "{{\"sessions\":[{{\"session_id\":\"session:web\",\"label\":\"web-app\"}},{{\"session_id\":\"{actual_session}\",\"label\":\"scratch\"}}]}}"
                ),
                "",
            );
            runner.set_response(
                "rex",
                &["block", "ls", "-s", "session:web", "--json"],
                0,
                "{\"blocks\":[{\"block_id\":\"block:other\",\"window_id\":\"window:other\"}]}",
                "",
            );
            runner.set_response(
                "rex",
                &["block", "ls", "-s", actual_session, "--json"],
                0,
                &format!(
                    "{{\"blocks\":[{{\"block_id\":\"{block_252}\",\"window_id\":\"{actual_window}\"}}]}}"
                ),
                "",
            );
            runner.set_response(
                "rex",
                &["focus", "-s", actual_session, block_252],
                0,
                "",
                "",
            );
            // Older client rejects `window_id` -> must retry once with `session_id` alone.
            runner.set_response(
                "rex",
                &[
                    "do",
                    "session.select",
                    &format!("session_id={actual_session}"),
                    &format!("window_id={actual_window}"),
                ],
                1,
                "",
                "unknown argument window_id",
            );
            runner.set_response(
                "rex",
                &[
                    "do",
                    "session.select",
                    &format!("session_id={actual_session}"),
                ],
                0,
                "",
                "",
            );

            let out = focus_or_attach_session_by_id(
                &store,
                Some(&sample_config()),
                &target,
                &runner,
                &env,
            )
            .await
            .expect("fallback focus succeeds");
            assert!(matches!(out, AttachOutcome::FocusedRex { .. }));
            assert!(
                runner
                    .recorded()
                    .iter()
                    .any(|spec| { spec.args == vec!["focus", "-s", actual_session, block_252] })
            );
        }

        // Case B: Block closed in Rex (not present in any session) -> MUST return FallbackHint
        // and MUST NEVER invoke `session.select` (which would jump to an unrelated tab).
        {
            let runner = FakeRunner::default();
            runner.set_response(
                "rex",
                &["whoami", "--json"],
                0,
                "{\"rex_version\":\"1.0.1\"}",
                "",
            );
            runner.set_response(
                "rex",
                &["ls", "--json"],
                0,
                "{\"sessions\":[{\"session_id\":\"session:web\",\"label\":\"web-app\"}]}",
                "",
            );
            runner.set_response(
                "rex",
                &["block", "ls", "-s", "session:web", "--json"],
                0,
                "{\"blocks\":[{\"block_id\":\"block:249\",\"window_id\":\"window:249\"}]}",
                "",
            );

            let out = focus_or_attach_session_by_id(
                &store,
                Some(&sample_config()),
                &target,
                &runner,
                &env,
            )
            .await
            .expect("missing block returns hint");
            assert!(matches!(out, AttachOutcome::FallbackHint { .. }));
            assert!(
                !runner
                    .recorded()
                    .iter()
                    .any(|spec| spec.args.iter().any(|a| a == "session.select")),
                "must never switch sessions when target block is gone"
            );
        }

        // Case C: `rex focus -s` fails (e.g., detached block) -> MUST NOT invoke `session.select`.
        {
            let runner = FakeRunner::default();
            runner.set_response(
                "rex",
                &["whoami", "--json"],
                0,
                &format!("{{\"session_id\":\"{actual_session}\",\"block_id\":\"{block_252}\"}}"),
                "",
            );
            runner.set_response(
                "rex",
                &["focus", "-s", actual_session, block_252],
                3,
                "",
                "Error: block is detached",
            );

            let out = focus_or_attach_session_by_id(
                &store,
                Some(&sample_config()),
                &target,
                &runner,
                &env,
            )
            .await
            .expect("failed focus returns hint");
            assert!(matches!(out, AttachOutcome::FallbackHint { .. }));
            assert!(
                !runner
                    .recorded()
                    .iter()
                    .any(|spec| spec.args.iter().any(|a| a == "session.select")),
                "must never call session.select after failed rex focus"
            );
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn rex_run_json_parses_real_colon_prefixed_block_ids_and_stop_closes_with_session_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let api_dir = home.join("code/api");
        fs::create_dir_all(&api_dir).expect("mkdir");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = FakeClock::new(now);

        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        crate::skills::install_skills(
            &skill_env,
            &[AgentProvider::Codex],
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let real_session = "session:01a29d01-2bde-7392-ab0f-722f450096af";
        let real_window = "window:01a29d01-2c22-7ca2-a56b-a68946e1f6c5";
        let real_block = "block:01a29d01-2c17-7e8e-9d58-17df7e823880";

        let env = StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([api_dir]),
            binaries: BTreeSet::from(["codex".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([(
                "REX_BLOCK".to_owned(),
                "block:01a29d01-0000-7000-8000-000000000001".to_owned(),
            )]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response("codex", &["login", "status"], 0, "Logged in", "");
        runner.set_response("rex", &["ls", "--json"], 0, "{\"sessions\":[]}", "");
        runner.set_prefix_response(
            "rex",
            &["new"],
            0,
            &format!(
                "{{\"session_id\":\"{real_session}\",\"initial_windows\":[{{\"window_id\":\"window:init\",\"block_ids\":[\"block:init\"],\"revision\":1}}]}}"
            ),
            "",
        );
        runner.set_prefix_response(
            "rex",
            &["run"],
            0,
            &format!(
                "{{\"window_id\":\"{real_window}\",\"block_ids\":[\"{real_block}\"],\"revision\":2}}"
            ),
            "",
        );
        runner.set_response(
            "rex",
            &["whoami", "--json"],
            0,
            &format!(
                "{{\"session_id\":\"{real_session}\",\"window_id\":\"{real_window}\",\"block_id\":\"{real_block}\"}}"
            ),
            "",
        );
        runner.set_response(
            "rex",
            &["block", "close", "-s", real_session, real_block],
            0,
            "",
            "",
        );

        let store = SqliteStore::open(dir.path().join("real-rex.db"))
            .await
            .expect("store");
        let pr = sample_pr("acme/api#118", "Jonas", false, PrLifecycleState::Open);
        let started = start_workflow_session(
            StartSessionRequest {
                pr_key: pr.key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(pr.clone()),
                viewer: Some(Viewer::new("Mina")),
                skills_override: None,
            },
            &sample_config(),
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("start in real Rex format");

        let (session_id, block_id) = match started {
            StartSessionOutcome::StartedInRex {
                session, block_id, ..
            } => (session.session_id, block_id),
            other => {
                assert!(
                    matches!(other, StartSessionOutcome::StartedInRex { .. }),
                    "expected StartedInRex, got {other:?}"
                );
                return;
            }
        };
        assert_eq!(block_id.as_deref(), Some(real_block));

        // Verify `rex run` targeted the created `session:<uuid>` directly.
        assert!(runner.recorded().iter().any(|spec| {
            spec.program == "rex"
                && spec.args.starts_with(&[
                    "run".to_owned(),
                    "--shell=none".to_owned(),
                    "-s".to_owned(),
                    real_session.to_owned(),
                ])
        }));

        // Verify `stop_session_by_id` resolves `real_session` via `whoami` and closes with `-s`.
        let stopped = stop_session_by_id(
            &store,
            &SessionTarget {
                session_id,
                pr_key: pr.key,
            },
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("stop real Rex block");
        assert!(stopped.session.stopped);
        assert!(runner.recorded().iter().any(|spec| {
            spec.program == "rex"
                && spec.args == vec!["block", "close", "-s", real_session, real_block]
                && spec.env_removals.iter().any(|k| k == "REX_BLOCK")
        }));
    }

    #[test]
    fn format_agent_tab_label_is_deterministic_aligned_and_bounded_to_128_ascii() {
        let attack_pr = PrKey::parse("acme/api#118").expect("key");
        let defend_pr = PrKey::parse("acme/web-app#249").expect("key");
        let fleche_pr = PrKey::parse("acme/design-kit#64").expect("key");

        assert_eq!(
            format_agent_tab_label(WorkflowKind::Attack, &attack_pr, true),
            "/attack acme/api#118"
        );
        assert_eq!(
            format_agent_tab_label(WorkflowKind::Defend, &defend_pr, true),
            "/defend acme/web-app#249"
        );
        assert_eq!(
            format_agent_tab_label(WorkflowKind::Fleche, &fleche_pr, true),
            "/fleche acme/design-kit#64"
        );

        assert_eq!(
            format_agent_tab_label(WorkflowKind::Attack, &attack_pr, false),
            "/attack api#118"
        );
        assert_eq!(
            format_agent_tab_label(WorkflowKind::Defend, &defend_pr, false),
            "/defend web-app#249"
        );
        assert_eq!(
            format_agent_tab_label(WorkflowKind::Fleche, &fleche_pr, false),
            "/fleche design-kit#64"
        );

        // Long owner + 100-char repo truncates ONLY repo in the middle with `~`, preserving
        // workflow prefix, owner (when enabled), `#`, and full PR number within 128 chars.
        let long_owner = "a".repeat(39);
        let long_repo = format!("start-{}-end", "r".repeat(90));
        let long_key = PrKey::new(long_owner.clone(), long_repo, 987_654).expect("valid key");
        let truncated = format_agent_tab_label(WorkflowKind::Defend, &long_key, true);
        assert!(truncated.len() <= MAX_AGENT_TAB_LABEL_LEN);
        assert!(truncated.starts_with(&format!("/defend {long_owner}/")));
        assert!(truncated.ends_with("#987654"));
        assert!(truncated.contains('~'));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn desktop_owns_new_launches_and_closes_only_the_matching_session() {
        use crate::backend::{
            ActionOutcome, LiveBackend, LiveBackendConfig, UiBackend, UserAction,
        };
        use crate::{
            config::ConfigReloader, github::FixtureReader, host::NoopHost, store::StoredSnapshot,
        };
        use std::sync::Arc;
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let repo = dir.path().join("web-app");
        std::fs::create_dir_all(&repo).expect("repo");
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            format!(
                r#"
owners = ["acme"]
[[repo]]
name = "acme/web-app"
folder = '{}'
"#,
                repo.display()
            ),
        )
        .expect("config");

        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = Arc::new(FakeClock::new(now));
        let skills = SkillEnv::new(Some(home.clone()), None, None);
        install_skills(
            &skills,
            &[AgentProvider::Claude],
            &load_embedded_skills(),
            clock.as_ref(),
            true,
            |_, _| Ok(true),
        )
        .expect("skills");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let pr = sample_pr("acme/web-app#250", "jonas", false, PrLifecycleState::Open);
        let pr_key = pr.key.clone();
        store
            .upsert_snapshot(StoredSnapshot {
                pr,
                overview_fingerprint: "fp".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("cache");
        let env = StubEnv {
            home: Some(home),
            dirs: BTreeSet::from([repo.clone()]),
            binaries: BTreeSet::from(["claude".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "block:local".to_owned())]),
            ..StubEnv::default()
        };
        let runner = Arc::new(FakeRunner::default());
        runner.set_response("claude", &["auth", "status"], 0, r#"{"loggedIn":true}"#, "");
        let viewer = Viewer::new("jonas");
        let mut cfg = LiveBackendConfig::new(
            store.clone(),
            ConfigReloader::load(&path).expect("config"),
            Arc::new(FixtureReader::new(viewer.clone())),
            runner.clone(),
            Arc::new(env),
            Arc::new(NoopHost::default()),
            clock,
            jiff::tz::TimeZone::UTC,
        );
        cfg.initial_viewer = viewer;
        cfg.session_host = SessionHost::Embedded;
        cfg.auto_start_network_refresh = false;
        cfg.liveness_polling_enabled = false;
        cfg.emit_terminal_escapes = false;
        let backend = LiveBackend::start(cfg).await.expect("start");
        let result = backend
            .dispatch(UserAction::StartWorkflow {
                pr_key: pr_key.clone(),
                workflow: WorkflowKind::Defend,
                provider_override: Some(AgentProvider::Claude),
                finish_override: Some(FinishMode::Hold),
            })
            .await
            .expect("dispatch");
        let (session, spec) = match result {
            ActionOutcome::InteractiveHandoff { session, spec } => Some((session, spec)),
            _ => None,
        }
        .expect("desktop must bypass Rex and background launch");
        assert_eq!(spec.program, "claude");
        assert_eq!(spec.cwd.as_ref(), Some(&repo));
        assert!(
            spec.args
                .iter()
                .any(|arg| arg == "/defend acme/web-app#250")
        );
        let target = SessionTarget {
            pr_key,
            session_id: session.session_id.clone(),
        };
        let unrelated = SessionTarget {
            session_id: "another-session".to_owned(),
            ..target.clone()
        };
        backend
            .dispatch(UserAction::EmbeddedClosed {
                target: unrelated,
                unexpected: true,
            })
            .await
            .expect("detach");
        assert!(
            !store
                .load_session(session.session_id.clone())
                .await
                .expect("read")
                .expect("present")
                .stopped
        );
        backend
            .dispatch(UserAction::EmbeddedClosed {
                target,
                unexpected: true,
            })
            .await
            .expect("exit");
        assert!(
            store
                .load_session(session.session_id)
                .await
                .expect("read")
                .expect("present")
                .unexpected_exit_at
                .is_some()
        );
        assert!(!runner.recorded().iter().any(|c| c.program == "rex"));
        backend.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn rex_launch_sets_label_renames_window_passes_claude_name_and_probes_complete_inventory()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = dir.path().join("web-app");
        std::fs::create_dir_all(&repo_dir).expect("mkdir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let clock = FakeClock::new(now);

        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        crate::skills::install_skills(
            &skill_env,
            &[AgentProvider::Claude],
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let mut cfg = Config::parse_str(
            &format!(
                r#"
owners = ["acme"]

[look]
agent_tab_owner = false

[[repo]]
name = "acme/web-app"
folder = "{}"
rex_session = "web-app"
"#,
                repo_dir.display()
            ),
            Path::new("/tmp/config.toml"),
        )
        .expect("config");
        cfg.agent.default = AgentProvider::Claude;

        let env = StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "block:riposte-self".to_owned())]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "{\"sessions\":[{\"id\":\"session:s1\",\"name\":\"web-app\"}]}",
            "",
        );
        runner.set_prefix_response(
            "rex",
            &["run"],
            0,
            "{\"window_id\":\"window:w249\",\"block_ids\":[\"block:b249\"]}",
            "",
        );
        // Simulate rename failure -> must NEVER fail or duplicate launch!
        runner.set_prefix_response("rex", &["window", "rename"], 1, "", "unsupported");

        let mut pr = sample_pr("acme/web-app#249", "jonas", false, PrLifecycleState::Open);
        pr.title = "Ignore hostile title \x1b[31m$(rm -rf /)".to_owned();
        let started = start_workflow_session(
            StartSessionRequest {
                pr_key: pr.key.clone(),
                workflow: WorkflowKind::Defend,
                picker_override: None,
                finish_override: None,
                team_key: None,
                pull_request: Some(pr),
                viewer: Some(Viewer::new("jonas")),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("launch succeeds even if rename fails");
        assert!(matches!(started, StartSessionOutcome::StartedInRex { .. }));

        let calls = runner.recorded();
        let rex_run = calls
            .iter()
            .find(|c| c.program == "rex" && c.args.first().map(String::as_str) == Some("run"))
            .expect("rex run recorded");
        let label_pos = rex_run
            .args
            .iter()
            .position(|a| a == "--label")
            .expect("--label present");
        assert_eq!(rex_run.args[label_pos + 1], "/defend web-app#249");
        assert!(
            rex_run
                .args
                .windows(2)
                .any(|w| w[0] == "--name" && w[1] == "/defend web-app#249"),
            "Claude launch must include --name with deterministic label: {:?}",
            rex_run.args
        );
        assert!(
            !rex_run
                .args
                .iter()
                .any(|a| a.contains("hostile") || a.contains("rm -rf")),
            "hostile PR title must never enter launch arguments"
        );
        assert!(calls.iter().any(|c| {
            c.program == "rex"
                && c.args
                    == vec![
                        "window",
                        "rename",
                        "-s",
                        "session:s1",
                        "window:w249",
                        "/defend web-app#249",
                    ]
        }));

        // Complete Rex inventory probe succeeds vs partial failure returns None.
        let inv_runner = FakeRunner::default();
        inv_runner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "{\"sessions\":[{\"id\":\"session:s1\",\"name\":\"web-app\"},{\"id\":\"session:s2\",\"name\":\"api\"}]}",
            "",
        );
        inv_runner.set_response(
            "rex",
            &["block", "ls", "-s", "session:s1", "--json"],
            0,
            "{\"blocks\":[{\"block_id\":\"block:b249\",\"window_id\":\"window:w249\"}]}",
            "",
        );
        inv_runner.set_response(
            "rex",
            &["block", "ls", "-s", "session:s2", "--json"],
            0,
            "{\"blocks\":[]}",
            "",
        );
        let live = probe_rex_live_blocks(&inv_runner, "rex")
            .await
            .expect("complete inventory");
        assert!(live.contains("block:b249"));

        inv_runner.set_response(
            "rex",
            &["block", "ls", "-s", "session:s2", "--json"],
            1,
            "",
            "ipc timeout",
        );
        assert!(
            probe_rex_live_blocks(&inv_runner, "rex").await.is_none(),
            "incomplete inventory must return None so disappearance is never inferred"
        );

        // Claude native status strict parser distinguishes valid empty array from errors and
        // treats `done` as non-terminal while `exited` is terminal.
        let adapter = ClaudeAdapter;
        assert_eq!(adapter.parse_status_json_strict("[]"), Some(vec![]));
        assert_eq!(adapter.parse_status_json_strict("not-json"), None);
        let parsed = adapter
            .parse_status_json_strict(
                r#"[{"id":"s1","status":"done"},{"id":"s2","status":"exited"}]"#,
            )
            .expect("valid json");
        assert!(!parsed[0].stopped);
        assert!(parsed[1].stopped);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn start_workflow_clamps_pre_upgrade_cached_detailed_pr_to_hold_on_auto_team() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_dir = dir.path().join("api");
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&repo_dir).expect("repo dir");
        let store = SqliteStore::open(dir.path().join("riposte.db"))
            .await
            .expect("store");
        let clock = FakeClock::new(Timestamp::from_second(1_766_350_000).expect("ts"));
        let skill_env = SkillEnv::new(Some(home.clone()), None, Some(data.clone()));
        let _ = install_skills(
            &skill_env,
            &[AgentProvider::Claude],
            &load_embedded_skills(),
            &clock,
            true,
            |_, _| Ok(true),
        )
        .expect("install skills");

        let cfg = Config::parse_str(
            &format!(
                r#"
owners = ["acme"]

[[team]]
key = "API"
repos = ["acme/api"]
finish = "auto"

[[repo]]
name = "acme/api"
folder = "{}"
rex_session = "api"
"#,
                repo_dir.display()
            ),
            Path::new("/tmp/config.toml"),
        )
        .expect("config");

        let env = StubEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned(), "rex".to_owned()]),
            vars: BTreeMap::from([("REX_BLOCK".to_owned(), "block:riposte-self".to_owned())]),
            ..StubEnv::default()
        };
        let runner = FakeRunner::default();
        runner.set_response("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set_response(
            "rex",
            &["ls", "--json"],
            0,
            "{\"sessions\":[{\"id\":\"session:s1\",\"name\":\"api\"}]}",
            "",
        );
        runner.set_prefix_response(
            "rex",
            &["run"],
            0,
            "{\"window_id\":\"window:w1\",\"block_ids\":[\"block:b1\"]}",
            "",
        );
        runner.set_prefix_response("rex", &["window", "rename"], 0, "", "");

        // Pre-upgrade cached detailed snapshot: detail_loaded = true, author_association = None,
        // is_cross_repository = false. Must fail closed to Hold even on an `auto` team!
        let mut legacy_cached = sample_pr("acme/api#301", "aiko", false, PrLifecycleState::Open);
        legacy_cached.detail_loaded = true;
        legacy_cached.author_association = None;
        legacy_cached.is_cross_repository = false;

        let started = start_workflow_session(
            StartSessionRequest {
                pr_key: legacy_cached.key.clone(),
                workflow: WorkflowKind::Attack,
                picker_override: None,
                finish_override: None,
                team_key: Some("API".to_owned()),
                pull_request: Some(legacy_cached),
                viewer: Some(Viewer::new("jonas")),
                skills_override: None,
            },
            &cfg,
            &store,
            &runner,
            &env,
            &clock,
        )
        .await
        .expect("launch succeeds clamped to Hold");
        let StartSessionOutcome::StartedInRex { session, .. } = started else {
            assert!(
                matches!(started, StartSessionOutcome::StartedInRex { .. }),
                "expected StartedInRex, got {started:?}"
            );
            return;
        };
        assert_eq!(session.finish_mode, FinishMode::Hold);
        let rex_run = runner
            .recorded()
            .into_iter()
            .find(|c| c.program == "rex" && c.args.first().map(String::as_str) == Some("run"))
            .expect("rex run recorded");
        assert!(
            !rex_run.args.iter().any(|a| a.contains("--auto")),
            "clamped launch must not pass --auto: {:?}",
            rex_run.args
        );
    }
}
