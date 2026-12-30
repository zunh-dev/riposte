//! TOML configuration loading, line-precise validation with suggestions, keymap rules, and live
//! reload with automatic-finish exposure tracking.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use jiff::civil::Date;
use riposte_core::agent::{AgentProvider, FinishMode};
pub use riposte_core::alert::QuietWindow;
use riposte_core::board::{DEFAULT_RESPOND_WITHIN_SECS, TeamRule, assign_team};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::PrKey;
pub use riposte_core::pull::{is_valid_github_login, is_valid_github_owner};
use riposte_core::week::{Weekday, WorkHours, WorkingSchedule};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use toml_edit::{Document, Item, TableLike, Value};
use tracing::debug;

/// Embedded copy of `docs/configuration.md` served by `riposte config docs`.
pub const CONFIG_DOCS: &str = include_str!("../../../docs/configuration.md");

/// Minimum live-reload poll interval preventing busy-spinning (`50 ms`).
pub const MIN_RELOAD_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Default live-reload poll interval (`500 ms`, well within the 1-second reload guarantee).
pub const DEFAULT_RELOAD_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Maximum live-reload poll interval enforcing the 1-second reload guarantee (`docs/configuration.md`).
pub const MAX_RELOAD_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Default steady-state pull request refresh interval while focused (`30 s`).
pub const DEFAULT_REFRESH_FOCUSED_SECS: u64 = 30;

/// Minimum permitted focused refresh interval (`15 s`).
pub const MIN_REFRESH_FOCUSED_SECS: u64 = 15;

/// Maximum permitted focused refresh interval (`10 m`).
pub const MAX_REFRESH_FOCUSED_SECS: u64 = 600;

/// Default steady-state pull request refresh interval while unfocused (`2 m`).
pub const DEFAULT_REFRESH_UNFOCUSED_SECS: u64 = 120;

/// Minimum permitted unfocused refresh interval (`30 s`).
pub const MIN_REFRESH_UNFOCUSED_SECS: u64 = 30;

/// Maximum permitted unfocused refresh interval (`30 m`).
pub const MAX_REFRESH_UNFOCUSED_SECS: u64 = 1_800;

/// Default fallback GitHub polling interval for `riposte watch` (`1 m` / `60 s`).
pub const DEFAULT_WATCH_POLL_SECS: u64 = 60;

/// Minimum permitted `riposte watch` fallback polling interval (`15 s`).
pub const MIN_WATCH_POLL_SECS: u64 = 15;

/// Maximum permitted `riposte watch` fallback polling interval (`5 m`).
pub const MAX_WATCH_POLL_SECS: u64 = 300;

/// Default burst-settling quiet window for `riposte watch` comments and pushes (`1 m` / `60 s`).
pub const DEFAULT_WATCH_SETTLE_SECS: u64 = 60;

/// Minimum permitted `riposte watch` settling window (`0 s`, wakes immediately on comments/pushes).
pub const MIN_WATCH_SETTLE_SECS: u64 = 0;

/// Maximum permitted `riposte watch` settling window (`5 m`).
pub const MAX_WATCH_SETTLE_SECS: u64 = 300;

/// Default maximum cumulative burst-settling cap for `riposte watch` (`3 m`).
pub const DEFAULT_WATCH_MAX_SETTLE_SECS: u64 = 180;

/// Minimum permitted `riposte watch` maximum settling cap (`30 s`).
pub const MIN_WATCH_MAX_SETTLE_SECS: u64 = 30;

/// Maximum permitted `riposte watch` maximum settling cap (`15 m`).
pub const MAX_WATCH_MAX_SETTLE_SECS: u64 = 900;

/// Default auto-hide duration for in-app desktop floating toasts (`8 s`).
pub const DEFAULT_TOAST_DURATION_SECS: u64 = 8;

/// Minimum permitted auto-hide duration for in-app desktop floating toasts (`3 s`).
pub const MIN_TOAST_DURATION_SECS: u64 = 3;

/// Maximum permitted auto-hide duration for in-app desktop floating toasts (`60 s`).
pub const MAX_TOAST_DURATION_SECS: u64 = 60;

/// Error returned when resolving configuration or home paths.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigPathError {
    /// Neither `XDG_CONFIG_HOME` nor a home directory could be determined.
    #[error("could not determine configuration directory: neither XDG_CONFIG_HOME nor HOME is set")]
    MissingHomeDir,
}

/// Structured, line-precise configuration diagnostic surfaced to CLI and UI layers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiagnostic {
    /// Configuration file path where the mistake was found.
    pub file: PathBuf,
    /// Exact 1-based line number in `file`.
    pub line: usize,
    /// Human-readable reason describing the invalid setting or syntax mistake.
    pub message: String,
    /// Optional spelling or fix hint (for example, `Did you mean "respond_within"?`).
    pub suggestion: Option<String>,
}

impl fmt::Display for ConfigDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let clean_file = clean_single_line(&self.file.to_string_lossy());
        let clean_message = clean_single_line(&self.message);
        writeln!(f, "{clean_file} has a mistake:")?;
        match &self.suggestion {
            Some(hint) => {
                let clean_hint = clean_single_line(hint);
                write!(f, "  line {}: {}. {clean_hint}", self.line, clean_message)
            }
            None => write!(f, "  line {}: {}", self.line, clean_message),
        }
    }
}

/// Error returned when loading, reading, or validating configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Failed to resolve the configuration file path.
    #[error(transparent)]
    Path(#[from] ConfigPathError),
    /// Failed to read the configuration file from disk.
    #[error(
        "could not read configuration file {}: {}",
        clean_single_line(&path.to_string_lossy()),
        clean_single_line(&source.to_string())
    )]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying OS I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Configuration file had a syntax or semantic validation error.
    #[error("{0}")]
    Invalid(Box<ConfigDiagnostic>),
}

impl ConfigError {
    /// Returns the structured [`ConfigDiagnostic`] when this error is a validation/syntax mistake.
    pub fn diagnostic(&self) -> Option<&ConfigDiagnostic> {
        match self {
            Self::Invalid(diag) => Some(diag),
            Self::Path(_) | Self::Io { .. } => None,
        }
    }

    fn invalid(
        file: &Path,
        line: usize,
        message: impl Into<String>,
        suggestion: Option<String>,
    ) -> Self {
        Self::Invalid(Box::new(ConfigDiagnostic {
            file: file.to_path_buf(),
            line: line.max(1),
            message: clean_single_line(&message.into()),
            suggestion: suggestion.map(|hint| clean_single_line(&hint)),
        }))
    }
}

/// Resolves the active configuration path following XDG conventions:
/// 1. Explicit `override_path`, if supplied.
/// 2. `$XDG_CONFIG_HOME/riposte/config.toml`, if `XDG_CONFIG_HOME` is set and non-empty.
/// 3. `~/.config/riposte/config.toml`.
///
/// # Errors
/// Returns [`ConfigPathError::MissingHomeDir`] if neither `XDG_CONFIG_HOME` nor a home directory
/// can be resolved.
pub fn resolve_config_path(override_path: Option<&Path>) -> Result<PathBuf, ConfigPathError> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME");
    let home =
        std::env::var_os("HOME").or_else(|| std::env::home_dir().map(PathBuf::into_os_string));
    resolve_config_path_with_env(override_path, xdg.as_deref(), home.as_deref())
}

/// Deterministic, environment-injected variant of [`resolve_config_path`].
///
/// # Errors
/// Returns [`ConfigPathError::MissingHomeDir`] when `override_path`, `xdg_config_home`, and `home`
/// are all absent or empty.
pub fn resolve_config_path_with_env(
    override_path: Option<&Path>,
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Result<PathBuf, ConfigPathError> {
    if let Some(explicit) = override_path {
        return Ok(explicit.to_path_buf());
    }
    if let Some(xdg) = xdg_config_home
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("riposte").join("config.toml"));
    }
    if let Some(home_dir) = home
        && !home_dir.is_empty()
    {
        return Ok(PathBuf::from(home_dir)
            .join(".config")
            .join("riposte")
            .join("config.toml"));
    }
    Err(ConfigPathError::MissingHomeDir)
}

/// Expands a leading `~/` prefix in a configured repository folder against `home`.
pub fn expand_tilde(path: &str, home: Option<&Path>) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home_dir) = home
    {
        return home_dir.join(rest);
    }
    PathBuf::from(path)
}

/// Validated Riposte configuration loaded from `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// GitHub organizations or users whose repositories are tracked.
    pub owners: Vec<String>,
    /// Additional GitHub logins treated as package update bots alongside Renovate and Dependabot.
    pub update_bots: Vec<String>,
    /// Coding agent defaults (`[agent]`).
    pub agent: AgentConfig,
    /// Personal working schedule and response target (`[me]`).
    pub me: MeConfig,
    /// Configured teams in display/matching order (`[[team]]`).
    pub teams: Vec<TeamConfig>,
    /// Local repository clones (`[[repo]]`).
    pub repos: Vec<RepoConfig>,
    /// Notification and quiet-hour settings (`[alerts]`).
    pub alerts: AlertsConfig,
    /// Visual presentation flags (`[look]`).
    pub look: LookConfig,
    /// Desktop release update-check preferences (`[updates]`).
    #[serde(default)]
    pub updates: UpdatesConfig,
    /// Pull request refresh cadence preferences (`[refresh]`).
    #[serde(default)]
    pub refresh: RefreshConfig,
    /// Pull request watch polling and burst-settling preferences (`[watch]`).
    #[serde(default)]
    pub watch: WatchConfig,
    /// Effective focus-context keybindings (`[keys]`).
    pub keys: Keymap,
}

impl Config {
    /// Loads and validates a configuration file from `path`.
    ///
    /// # Errors
    /// Returns [`ConfigError::Io`] if reading fails or [`ConfigError::Invalid`] on syntax or
    /// validation mistakes.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let raw = fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse_str(&raw, path)
    }

    /// Parses and validates raw TOML text with exact file/line diagnostics.
    ///
    /// # Errors
    /// Returns [`ConfigError::Invalid`] describing the exact 1-based line and closest suggestion.
    pub fn parse_str(raw: &str, path: &Path) -> Result<Self, ConfigError> {
        parse_config_toml(raw, path)
    }

    /// Returns ordered team keys in configuration order.
    pub fn team_keys(&self) -> Vec<String> {
        self.teams.iter().map(|t| t.key.clone()).collect()
    }

    /// Converts configured teams into pure [`TeamRule`] values for `riposte-core::board`.
    pub fn team_rules(&self) -> Vec<TeamRule> {
        self.teams.iter().map(TeamConfig::to_team_rule).collect()
    }

    /// Returns the case-insensitively deduplicated union of configured repositories across
    /// `[[team]].repos` and `[[repo]].name`, preserving configuration order.
    pub fn configured_repos(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for team in &self.teams {
            for repo in &team.repos {
                if seen.insert(repo.to_ascii_lowercase()) {
                    out.push(repo.clone());
                }
            }
        }
        for repo in &self.repos {
            if seen.insert(repo.name.to_ascii_lowercase()) {
                out.push(repo.name.clone());
            }
        }
        out
    }

    /// Returns the case-insensitively deduplicated `[[repo]].name` entries marked
    /// `maintainer = true`, preserving configuration order.
    pub fn maintainer_repos(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for repo in &self.repos {
            if repo.maintainer && seen.insert(repo.name.to_ascii_lowercase()) {
                out.push(repo.name.clone());
            }
        }
        out
    }

    /// Returns all teams configured with `finish = "auto"`.
    pub fn auto_teams(&self) -> Vec<&TeamConfig> {
        self.teams
            .iter()
            .filter(|t| t.finish == FinishMode::Auto)
            .collect()
    }

    /// Finds the local `[[repo]]` mapping for a pull request, matching case-insensitively.
    pub fn repo_for(&self, pr_key: &PrKey) -> Option<&RepoConfig> {
        let slug = pr_key.repo_slug();
        self.repos
            .iter()
            .find(|r| r.name.eq_ignore_ascii_case(&slug))
    }

    /// Finds a configured team by key (ASCII case-insensitive).
    pub fn team_by_key(&self, key: &str) -> Option<&TeamConfig> {
        self.teams.iter().find(|t| t.key.eq_ignore_ascii_case(key))
    }

    /// Computes the effective finish mode for a pull request based on its assigned team,
    /// defaulting to [`FinishMode::Hold`] when unmatched.
    pub fn effective_finish(&self, pr_key: &PrKey, title: &str) -> FinishMode {
        let rules = self.team_rules();
        let Some(team_key) = assign_team(pr_key, title, &rules) else {
            return FinishMode::Hold;
        };
        self.team_by_key(&team_key)
            .map_or(FinishMode::Hold, |t| t.finish)
    }

    /// Resolves the coding agent provider and fallback chain according to documented precedence:
    /// explicit override -> `[[repo]].agent` -> `[[team]].agent` -> `[agent].default`.
    pub fn resolve_agent(
        &self,
        explicit: Option<AgentProvider>,
        pr_key: &PrKey,
        team_key: Option<&str>,
    ) -> AgentResolution {
        let mut chain: Vec<AgentCandidate> = Vec::with_capacity(4);

        if let Some(provider) = explicit {
            chain.push(AgentCandidate {
                provider,
                source: AgentResolutionSource::Explicit,
            });
        }
        if let Some(repo) = self.repo_for(pr_key)
            && let Some(provider) = repo.agent
        {
            chain.push(AgentCandidate {
                provider,
                source: AgentResolutionSource::Repo(repo.name.clone()),
            });
        }
        if let Some(key) = team_key
            && let Some(team) = self.team_by_key(key)
            && let Some(provider) = team.agent
        {
            chain.push(AgentCandidate {
                provider,
                source: AgentResolutionSource::Team(team.key.clone()),
            });
        }
        chain.push(AgentCandidate {
            provider: self.agent.default,
            source: AgentResolutionSource::Default,
        });

        let mut iter = chain.into_iter();
        let winner = iter.next().unwrap_or(AgentCandidate {
            provider: self.agent.default,
            source: AgentResolutionSource::Default,
        });
        let fallbacks = iter.collect();
        AgentResolution { winner, fallbacks }
    }

    /// Returns all unique configured coding agent providers referenced anywhere in this config
    /// (ordered canonically by [`AgentProvider`]).
    pub fn referenced_agents(&self) -> Vec<AgentProvider> {
        let mut set = BTreeSet::new();
        set.insert(self.agent.default);
        set.insert(self.agent.report);
        for team in &self.teams {
            if let Some(agent) = team.agent {
                set.insert(agent);
            }
        }
        for repo in &self.repos {
            if let Some(agent) = repo.agent {
                set.insert(agent);
            }
        }
        set.into_iter().collect()
    }

    /// Returns the set of team keys and repository slugs currently covered by `finish = "auto"`.
    pub fn auto_scopes(&self) -> AutoScopes {
        let mut teams = BTreeSet::new();
        let mut repos = BTreeSet::new();
        for team in &self.teams {
            if team.finish == FinishMode::Auto {
                teams.insert(team.key.clone());
                for repo in &team.repos {
                    repos.insert(repo.clone());
                }
            }
        }
        AutoScopes { teams, repos }
    }
}

/// Source level that determined a resolved coding agent provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentResolutionSource {
    /// Explicit CLI `--agent` flag or dashboard picker override.
    Explicit,
    /// Repository-level `[[repo]].agent` override.
    Repo(String),
    /// Team-level `[[team]].agent` override.
    Team(String),
    /// Global `[agent].default` setting.
    Default,
}

/// Single candidate in the provider resolution chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCandidate {
    /// Coding agent provider.
    pub provider: AgentProvider,
    /// Configuration level that supplied this provider.
    pub source: AgentResolutionSource,
}

/// Winning provider and remaining fallback chain for launching a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentResolution {
    /// Highest-precedence configured or explicitly chosen provider.
    pub winner: AgentCandidate,
    /// Remaining lower-precedence configured fallbacks in precedence order.
    pub fallbacks: Vec<AgentCandidate>,
}

/// `[agent]` configuration section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Default coding agent for `/attack`, `/defend`, and `/fleche`.
    pub default: AgentProvider,
    /// Coding agent used for drafting weekly reports (defaults to `default`).
    pub report: AgentProvider,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            default: AgentProvider::Claude,
            report: AgentProvider::Claude,
        }
    }
}

/// `[me]` personal working-time configuration section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeConfig {
    /// Working weekdays (`mon`..`sun`).
    pub work_days: Vec<Weekday>,
    /// Daily working-hours range within one calendar day.
    pub work_hours: WorkHours,
    /// Working-seconds threshold before a `NeedsYou` PR is marked overdue.
    pub respond_within_secs: u64,
    /// Local ISO dates (`YYYY-MM-DD`) excluded from working-hours calculations.
    pub days_off: Vec<Date>,
}

impl Default for MeConfig {
    fn default() -> Self {
        Self {
            work_days: Weekday::MON_TO_FRI.to_vec(),
            work_hours: WorkHours::default_window(),
            respond_within_secs: DEFAULT_RESPOND_WITHIN_SECS,
            days_off: Vec::new(),
        }
    }
}

impl MeConfig {
    /// Converts into `riposte-core`'s pure [`WorkingSchedule`].
    pub fn working_schedule(&self) -> WorkingSchedule {
        WorkingSchedule {
            work_days: self.work_days.clone(),
            work_hours: self.work_hours,
            days_off: self.days_off.clone(),
        }
    }
}

/// `[[team]]` configuration entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamConfig {
    /// Unique issue-key prefix matched in PR titles (for example, `"WEB"`).
    pub key: String,
    /// Fallback repository slugs (`"owner/repo"`).
    pub repos: Vec<String>,
    /// Team default finish mode (`"hold"` or `"auto"`).
    pub finish: FinishMode,
    /// Optional team-level coding agent override.
    pub agent: Option<AgentProvider>,
}

impl TeamConfig {
    /// Converts into `riposte-core`'s pure [`TeamRule`].
    pub fn to_team_rule(&self) -> TeamRule {
        TeamRule {
            key: self.key.clone(),
            repos: self.repos.clone(),
            finish: self.finish,
            agent: self.agent,
        }
    }
}

/// `[[repo]]` local checkout mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfig {
    /// Validated `owner/repo` slug.
    pub name: String,
    /// Local path to primary Git clone (starts with `/` or `~/`).
    pub folder: String,
    /// Rex session name (defaults to the repository name after `/`).
    pub rex_session: String,
    /// Optional repository-level coding agent override.
    pub agent: Option<AgentProvider>,
    /// Opt-in maintainer mode: discover all open PRs in this repo and treat landing as maintainer-owned.
    #[serde(default)]
    pub maintainer: bool,
}

/// Delivery routing for embedded agent terminal OSC notifications (`[alerts].agent_messages`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMessageAlerts {
    /// Ignore embedded agent terminal OSC notifications.
    Off,
    /// Record in Riposte's Notification Center and show floating toasts while focused (default).
    #[default]
    InApp,
    /// Deliver in-app while focused and mirror to the OS notification center while unfocused.
    All,
}

impl AgentMessageAlerts {
    /// All modes in display order.
    pub const ALL: [Self; 3] = [Self::Off, Self::InApp, Self::All];

    /// Canonical TOML string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::InApp => "in_app",
            Self::All => "all",
        }
    }

    /// Plain-English label for desktop Settings controls.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::InApp => "In-app",
            Self::All => "In-app & OS",
        }
    }
}

impl FromStr for AgentMessageAlerts {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "off" => Ok(Self::Off),
            "in_app" => Ok(Self::InApp),
            "all" => Ok(Self::All),
            _ => Err(()),
        }
    }
}

#[allow(clippy::unnecessary_wraps)] // Required by serde `#[serde(default = ...)]` for `Option<u64>`.
const fn default_toast_duration_secs() -> Option<u64> {
    Some(DEFAULT_TOAST_DURATION_SECS)
}

/// Formats `[alerts].toast_duration` (`None` -> `"stay"`, `Some(8)` -> `"8s"`).
pub fn format_toast_duration(secs: Option<u64>) -> String {
    secs.map_or_else(|| "stay".to_owned(), format_refresh_duration)
}

/// `[alerts]` notification settings.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertsConfig {
    /// Enable desktop/terminal notifications for interrupt events.
    pub notify: bool,
    /// Play a short audio cue on non-Rex terminals.
    pub sound: bool,
    /// Allow agent sessions to send notifications while dashboard is open.
    pub phone: bool,
    /// Optional quiet-hours window (may cross midnight).
    pub quiet: Option<QuietWindow>,
    /// Show floating notification popups while the desktop window is focused.
    #[serde(default = "default_true")]
    pub in_app: bool,
    /// Auto-hide duration in seconds for floating desktop popups (`None` = stay until dismissed).
    #[serde(default = "default_toast_duration_secs")]
    pub toast_duration_secs: Option<u64>,
    /// Delivery mode for embedded agent terminal OSC notifications.
    #[serde(default)]
    pub agent_messages: AgentMessageAlerts,
}

impl AlertsConfig {
    /// Converts into `riposte-core`'s pure [`riposte_core::alert::AlertConfig`].
    pub const fn to_core_alert_config(&self) -> riposte_core::alert::AlertConfig {
        riposte_core::alert::AlertConfig {
            notify: self.notify,
            sound: self.sound,
            phone: self.phone,
            quiet: self.quiet,
        }
    }
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            notify: true,
            sound: true,
            phone: false,
            quiet: None,
            in_app: true,
            toast_duration_secs: Some(DEFAULT_TOAST_DURATION_SECS),
            agent_messages: AgentMessageAlerts::InApp,
        }
    }
}

const fn default_true() -> bool {
    true
}

/// `[look]` appearance flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookConfig {
    /// Display fixed 2-cell emojis alongside plain-English labels.
    pub emoji: bool,
    /// Highlight PRs briefly when they move between groups.
    pub motion: bool,
    /// Include repository owner in new agent tab names (`true`: `/defend acme/web-app#249`,
    /// `false`: `/defend web-app#249`).
    #[serde(default = "default_true")]
    pub agent_tab_owner: bool,
}

impl Default for LookConfig {
    fn default() -> Self {
        Self {
            emoji: true,
            motion: true,
            agent_tab_owner: true,
        }
    }
}

/// `[updates]` desktop release-check preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdatesConfig {
    /// Allow the desktop app to check GitHub Releases at most once every 24 hours.
    #[serde(default = "default_true")]
    pub check: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self { check: true }
    }
}

const fn default_refresh_focused_secs() -> u64 {
    DEFAULT_REFRESH_FOCUSED_SECS
}

const fn default_refresh_unfocused_secs() -> u64 {
    DEFAULT_REFRESH_UNFOCUSED_SECS
}

/// `[refresh]` pull request refresh cadence preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshConfig {
    /// Refresh interval while the dashboard window is focused (`15s`–`10m`, default `30s`).
    #[serde(default = "default_refresh_focused_secs")]
    pub focused_secs: u64,
    /// Refresh interval while the dashboard window is unfocused (`30s`–`30m`, default `2m`).
    #[serde(default = "default_refresh_unfocused_secs")]
    pub unfocused_secs: u64,
}

impl RefreshConfig {
    /// Focused refresh cadence as a [`Duration`].
    pub const fn focused_duration(&self) -> Duration {
        Duration::from_secs(self.focused_secs)
    }

    /// Unfocused refresh cadence as a [`Duration`].
    pub const fn unfocused_duration(&self) -> Duration {
        Duration::from_secs(self.unfocused_secs)
    }
}

impl Default for RefreshConfig {
    fn default() -> Self {
        Self {
            focused_secs: DEFAULT_REFRESH_FOCUSED_SECS,
            unfocused_secs: DEFAULT_REFRESH_UNFOCUSED_SECS,
        }
    }
}

const fn default_watch_poll_secs() -> u64 {
    DEFAULT_WATCH_POLL_SECS
}

const fn default_watch_settle_secs() -> u64 {
    DEFAULT_WATCH_SETTLE_SECS
}

const fn default_watch_max_settle_secs() -> u64 {
    DEFAULT_WATCH_MAX_SETTLE_SECS
}

/// `[watch]` pull request watch polling and burst-settling preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchConfig {
    /// Fallback GitHub polling interval when no event stream is active (`15s`–`5m`, default `1m`).
    #[serde(default = "default_watch_poll_secs")]
    pub poll_secs: u64,
    /// Quiet settling window after comments or pushes before waking (`0s`–`5m`, default `1m`).
    #[serde(default = "default_watch_settle_secs")]
    pub settle_secs: u64,
    /// Maximum cumulative burst-settling wait before waking (`30s`–`15m`, default `3m`).
    #[serde(default = "default_watch_max_settle_secs")]
    pub max_settle_secs: u64,
}

impl WatchConfig {
    /// Fallback GitHub polling interval as a [`Duration`].
    pub const fn poll_duration(&self) -> Duration {
        Duration::from_secs(self.poll_secs)
    }

    /// Quiet burst-settling window as a [`Duration`].
    pub const fn settle_duration(&self) -> Duration {
        Duration::from_secs(self.settle_secs)
    }

    /// Maximum cumulative burst-settling cap as a [`Duration`].
    pub const fn max_settle_duration(&self) -> Duration {
        Duration::from_secs(self.max_settle_secs)
    }
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            poll_secs: DEFAULT_WATCH_POLL_SECS,
            settle_secs: DEFAULT_WATCH_SETTLE_SECS,
            max_settle_secs: DEFAULT_WATCH_MAX_SETTLE_SECS,
        }
    }
}

/// Formats a refresh duration in seconds using concise `m`/`s` units (`30` -> `"30s"`,
/// `120` -> `"2m"`, `90` -> `"1m30s"`).
pub fn format_refresh_duration(secs: u64) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    match (mins, rem) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m{s}s"),
    }
}

/// Frontend-agnostic physical key representation for `[keys]` bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum KeyCode {
    /// Single case-sensitive printable character (never space or control characters).
    Char(char),
    /// Physical Enter / Return key (`"enter"`).
    Enter,
    /// Physical Space bar (`"space"`).
    Space,
    /// Tab key (`"tab"`).
    Tab,
    /// Shift+Tab key (`"backtab"`).
    BackTab,
    /// Up arrow (`"up"`).
    Up,
    /// Down arrow (`"down"`).
    Down,
    /// Left arrow (`"left"`).
    Left,
    /// Right arrow (`"right"`).
    Right,
    /// `PageUp` (`"pageup"`).
    PageUp,
    /// `PageDown` (`"pagedown"`).
    PageDown,
    /// Escape (`"esc"`).
    Esc,
}

impl KeyCode {
    /// Returns `true` for keys that must reach text fields during text entry (single chars and
    /// `space`).
    pub const fn is_text_entry_printable(self) -> bool {
        matches!(self, Self::Char(_) | Self::Space)
    }

    /// Canonical `[keys]` string representation.
    pub fn to_config_str(self) -> String {
        match self {
            Self::Char(ch) => ch.to_string(),
            Self::Enter => "enter".to_owned(),
            Self::Space => "space".to_owned(),
            Self::Tab => "tab".to_owned(),
            Self::BackTab => "backtab".to_owned(),
            Self::Up => "up".to_owned(),
            Self::Down => "down".to_owned(),
            Self::Left => "left".to_owned(),
            Self::Right => "right".to_owned(),
            Self::PageUp => "pageup".to_owned(),
            Self::PageDown => "pagedown".to_owned(),
            Self::Esc => "esc".to_owned(),
        }
    }
}

impl fmt::Display for KeyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_config_str())
    }
}

const NAMED_KEYS: [&str; 11] = [
    "enter", "space", "tab", "backtab", "up", "down", "left", "right", "pageup", "pagedown", "esc",
];

fn parse_key_code(raw: &str) -> Result<KeyCode, (String, Option<String>)> {
    match raw {
        "enter" => return Ok(KeyCode::Enter),
        "space" => return Ok(KeyCode::Space),
        "tab" => return Ok(KeyCode::Tab),
        "backtab" => return Ok(KeyCode::BackTab),
        "up" => return Ok(KeyCode::Up),
        "down" => return Ok(KeyCode::Down),
        "left" => return Ok(KeyCode::Left),
        "right" => return Ok(KeyCode::Right),
        "pageup" => return Ok(KeyCode::PageUp),
        "pagedown" => return Ok(KeyCode::PageDown),
        "esc" => return Ok(KeyCode::Esc),
        " " => {
            return Err((
                "space character must be written as the named key \"space\"".to_owned(),
                Some("Did you mean \"space\"?".to_owned()),
            ));
        }
        _ => {}
    }

    let mut chars = raw.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if ch.is_control() || ch.is_whitespace() {
            return Err((
                format!("key {raw:?} is a control or whitespace character"),
                None,
            ));
        }
        return Ok(KeyCode::Char(ch));
    }

    let lower = raw.to_ascii_lowercase();
    let suggestion =
        suggest_closest(&lower, &NAMED_KEYS).map(|best| format!("Did you mean \"{best}\"?"));
    Err((
        format!(
            "invalid key {raw:?}; expected a single character or one of {}",
            NAMED_KEYS.join(", ")
        ),
        suggestion,
    ))
}

/// Focus context governing which actions are simultaneously active (`docs/design.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusContext {
    /// Pull request list or details pane on the main board.
    Board,
    /// Weekly metrics and report view.
    Week,
    /// Calling-you-in agent question sheet.
    Question,
    /// Coding agent provider picker.
    Picker,
    /// Not-yet deferral sheet.
    NotYet,
    /// Commit-pinned go-ahead confirmation dialog.
    GoAhead,
    /// Session stop confirmation dialog.
    Stop,
    /// Free-form reply or note text editor.
    Editor,
    /// Live board find/filter text entry.
    Search,
    /// Full pinned automatic-finish warning notice.
    AutoNotice,
    /// General scrollable dialog (help, notice list).
    Dialog,
}

impl FocusContext {
    /// All 11 focus contexts in canonical order.
    pub const ALL: [Self; 11] = [
        Self::Board,
        Self::Week,
        Self::Question,
        Self::Picker,
        Self::NotYet,
        Self::GoAhead,
        Self::Stop,
        Self::Editor,
        Self::Search,
        Self::AutoNotice,
        Self::Dialog,
    ];

    /// Human-readable focus context name for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Week => "week",
            Self::Question => "question",
            Self::Picker => "picker",
            Self::NotYet => "not_yet",
            Self::GoAhead => "go_ahead",
            Self::Stop => "stop",
            Self::Editor => "editor",
            Self::Search => "search",
            Self::AutoNotice => "auto_notice",
            Self::Dialog => "dialog",
        }
    }

    /// Returns `true` when this context accepts arbitrary typed characters.
    pub const fn is_text_entry(self) -> bool {
        matches!(self, Self::Editor | Self::Search)
    }
}

/// Every configurable action name documented in `docs/design.md#default-keymap`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    /// Previous visible PR on board.
    Up,
    /// Next visible PR on board.
    Down,
    /// Previous team tab.
    PreviousTeam,
    /// Next team tab.
    NextTeam,
    /// Switch to `All` tab.
    Team0,
    /// Jump to team 1.
    Team1,
    /// Jump to team 2.
    Team2,
    /// Jump to team 3.
    Team3,
    /// Jump to team 4.
    Team4,
    /// Jump to team 5.
    Team5,
    /// Jump to team 6.
    Team6,
    /// Jump to team 7.
    Team7,
    /// Jump to team 8.
    Team8,
    /// Jump to team 9.
    Team9,
    /// Contextual main action on board.
    Main,
    /// Focus Details pane.
    Details,
    /// Start applicable workflow with explicit hold.
    Start,
    /// Start applicable workflow with explicit auto finish.
    StartAuto,
    /// Start flèche workflow with explicit hold.
    Fleche,
    /// Start flèche workflow with explicit auto finish.
    FlecheAuto,
    /// Open commit-pinned Go ahead review dialog.
    GoAhead,
    /// Open commit-pinned direct Merge dialog for an idle ready-to-merge author PR.
    Merge,
    /// Open Not yet sheet.
    NotYet,
    /// Open Stop session confirmation dialog.
    Stop,
    /// Open coding agent picker.
    PickAgent,
    /// Focus or attach to active agent session.
    Agent,
    /// Open pull request in browser.
    Browser,
    /// Open Find search input.
    Find,
    /// Toggle expanded Done today list.
    More,
    /// Trigger immediate refresh.
    Refresh,
    /// Toggle Week view.
    Week,
    /// Open full notice list.
    Notices,
    /// Show keybinding help dialog.
    Help,
    /// Flush and quit Riposte.
    Quit,
    /// Navigate to older ISO week.
    PreviousWeek,
    /// Navigate to newer ISO week.
    NextWeek,
    /// Draft weekly report locally.
    WriteReport,
    /// Open saved weekly report.
    OpenReport,
    /// Choose option 1 in Question, Picker, or Not yet.
    Option1,
    /// Choose option 2 in Question, Picker, or Not yet.
    Option2,
    /// Choose option 3 in Question, Picker, or Not yet.
    Option3,
    /// Choose option 4 in Question or Picker.
    Option4,
    /// Open custom reply editor from Question.
    Reply,
    /// Delegate decision back to agent from Question.
    Delegate,
    /// Reset provider override to configured choice in Picker.
    ResetAgent,
    /// Open custom note editor from Not yet.
    Note,
    /// Confirm go-ahead inside Go ahead dialog.
    Confirm,
    /// Confirm stopping session inside Stop dialog.
    ConfirmStop,
    /// Submit reply or note in Editor.
    Send,
    /// Apply filter query in Search.
    ApplyFilter,
    /// Move preview up in Search without leaving input.
    PreviousResult,
    /// Move preview down in Search without leaving input.
    NextResult,
    /// Acknowledge newly exposed auto scopes in `AutoNotice`.
    Acknowledge,
    /// Scroll one line up in scrollable sheets/dialogs/Week.
    ScrollUp,
    /// Scroll one line down in scrollable sheets/dialogs/Week.
    ScrollDown,
    /// Page up on any scrollable surface.
    PageUp,
    /// Page down on any scrollable surface.
    PageDown,
    /// Pop one focus layer / cancel.
    Back,
}

impl KeyAction {
    /// All configurable key actions.
    pub const ALL: [Self; 58] = [
        Self::Up,
        Self::Down,
        Self::PreviousTeam,
        Self::NextTeam,
        Self::Team0,
        Self::Team1,
        Self::Team2,
        Self::Team3,
        Self::Team4,
        Self::Team5,
        Self::Team6,
        Self::Team7,
        Self::Team8,
        Self::Team9,
        Self::Main,
        Self::Details,
        Self::Start,
        Self::StartAuto,
        Self::Fleche,
        Self::FlecheAuto,
        Self::GoAhead,
        Self::Merge,
        Self::NotYet,
        Self::Stop,
        Self::PickAgent,
        Self::Agent,
        Self::Browser,
        Self::Find,
        Self::More,
        Self::Refresh,
        Self::Week,
        Self::Notices,
        Self::Help,
        Self::Quit,
        Self::PreviousWeek,
        Self::NextWeek,
        Self::WriteReport,
        Self::OpenReport,
        Self::Option1,
        Self::Option2,
        Self::Option3,
        Self::Option4,
        Self::Reply,
        Self::Delegate,
        Self::ResetAgent,
        Self::Note,
        Self::Confirm,
        Self::ConfirmStop,
        Self::Send,
        Self::ApplyFilter,
        Self::PreviousResult,
        Self::NextResult,
        Self::Acknowledge,
        Self::ScrollUp,
        Self::ScrollDown,
        Self::PageUp,
        Self::PageDown,
        Self::Back,
    ];

    /// Canonical `[keys]` setting name.
    pub const fn config_name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::PreviousTeam => "previous_team",
            Self::NextTeam => "next_team",
            Self::Team0 => "team_0",
            Self::Team1 => "team_1",
            Self::Team2 => "team_2",
            Self::Team3 => "team_3",
            Self::Team4 => "team_4",
            Self::Team5 => "team_5",
            Self::Team6 => "team_6",
            Self::Team7 => "team_7",
            Self::Team8 => "team_8",
            Self::Team9 => "team_9",
            Self::Main => "main",
            Self::Details => "details",
            Self::Start => "start",
            Self::StartAuto => "start_auto",
            Self::Fleche => "fleche",
            Self::FlecheAuto => "fleche_auto",
            Self::GoAhead => "go_ahead",
            Self::Merge => "merge",
            Self::NotYet => "not_yet",
            Self::Stop => "stop",
            Self::PickAgent => "pick_agent",
            Self::Agent => "agent",
            Self::Browser => "browser",
            Self::Find => "find",
            Self::More => "more",
            Self::Refresh => "refresh",
            Self::Week => "week",
            Self::Notices => "notices",
            Self::Help => "help",
            Self::Quit => "quit",
            Self::PreviousWeek => "previous_week",
            Self::NextWeek => "next_week",
            Self::WriteReport => "write_report",
            Self::OpenReport => "open_report",
            Self::Option1 => "option_1",
            Self::Option2 => "option_2",
            Self::Option3 => "option_3",
            Self::Option4 => "option_4",
            Self::Reply => "reply",
            Self::Delegate => "delegate",
            Self::ResetAgent => "reset_agent",
            Self::Note => "note",
            Self::Confirm => "confirm",
            Self::ConfirmStop => "confirm_stop",
            Self::Send => "send",
            Self::ApplyFilter => "apply_filter",
            Self::PreviousResult => "previous_result",
            Self::NextResult => "next_result",
            Self::Acknowledge => "acknowledge",
            Self::ScrollUp => "scroll_up",
            Self::ScrollDown => "scroll_down",
            Self::PageUp => "page_up",
            Self::PageDown => "page_down",
            Self::Back => "back",
        }
    }

    /// Parses a `[keys]` field name into a [`KeyAction`].
    pub fn from_config_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.config_name() == name)
    }

    /// Focus contexts in which this action is active.
    pub const fn focus_contexts(self) -> &'static [FocusContext] {
        use FocusContext::{
            AutoNotice, Board, Dialog, Editor, GoAhead, NotYet, Picker, Question, Search, Stop,
            Week,
        };
        match self {
            Self::Up
            | Self::Down
            | Self::PreviousTeam
            | Self::NextTeam
            | Self::Team0
            | Self::Team1
            | Self::Team2
            | Self::Team3
            | Self::Team4
            | Self::Team5
            | Self::Team6
            | Self::Team7
            | Self::Team8
            | Self::Team9
            | Self::Main
            | Self::Details
            | Self::Start
            | Self::StartAuto
            | Self::Fleche
            | Self::FlecheAuto
            | Self::GoAhead
            | Self::Merge
            | Self::NotYet
            | Self::Stop
            | Self::PickAgent
            | Self::Agent
            | Self::Browser
            | Self::Find
            | Self::More
            | Self::Refresh => &[Board],
            Self::Week | Self::Notices | Self::Help | Self::Quit => &[Board, Week],
            Self::PreviousWeek | Self::NextWeek | Self::WriteReport | Self::OpenReport => &[Week],
            Self::Option1 | Self::Option2 | Self::Option3 => &[Question, Picker, NotYet],
            Self::Option4 => &[Question, Picker],
            Self::Reply | Self::Delegate => &[Question],
            Self::ResetAgent => &[Picker],
            Self::Note => &[NotYet],
            Self::Confirm => &[GoAhead],
            Self::ConfirmStop => &[Stop],
            Self::Send => &[Editor],
            Self::ApplyFilter | Self::PreviousResult | Self::NextResult => &[Search],
            Self::Acknowledge => &[AutoNotice],
            Self::ScrollUp | Self::ScrollDown => &[
                Dialog, Question, Picker, Week, NotYet, GoAhead, Stop, AutoNotice,
            ],
            Self::PageUp | Self::PageDown | Self::Back => &FocusContext::ALL,
        }
    }

    /// Default physical keys for this action from `docs/design.md#default-keymap`.
    pub const fn default_keys(self) -> &'static [KeyCode] {
        use KeyCode::{
            BackTab, Char, Down, Enter, Esc, Left, PageDown, PageUp, Right, Space, Tab, Up,
        };
        match self {
            Self::Up | Self::ScrollUp => &[Up, Char('k')],
            Self::Down | Self::ScrollDown => &[Down, Char('j')],
            Self::PreviousTeam => &[Left, BackTab],
            Self::NextTeam => &[Right, Tab],
            Self::Team0 | Self::ResetAgent => &[Char('0')],
            Self::Team1 | Self::Option1 => &[Char('1')],
            Self::Team2 | Self::Option2 => &[Char('2')],
            Self::Team3 | Self::Option3 => &[Char('3')],
            Self::Team4 | Self::Option4 => &[Char('4')],
            Self::Team5 => &[Char('5')],
            Self::Team6 => &[Char('6')],
            Self::Team7 => &[Char('7')],
            Self::Team8 => &[Char('8')],
            Self::Team9 => &[Char('9')],
            Self::Main | Self::Send | Self::ApplyFilter => &[Enter],
            Self::Details => &[Space],
            Self::Start => &[Char('a'), Char('d')],
            Self::StartAuto => &[Char('A'), Char('D')],
            Self::Fleche => &[Char('f')],
            Self::FlecheAuto => &[Char('F')],
            Self::GoAhead => &[Char('g')],
            Self::Merge => &[Char('M')],
            Self::NotYet => &[Char('n')],
            Self::Stop => &[Char('x')],
            Self::PickAgent => &[Char('p')],
            Self::Agent => &[Char('t')],
            Self::Browser | Self::OpenReport => &[Char('o')],
            Self::Find => &[Char('/')],
            Self::More => &[Char('m')],
            Self::Refresh | Self::Reply | Self::Note => &[Char('r')],
            Self::Week => &[Char('w')],
            Self::Notices => &[Char('!')],
            Self::Help => &[Char('?')],
            Self::Quit => &[Char('q')],
            Self::PreviousWeek => &[Left],
            Self::NextWeek => &[Right],
            Self::WriteReport => &[Enter, Char('r')],
            Self::Delegate => &[Char('l')],
            Self::Confirm | Self::ConfirmStop | Self::Acknowledge => &[Char('y')],
            Self::PreviousResult => &[Up],
            Self::NextResult => &[Down],
            Self::PageUp => &[PageUp],
            Self::PageDown => &[PageDown],
            Self::Back => &[Esc],
        }
    }

    /// Returns `true` only for the four actions allowed to bind physical `enter`.
    pub const fn allows_enter(self) -> bool {
        matches!(
            self,
            Self::Main | Self::Send | Self::ApplyFilter | Self::WriteReport
        )
    }

    /// Returns `true` if this action is active during `Editor` or `Search` text entry.
    pub fn is_active_in_text_entry(self) -> bool {
        self.focus_contexts().iter().any(|ctx| ctx.is_text_entry())
    }
}

/// Validated effective keymap indexed both by action and by focus context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keymap {
    bindings: BTreeMap<KeyAction, Vec<KeyCode>>,
}

impl Default for Keymap {
    fn default() -> Self {
        let bindings = KeyAction::ALL
            .into_iter()
            .map(|action| (action, action.default_keys().to_vec()))
            .collect();
        Self { bindings }
    }
}

impl Keymap {
    /// Builds a validated [`Keymap`] by replacing each overridden action's defaults and enforcing
    /// all Enter-key, text-entry, and per-context collision invariants.
    ///
    /// # Errors
    /// Returns [`ConfigError::Invalid`] pointing to the offending `[keys]` line if any rule fails.
    pub fn from_overrides(
        overrides: &BTreeMap<KeyAction, (Vec<KeyCode>, usize)>,
        file: &Path,
    ) -> Result<Self, ConfigError> {
        let mut bindings: BTreeMap<KeyAction, Vec<KeyCode>> = KeyAction::ALL
            .into_iter()
            .map(|action| (action, action.default_keys().to_vec()))
            .collect();

        for (action, (keys, line)) in overrides {
            if keys.is_empty() {
                return Err(ConfigError::invalid(
                    file,
                    *line,
                    format!(
                        "keybinding for \"keys.{}\" cannot be empty",
                        action.config_name()
                    ),
                    None,
                ));
            }
            let mut seen_in_action = BTreeSet::new();
            for key in keys {
                if !seen_in_action.insert(*key) {
                    return Err(ConfigError::invalid(
                        file,
                        *line,
                        format!(
                            "duplicate key \"{key}\" in \"keys.{}\"",
                            action.config_name()
                        ),
                        None,
                    ));
                }
                if *key == KeyCode::Enter && !action.allows_enter() {
                    return Err(ConfigError::invalid(
                        file,
                        *line,
                        format!(
                            "cannot bind \"enter\" to \"keys.{}\"; physical Enter is reserved for main, send, apply_filter, and write_report",
                            action.config_name()
                        ),
                        None,
                    ));
                }
                if action.is_active_in_text_entry() && key.is_text_entry_printable() {
                    return Err(ConfigError::invalid(
                        file,
                        *line,
                        format!(
                            "cannot bind printable key \"{key}\" to \"keys.{}\"; actions active in editor or search require a named non-printable key",
                            action.config_name()
                        ),
                        None,
                    ));
                }
            }
            bindings.insert(*action, keys.clone());
        }

        // Verify per-focus-context uniqueness across effective bindings (including retained defaults).
        for ctx in FocusContext::ALL {
            let mut owner_by_key: BTreeMap<KeyCode, KeyAction> = BTreeMap::new();
            for action in KeyAction::ALL {
                if !action.focus_contexts().contains(&ctx) {
                    continue;
                }
                let Some(keys) = bindings.get(&action) else {
                    continue;
                };
                for key in keys {
                    if let Some(existing) = owner_by_key.insert(*key, action) {
                        let line = overrides
                            .get(&action)
                            .or_else(|| overrides.get(&existing))
                            .map_or(1, |(_, l)| *l);
                        return Err(ConfigError::invalid(
                            file,
                            line,
                            format!(
                                "duplicate keybinding \"{key}\" in {} focus: conflicts between \"{}\" and \"{}\"",
                                ctx.as_str(),
                                existing.config_name(),
                                action.config_name()
                            ),
                            None,
                        ));
                    }
                }
            }
        }

        Ok(Self { bindings })
    }

    /// Returns the effective physical keys bound to `action`.
    pub fn keys_for(&self, action: KeyAction) -> &[KeyCode] {
        self.bindings.get(&action).map_or(&[], Vec::as_slice)
    }

    /// Resolves a key press inside `context` to its bound [`KeyAction`], if any.
    pub fn action_for(&self, context: FocusContext, key: KeyCode) -> Option<KeyAction> {
        for action in KeyAction::ALL {
            if !action.focus_contexts().contains(&context) {
                continue;
            }
            if self.keys_for(action).contains(&key) {
                return Some(action);
            }
        }
        None
    }

    /// Returns the full effective key-to-action map for a single [`FocusContext`].
    pub fn context_bindings(&self, context: FocusContext) -> BTreeMap<KeyCode, KeyAction> {
        let mut out = BTreeMap::new();
        for action in KeyAction::ALL {
            if !action.focus_contexts().contains(&context) {
                continue;
            }
            for key in self.keys_for(action) {
                out.insert(*key, action);
            }
        }
        out
    }
}

/// Set of teams and repository slugs covered by `finish = "auto"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoScopes {
    /// Team keys whose finish mode is `auto`.
    pub teams: BTreeSet<String>,
    /// Repository slugs belonging to an `auto` team.
    pub repos: BTreeSet<String>,
}

/// Newly exposed `finish = "auto"` teams and repositories identified on a valid reload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoExposure {
    /// Monotonically increasing reload exposure identity; acknowledging an older ID never clears
    /// a newer exposure.
    pub exposure_id: u64,
    /// Team keys newly covered by `finish = "auto"`.
    pub teams: Vec<String>,
    /// Repository slugs newly covered by `finish = "auto"`.
    pub repos: Vec<String>,
}

/// Keep unacknowledged auto scopes across file reloads and in-memory demo edits.
pub(crate) fn update_exposure(
    previous: &Config,
    current: &Config,
    pending: &mut Option<AutoExposure>,
    next_id: &mut u64,
) -> Option<AutoExposure> {
    let before = previous.auto_scopes();
    let after = current.auto_scopes();
    let teams: Vec<_> = after.teams.difference(&before.teams).cloned().collect();
    let repos: Vec<_> = after.repos.difference(&before.repos).cloned().collect();
    if let Some(old) = pending {
        old.teams.retain(|t| after.teams.contains(t));
        old.repos.retain(|r| after.repos.contains(r));
        if old.teams.is_empty() && old.repos.is_empty() {
            *pending = None;
        }
    }
    if teams.is_empty() && repos.is_empty() {
        return None;
    }
    let exposure_id = *next_id;
    *next_id = next_id.saturating_add(1);
    let mut combined = pending.take().unwrap_or_else(|| AutoExposure {
        exposure_id,
        teams: vec![],
        repos: vec![],
    });
    combined.exposure_id = exposure_id;
    combined.teams.extend_from_slice(&teams);
    combined.teams.sort();
    combined.repos.extend_from_slice(&repos);
    combined.repos.sort();
    *pending = Some(combined);
    Some(AutoExposure {
        exposure_id,
        teams,
        repos,
    })
}

/// Outcome of polling `config.toml` for live reload changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadOutcome {
    /// File content did not change since the last poll.
    Unchanged,
    /// New valid configuration loaded cleanly.
    Reloaded {
        /// Newly exposed `finish = "auto"` scopes relative to the prior valid config, if any.
        newly_exposed: Option<AutoExposure>,
    },
    /// File changed but failed to parse/validate; previous valid config remains active.
    Error(ConfigDiagnostic),
    /// File could not be read due to an OS I/O error; previous valid config remains active.
    IoError(String),
}

/// Live snapshot published by [`ConfigReloader`] for frontend consumers (`#13`/`#19` handoff).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigState {
    /// Last valid parsed configuration (never dropped on reload mistakes).
    pub active: Config,
    /// Latest reload error diagnostic if the file on disk is currently invalid.
    pub reload_error: Option<ConfigDiagnostic>,
    /// Currently unacknowledged `finish = "auto"` exposure requiring user dismissal, if any.
    pub pending_auto_exposure: Option<AutoExposure>,
}

/// Live configuration reloader tracking the last valid config, structured reload errors, and
/// monotonic `finish = "auto"` exposure identities across reloads.
#[derive(Debug, Clone)]
pub struct ConfigReloader {
    path: PathBuf,
    last_raw: String,
    active: Config,
    reload_error: Option<ConfigDiagnostic>,
    next_exposure_id: u64,
    pending_auto_exposure: Option<AutoExposure>,
}

impl ConfigReloader {
    /// Opens and validates the initial configuration file at `path`.
    ///
    /// # Errors
    /// Returns [`ConfigError`] if the initial file cannot be read or is invalid.
    pub fn load(path: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        let path = path.into();
        let raw = fs::read_to_string(&path).map_err(|source| ConfigError::Io {
            path: path.clone(),
            source,
        })?;
        let active = Config::parse_str(&raw, &path)?;
        Ok(Self {
            path,
            last_raw: raw,
            active,
            reload_error: None,
            next_exposure_id: 1,
            pending_auto_exposure: None,
        })
    }

    /// Path watched by this reloader.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Last valid configuration (preserved across reload errors).
    pub const fn active_config(&self) -> &Config {
        &self.active
    }

    /// Latest reload error diagnostic, or `None` when the file on disk is valid.
    pub const fn reload_error(&self) -> Option<&ConfigDiagnostic> {
        self.reload_error.as_ref()
    }

    /// Currently unacknowledged automatic-finish exposure, if any.
    pub const fn pending_auto_exposure(&self) -> Option<&AutoExposure> {
        self.pending_auto_exposure.as_ref()
    }

    /// Produces a coherent [`ConfigState`] snapshot for UI backend publication.
    pub fn snapshot(&self) -> ConfigState {
        ConfigState {
            active: self.active.clone(),
            reload_error: self.reload_error.clone(),
            pending_auto_exposure: self.pending_auto_exposure.clone(),
        }
    }

    /// Acknowledges the active `finish = "auto"` warning strictly when `exposure_id` matches the
    /// current pending exposure. Returns `true` if acknowledged, `false` if stale or absent.
    pub fn acknowledge_auto_exposure(&mut self, exposure_id: u64) -> bool {
        if let Some(pending) = &self.pending_auto_exposure
            && pending.exposure_id == exposure_id
        {
            self.pending_auto_exposure = None;
            return true;
        }
        false
    }

    /// Polls `config.toml` once and updates internal state if file contents changed.
    pub fn poll_reload(&mut self) -> ReloadOutcome {
        let read_res = fs::read_to_string(&self.path);
        self.apply_read_result(read_res)
    }

    fn apply_read_result(&mut self, read_res: Result<String, std::io::Error>) -> ReloadOutcome {
        let raw = match read_res {
            Ok(content) => content,
            Err(err) => {
                debug!(path = %self.path.display(), error = %err, "config reload read failed");
                return ReloadOutcome::IoError(clean_single_line(&err.to_string()));
            }
        };

        if raw == self.last_raw {
            return ReloadOutcome::Unchanged;
        }
        self.last_raw.clone_from(&raw);

        match Config::parse_str(&raw, &self.path) {
            Ok(new_config) => {
                let newly_exposed = update_exposure(
                    &self.active,
                    &new_config,
                    &mut self.pending_auto_exposure,
                    &mut self.next_exposure_id,
                );
                self.active = new_config;
                self.reload_error = None;
                ReloadOutcome::Reloaded { newly_exposed }
            }
            Err(ConfigError::Invalid(diag)) => {
                self.reload_error = Some((*diag).clone());
                ReloadOutcome::Error(*diag)
            }
            Err(ConfigError::Io { source, .. }) => {
                ReloadOutcome::IoError(clean_single_line(&source.to_string()))
            }
            Err(ConfigError::Path(err)) => {
                ReloadOutcome::IoError(clean_single_line(&err.to_string()))
            }
        }
    }

    /// Spawns a non-blocking background watcher polling every `interval` (clamped to
    /// `50 ms..=1 s`) using `tokio::task::spawn_blocking` for filesystem reads and returning a
    /// [`ConfigWatcherHandle`] that exposes both live state updates and exposure acknowledgement.
    pub fn spawn_watcher(
        mut self,
        interval: Duration,
        cancel: CancellationToken,
    ) -> ConfigWatcherHandle {
        let clamped = interval.clamp(MIN_RELOAD_POLL_INTERVAL, MAX_RELOAD_POLL_INTERVAL);
        let (state_tx, state_rx) = watch::channel(self.snapshot());
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<WatcherCommand>(32);

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(clamped);
            // Skip immediate tick so first poll happens after `clamped`.
            ticker.tick().await;
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    cmd = cmd_rx.recv() => {
                        let Some(cmd) = cmd else {
                            break;
                        };
                        match cmd {
                            WatcherCommand::AcknowledgeAutoExposure { exposure_id, reply } => {
                                let acked = self.acknowledge_auto_exposure(exposure_id);
                                if acked {
                                    // Publish cleared exposure before replying so callers see
                                    // consistent state immediately once the await resolves.
                                    let _ = state_tx.send(self.snapshot());
                                }
                                let _ = reply.send(acked);
                            }
                        }
                    }
                    _ = ticker.tick() => {
                        let path = self.path.clone();
                        let outcome = match tokio::task::spawn_blocking(move || fs::read_to_string(&path)).await {
                            Ok(read_res) => self.apply_read_result(read_res),
                            Err(join_err) => ReloadOutcome::IoError(clean_single_line(&join_err.to_string())),
                        };
                        if !matches!(outcome, ReloadOutcome::Unchanged)
                            && state_tx.send(self.snapshot()).is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });

        ConfigWatcherHandle {
            state_rx,
            cmd_tx,
            poll_interval: clamped,
        }
    }
}

#[derive(Debug)]
enum WatcherCommand {
    AcknowledgeAutoExposure {
        exposure_id: u64,
        reply: oneshot::Sender<bool>,
    },
}

/// Handle to a spawned background configuration watcher, exposing both state updates and
/// monotonic `finish = "auto"` exposure acknowledgement.
#[derive(Debug, Clone)]
pub struct ConfigWatcherHandle {
    state_rx: watch::Receiver<ConfigState>,
    cmd_tx: mpsc::Sender<WatcherCommand>,
    poll_interval: Duration,
}

impl ConfigWatcherHandle {
    /// Effective polling interval enforced by this watcher (`50 ms..=1 s`).
    pub const fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    /// Returns a cloned Tokio `watch::Receiver<ConfigState>` subscribed to live updates.
    pub fn subscribe(&self) -> watch::Receiver<ConfigState> {
        self.state_rx.clone()
    }

    /// Borrows the underlying `watch::Receiver<ConfigState>`.
    pub const fn receiver(&self) -> &watch::Receiver<ConfigState> {
        &self.state_rx
    }

    /// Mutably borrows the underlying `watch::Receiver<ConfigState>`.
    pub const fn receiver_mut(&mut self) -> &mut watch::Receiver<ConfigState> {
        &mut self.state_rx
    }

    /// Returns a cloned snapshot of the latest published [`ConfigState`].
    pub fn state(&self) -> ConfigState {
        self.state_rx.borrow().clone()
    }

    /// Waits for the next published [`ConfigState`] update from the watcher task.
    ///
    /// # Errors
    /// Returns [`watch::error::RecvError`] if the watcher task has terminated.
    pub async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.state_rx.changed().await
    }

    /// Acknowledges the currently pending `finish = "auto"` warning strictly when `exposure_id`
    /// matches the watcher's current pending exposure, publishing the updated [`ConfigState`]
    /// before returning `true`.
    pub async fn acknowledge_auto_exposure(&self, exposure_id: u64) -> bool {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .cmd_tx
            .send(WatcherCommand::AcknowledgeAutoExposure {
                exposure_id,
                reply: reply_tx,
            })
            .await
            .is_err()
        {
            return false;
        }
        reply_rx.await.unwrap_or(false)
    }
}

/// Diagnostic findings returned by [`check_config_environment`] for `riposte config check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigCheckReport {
    /// Resolved configuration path.
    pub path: PathBuf,
    /// Validated configuration.
    pub config: Config,
    /// Teams configured with `finish = "auto"` (surfaced as warnings).
    pub auto_teams: Vec<String>,
    /// Local repository folder issues (`(repo_name, expanded_path)`).
    pub missing_repo_folders: Vec<(String, PathBuf)>,
    /// Configured agent binaries not found on `PATH`.
    pub missing_agent_binaries: Vec<AgentProvider>,
}

impl ConfigCheckReport {
    /// Returns `true` when all folders and configured agent binaries exist.
    pub const fn is_healthy(&self) -> bool {
        self.missing_repo_folders.is_empty() && self.missing_agent_binaries.is_empty()
    }
}

/// Environment inspection abstraction for `riposte config check` (injectable in unit tests).
pub trait ConfigEnvProbe {
    /// Home directory used to expand `~/` in `[[repo]].folder`.
    fn home_dir(&self) -> Option<PathBuf>;

    /// Returns `true` if `path` exists and is a directory.
    fn is_dir(&self, path: &Path) -> bool;

    /// Returns `true` if executable `binary` is available on `PATH`.
    fn has_binary_on_path(&self, binary: &str) -> bool;
}

/// Real workstation implementation of [`ConfigEnvProbe`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemConfigEnvProbe;

impl ConfigEnvProbe for SystemConfigEnvProbe {
    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn has_binary_on_path(&self, binary: &str) -> bool {
        let Some(path_var) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(binary)))
    }
}

fn is_executable_file(path: &Path) -> bool {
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

/// Validates a configuration file and probes configured repository folders and agent binaries.
///
/// # Errors
/// Returns [`ConfigError`] if the file cannot be read or fails TOML/schema validation.
pub fn check_config_environment(
    path: &Path,
    probe: &dyn ConfigEnvProbe,
) -> Result<ConfigCheckReport, ConfigError> {
    let config = Config::load_from_path(path)?;
    let home = probe.home_dir();

    let auto_teams = config
        .auto_teams()
        .into_iter()
        .map(|t| t.key.clone())
        .collect();

    let mut missing_repo_folders = Vec::new();
    for repo in &config.repos {
        let expanded = expand_tilde(&repo.folder, home.as_deref());
        if !probe.is_dir(&expanded) {
            missing_repo_folders.push((repo.name.clone(), expanded));
        }
    }

    let mut missing_agent_binaries = Vec::new();
    for provider in config.referenced_agents() {
        if !probe.has_binary_on_path(provider.binary_name()) {
            missing_agent_binaries.push(provider);
        }
    }

    Ok(ConfigCheckReport {
        path: path.to_path_buf(),
        config,
        auto_teams,
        missing_repo_folders,
        missing_agent_binaries,
    })
}

// ---------------------------------------------------------------------------
// Span-aware TOML parser and Levenshtein suggestion engine
// ---------------------------------------------------------------------------

const TOP_LEVEL_KEYS: [&str; 12] = [
    "owners",
    "update_bots",
    "agent",
    "me",
    "team",
    "repo",
    "alerts",
    "look",
    "updates",
    "refresh",
    "watch",
    "keys",
];
const AGENT_KEYS: [&str; 2] = ["default", "report"];
const ME_KEYS: [&str; 4] = ["work_days", "work_hours", "respond_within", "days_off"];
const TEAM_KEYS: [&str; 4] = ["key", "repos", "finish", "agent"];
const REPO_KEYS: [&str; 5] = ["name", "folder", "rex_session", "agent", "maintainer"];
const ALERTS_KEYS: [&str; 7] = [
    "notify",
    "sound",
    "phone",
    "quiet",
    "in_app",
    "toast_duration",
    "agent_messages",
];
const LOOK_KEYS: [&str; 3] = ["emoji", "motion", "agent_tab_owner"];
const UPDATES_KEYS: [&str; 1] = ["check"];
const REFRESH_KEYS: [&str; 2] = ["focused", "unfocused"];
const WATCH_KEYS: [&str; 3] = ["poll", "settle", "max_settle"];

fn line_number_at_offset(raw: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(raw.len());
    // Walk char boundary safely in case a span lands mid-character.
    let mut end = clamped;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].bytes().filter(|&b| b == b'\n').count() + 1
}

fn span_line(raw: &str, span: Option<std::ops::Range<usize>>) -> usize {
    span.map_or(1, |r| line_number_at_offset(raw, r.start))
}

fn unknown_key_error(
    file: &Path,
    line: usize,
    section: Option<&str>,
    key: &str,
    valid_keys: &[&str],
) -> ConfigError {
    let qualified = section.map_or_else(|| key.to_owned(), |s| format!("{s}.{key}"));
    let suggestion =
        suggest_closest(key, valid_keys).map(|best| format!("Did you mean \"{best}\"?"));
    ConfigError::invalid(
        file,
        line,
        format!("unknown setting \"{qualified}\""),
        suggestion,
    )
}

fn suggest_closest<'a>(needle: &str, candidates: &[&'a str]) -> Option<&'a str> {
    let mut best: Option<(&'a str, usize)> = None;
    for &candidate in candidates {
        let dist = levenshtein(needle, candidate);
        let max_len = needle.chars().count().max(candidate.chars().count());
        let max_allowed = (max_len / 2).clamp(1, 3);
        if dist <= max_allowed {
            let is_better = best.is_none_or(|(_, best_dist)| dist < best_dist);
            if is_better {
                best = Some((candidate, dist));
            }
        }
    }
    best.map(|(candidate, _)| candidate)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.is_empty() {
        return b_chars.len();
    }
    if b_chars.is_empty() {
        return a_chars.len();
    }
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];

    for (i, &ca) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let deletion = prev[j + 1] + 1;
            let insertion = curr[j] + 1;
            let substitution = prev[j] + cost;
            curr[j + 1] = deletion.min(insertion).min(substitution);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn parse_config_toml(raw: &str, file: &Path) -> Result<Config, ConfigError> {
    let doc = Document::parse(raw).map_err(|err| {
        let line = span_line(raw, err.span());
        ConfigError::invalid(
            file,
            line,
            format!("TOML syntax error: {}", err.message()),
            None,
        )
    })?;

    let root = doc.as_table();
    for (k, _) in root {
        if !TOP_LEVEL_KEYS.contains(&k) {
            let key_span = root.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                None,
                k,
                &TOP_LEVEL_KEYS,
            ));
        }
    }

    let owners = parse_owners(raw, file, root)?;
    let update_bots = parse_update_bots(raw, file, root)?;
    let agent = parse_agent_section(raw, file, root)?;
    let me = parse_me_section(raw, file, root)?;
    let teams = parse_teams_section(raw, file, root)?;
    let repos = parse_repos_section(raw, file, root)?;
    let alerts = parse_alerts_section(raw, file, root)?;
    let look = parse_look_section(raw, file, root)?;
    let updates = parse_updates_section(raw, file, root)?;
    let refresh = parse_refresh_section(raw, file, root)?;
    let watch = parse_watch_section(raw, file, root)?;
    let keys = parse_keys_section(raw, file, root)?;

    Ok(Config {
        owners,
        update_bots,
        agent,
        me,
        teams,
        repos,
        alerts,
        look,
        updates,
        refresh,
        watch,
        keys,
    })
}

fn expect_table<'a>(
    raw: &str,
    file: &Path,
    parent: &'a dyn TableLike,
    name: &str,
) -> Result<Option<&'a dyn TableLike>, ConfigError> {
    let Some(item) = parent.get(name) else {
        return Ok(None);
    };
    item.as_table_like().map(Some).ok_or_else(|| {
        ConfigError::invalid(
            file,
            span_line(raw, item.span()),
            format!("setting \"{name}\" must be a TOML table"),
            None,
        )
    })
}

fn parse_string_item<'a>(
    raw: &str,
    file: &Path,
    setting: &str,
    item: &'a Item,
) -> Result<(&'a str, usize), ConfigError> {
    let line = span_line(raw, item.span());
    let Some(s) = item.as_str() else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!("setting \"{setting}\" must be a string"),
            None,
        ));
    };
    Ok((s, line))
}

fn parse_bool_item(
    raw: &str,
    file: &Path,
    setting: &str,
    item: &Item,
) -> Result<bool, ConfigError> {
    let line = span_line(raw, item.span());
    item.as_bool().ok_or_else(|| {
        ConfigError::invalid(
            file,
            line,
            format!("setting \"{setting}\" must be a boolean (true or false)"),
            None,
        )
    })
}

fn parse_string_array_item(
    raw: &str,
    file: &Path,
    setting: &str,
    item: &Item,
) -> Result<Vec<(String, usize)>, ConfigError> {
    let line = span_line(raw, item.span());
    let Some(arr) = item.as_array() else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!("setting \"{setting}\" must be an array of strings"),
            None,
        ));
    };
    let mut out = Vec::with_capacity(arr.len());
    for elem in arr {
        let elem_line = span_line(raw, elem.span());
        let Some(s) = elem.as_str() else {
            return Err(ConfigError::invalid(
                file,
                elem_line,
                format!("entries in \"{setting}\" must be strings"),
                None,
            ));
        };
        out.push((s.to_owned(), elem_line));
    }
    Ok(out)
}

fn parse_owners(raw: &str, file: &Path, root: &dyn TableLike) -> Result<Vec<String>, ConfigError> {
    let Some(item) = root.get("owners") else {
        return Err(ConfigError::invalid(
            file,
            1,
            "missing required setting \"owners\"",
            Some("Add owners = [\"acme\"] at the top of config.toml.".to_owned()),
        ));
    };
    let line = span_line(raw, item.span());
    let entries = parse_string_array_item(raw, file, "owners", item)?;
    if entries.is_empty() {
        return Err(ConfigError::invalid(
            file,
            line,
            "setting \"owners\" must list at least one GitHub organization or user",
            None,
        ));
    }
    let mut owners = Vec::with_capacity(entries.len());
    for (owner, elem_line) in entries {
        if !is_valid_github_owner(&owner) {
            return Err(ConfigError::invalid(
                file,
                elem_line,
                format!(
                    "invalid GitHub owner \"{}\" in \"owners\"",
                    clean_single_line(&owner)
                ),
                None,
            ));
        }
        owners.push(owner);
    }
    Ok(owners)
}

fn parse_update_bots(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<Vec<String>, ConfigError> {
    let Some(item) = root.get("update_bots") else {
        return Ok(Vec::new());
    };
    let entries = parse_string_array_item(raw, file, "update_bots", item)?;
    let mut bots = Vec::with_capacity(entries.len());
    for (bot, elem_line) in entries {
        if !is_valid_github_login(&bot) {
            return Err(ConfigError::invalid(
                file,
                elem_line,
                format!(
                    "invalid bot login \"{}\" in \"update_bots\"; expected a valid GitHub login (optional [bot] suffix)",
                    clean_single_line(&bot)
                ),
                None,
            ));
        }
        bots.push(bot);
    }
    Ok(bots)
}

fn parse_provider_value(
    raw_val: &str,
    file: &Path,
    line: usize,
    setting: &str,
) -> Result<AgentProvider, ConfigError> {
    AgentProvider::from_str(raw_val).map_err(|_| {
        let valid = ["claude", "antigravity", "codex", "grok"];
        let suggestion =
            suggest_closest(raw_val, &valid).map(|best| format!("Did you mean \"{best}\"?"));
        ConfigError::invalid(
            file,
            line,
            format!(
                "invalid agent \"{raw_val}\" in \"{setting}\"; expected claude, antigravity, codex, or grok"
            ),
            suggestion,
        )
    })
}

fn parse_agent_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<AgentConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "agent")? else {
        return Ok(AgentConfig::default());
    };

    for (k, _) in table.iter() {
        if !AGENT_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("agent"),
                k,
                &AGENT_KEYS,
            ));
        }
    }

    let default = if let Some(item) = table.get("default") {
        let (val, line) = parse_string_item(raw, file, "agent.default", item)?;
        parse_provider_value(val, file, line, "agent.default")?
    } else {
        AgentProvider::Claude
    };

    let report = if let Some(item) = table.get("report") {
        let (val, line) = parse_string_item(raw, file, "agent.report", item)?;
        parse_provider_value(val, file, line, "agent.report")?
    } else {
        default
    };

    Ok(AgentConfig { default, report })
}

fn parse_me_section(raw: &str, file: &Path, root: &dyn TableLike) -> Result<MeConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "me")? else {
        return Ok(MeConfig::default());
    };

    for (k, _) in table.iter() {
        if !ME_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("me"),
                k,
                &ME_KEYS,
            ));
        }
    }

    let mut cfg = MeConfig::default();

    if let Some(item) = table.get("work_days") {
        let line = span_line(raw, item.span());
        let entries = parse_string_array_item(raw, file, "me.work_days", item)?;
        if entries.is_empty() {
            return Err(ConfigError::invalid(
                file,
                line,
                "setting \"me.work_days\" must include at least one weekday",
                None,
            ));
        }
        let mut days = Vec::with_capacity(entries.len());
        let mut seen = BTreeSet::new();
        for (raw_day, elem_line) in entries {
            let day = parse_weekday(&raw_day, file, elem_line)?;
            if !seen.insert(day) {
                return Err(ConfigError::invalid(
                    file,
                    elem_line,
                    format!("duplicate weekday \"{raw_day}\" in \"me.work_days\""),
                    None,
                ));
            }
            days.push(day);
        }
        cfg.work_days = days;
    }

    if let Some(item) = table.get("work_hours") {
        let (val, line) = parse_string_item(raw, file, "me.work_hours", item)?;
        cfg.work_hours = parse_work_hours(val, file, line)?;
    }

    if let Some(item) = table.get("respond_within") {
        let (val, line) = parse_string_item(raw, file, "me.respond_within", item)?;
        cfg.respond_within_secs = parse_respond_within(val, file, line)?;
    }

    if let Some(item) = table.get("days_off") {
        let entries = parse_string_array_item(raw, file, "me.days_off", item)?;
        let mut dates = Vec::with_capacity(entries.len());
        for (raw_date, elem_line) in entries {
            dates.push(parse_iso_date(&raw_date, file, elem_line)?);
        }
        cfg.days_off = dates;
    }

    Ok(cfg)
}

fn parse_weekday(raw: &str, file: &Path, line: usize) -> Result<Weekday, ConfigError> {
    match raw {
        "mon" => Ok(Weekday::Mon),
        "tue" => Ok(Weekday::Tue),
        "wed" => Ok(Weekday::Wed),
        "thu" => Ok(Weekday::Thu),
        "fri" => Ok(Weekday::Fri),
        "sat" => Ok(Weekday::Sat),
        "sun" => Ok(Weekday::Sun),
        _ => {
            let valid = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
            let suggestion = suggest_closest(&raw.to_ascii_lowercase(), &valid)
                .map(|best| format!("Did you mean \"{best}\"?"));
            Err(ConfigError::invalid(
                file,
                line,
                format!("invalid weekday \"{raw}\" in \"me.work_days\"; expected mon through sun"),
                suggestion,
            ))
        }
    }
}

fn parse_hhmm(raw: &str) -> Option<(u8, u8)> {
    let bytes = raw.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return None;
    }
    let hour = raw[0..2].parse::<u8>().ok()?;
    let minute = raw[3..5].parse::<u8>().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some((hour, minute))
}

fn parse_work_hours(raw: &str, file: &Path, line: usize) -> Result<WorkHours, ConfigError> {
    let Some((start_s, end_s)) = raw.split_once('-') else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"me.work_hours\" value \"{raw}\"; expected \"HH:MM-HH:MM\" (for example \"09:00-17:00\")"
            ),
            None,
        ));
    };
    let (Some((sh, sm)), Some((eh, em))) = (parse_hhmm(start_s), parse_hhmm(end_s)) else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"me.work_hours\" value \"{raw}\"; expected two-digit 24-hour times \"HH:MM-HH:MM\""
            ),
            None,
        ));
    };
    WorkHours::new(sh, sm, eh, em).map_err(|err| {
        ConfigError::invalid(
            file,
            line,
            format!("invalid \"me.work_hours\": {err}"),
            None,
        )
    })
}

fn parse_quiet_window(raw: &str, file: &Path, line: usize) -> Result<QuietWindow, ConfigError> {
    let Some((start_s, end_s)) = raw.split_once('-') else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"alerts.quiet\" value \"{raw}\"; expected \"HH:MM-HH:MM\" (for example \"18:00-08:30\")"
            ),
            None,
        ));
    };
    let (Some((sh, sm)), Some((eh, em))) = (parse_hhmm(start_s), parse_hhmm(end_s)) else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"alerts.quiet\" value \"{raw}\"; expected two-digit 24-hour times \"HH:MM-HH:MM\""
            ),
            None,
        ));
    };
    if sh == eh && sm == em {
        return Err(ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"alerts.quiet\" value \"{raw}\"; start and end times cannot be equal"
            ),
            None,
        ));
    }
    Ok(QuietWindow {
        start_hour: sh,
        start_minute: sm,
        end_hour: eh,
        end_minute: em,
    })
}

fn parse_respond_within(raw: &str, file: &Path, line: usize) -> Result<u64, ConfigError> {
    let err = || {
        ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"me.respond_within\" duration \"{raw}\"; expected forms like \"8h\", \"90m\", or \"1h30m\""
            ),
            None,
        )
    };
    if raw.is_empty() {
        return Err(err());
    }

    let mut rest = raw;
    let mut total_secs: u64 = 0;
    let mut saw_hours = false;
    let mut saw_minutes = false;

    while !rest.is_empty() {
        let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digit_len == 0 {
            return Err(err());
        }
        let amount = rest[..digit_len].parse::<u64>().map_err(|_| err())?;
        let after_digits = &rest[digit_len..];
        let Some(unit) = after_digits.chars().next() else {
            return Err(err());
        };
        match unit {
            'h' if !saw_hours && !saw_minutes => {
                saw_hours = true;
                total_secs = total_secs
                    .checked_add(amount.checked_mul(3_600).ok_or_else(err)?)
                    .ok_or_else(err)?;
            }
            'm' if !saw_minutes => {
                saw_minutes = true;
                total_secs = total_secs
                    .checked_add(amount.checked_mul(60).ok_or_else(err)?)
                    .ok_or_else(err)?;
            }
            _ => return Err(err()),
        }
        rest = &after_digits[unit.len_utf8()..];
    }

    if total_secs == 0 {
        return Err(ConfigError::invalid(
            file,
            line,
            "setting \"me.respond_within\" must be greater than zero",
            None,
        ));
    }
    Ok(total_secs)
}

fn parse_iso_date(raw: &str, file: &Path, line: usize) -> Result<Date, ConfigError> {
    let bytes = raw.as_bytes();
    let strict_shape = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
    if !strict_shape {
        return Err(ConfigError::invalid(
            file,
            line,
            format!("invalid date \"{raw}\" in \"me.days_off\"; expected ISO format YYYY-MM-DD"),
            None,
        ));
    }
    raw.parse::<Date>().map_err(|_| {
        ConfigError::invalid(
            file,
            line,
            format!("invalid calendar date \"{raw}\" in \"me.days_off\""),
            None,
        )
    })
}

fn validate_repo_slug(
    slug: &str,
    file: &Path,
    line: usize,
    setting: &str,
) -> Result<String, ConfigError> {
    let Some((owner, repo)) = slug.split_once('/') else {
        return Err(ConfigError::invalid(
            file,
            line,
            format!("invalid repository \"{slug}\" in \"{setting}\"; expected \"owner/repo\""),
            None,
        ));
    };
    if PrKey::new(owner, repo, 1).is_err() {
        return Err(ConfigError::invalid(
            file,
            line,
            format!(
                "invalid repository \"{slug}\" in \"{setting}\"; expected valid GitHub \"owner/repo\""
            ),
            None,
        ));
    }
    Ok(repo.to_owned())
}

fn parse_single_team(
    raw: &str,
    file: &Path,
    table: &toml_edit::Table,
    seen_keys: &mut BTreeSet<String>,
) -> Result<TeamConfig, ConfigError> {
    let table_line = span_line(raw, table.span());
    for (k, _) in table {
        if !TEAM_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("team"),
                k,
                &TEAM_KEYS,
            ));
        }
    }

    let Some(key_item) = table.get("key") else {
        return Err(ConfigError::invalid(
            file,
            table_line,
            "missing required setting \"team.key\"",
            None,
        ));
    };
    let (key_str, key_line) = parse_string_item(raw, file, "team.key", key_item)?;
    if key_str.is_empty()
        || !key_str
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(ConfigError::invalid(
            file,
            key_line,
            format!("invalid team key \"{key_str}\"; expected ASCII letters, digits, '_' or '-'"),
            None,
        ));
    }
    if !seen_keys.insert(key_str.to_ascii_lowercase()) {
        return Err(ConfigError::invalid(
            file,
            key_line,
            format!("duplicate team key \"{key_str}\""),
            None,
        ));
    }

    let mut repos = Vec::new();
    if let Some(repos_item) = table.get("repos") {
        let entries = parse_string_array_item(raw, file, "team.repos", repos_item)?;
        for (slug, elem_line) in entries {
            validate_repo_slug(&slug, file, elem_line, "team.repos")?;
            repos.push(slug);
        }
    }

    let finish = if let Some(finish_item) = table.get("finish") {
        let (val, line) = parse_string_item(raw, file, "team.finish", finish_item)?;
        match val {
            "hold" => FinishMode::Hold,
            "auto" => FinishMode::Auto,
            _ => {
                let suggestion = suggest_closest(val, &["hold", "auto"])
                    .map(|best| format!("Did you mean \"{best}\"?"));
                return Err(ConfigError::invalid(
                    file,
                    line,
                    format!(
                        "invalid \"team.finish\" value \"{val}\"; expected \"hold\" or \"auto\""
                    ),
                    suggestion,
                ));
            }
        }
    } else {
        FinishMode::Hold
    };

    let agent = if let Some(agent_item) = table.get("agent") {
        let (val, line) = parse_string_item(raw, file, "team.agent", agent_item)?;
        Some(parse_provider_value(val, file, line, "team.agent")?)
    } else {
        None
    };

    Ok(TeamConfig {
        key: key_str.to_owned(),
        repos,
        finish,
        agent,
    })
}

fn parse_teams_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<Vec<TeamConfig>, ConfigError> {
    let Some(item) = root.get("team") else {
        return Ok(Vec::new());
    };
    let Some(tables) = item.as_array_of_tables() else {
        return Err(ConfigError::invalid(
            file,
            span_line(raw, item.span()),
            "setting \"team\" must be an array of tables ([[team]])",
            None,
        ));
    };

    let mut teams = Vec::with_capacity(tables.len());
    let mut seen_keys = BTreeSet::new();
    for table in tables {
        teams.push(parse_single_team(raw, file, table, &mut seen_keys)?);
    }
    Ok(teams)
}

#[allow(clippy::too_many_lines)]
fn parse_repos_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<Vec<RepoConfig>, ConfigError> {
    let Some(item) = root.get("repo") else {
        return Ok(Vec::new());
    };
    let Some(tables) = item.as_array_of_tables() else {
        return Err(ConfigError::invalid(
            file,
            span_line(raw, item.span()),
            "setting \"repo\" must be an array of tables ([[repo]])",
            None,
        ));
    };

    let mut repos = Vec::with_capacity(tables.len());
    let mut seen_names = BTreeSet::new();

    for table in tables {
        let table_line = span_line(raw, table.span());
        for (k, _) in table {
            if !REPO_KEYS.contains(&k) {
                let key_span = table.key(k).and_then(toml_edit::Key::span);
                return Err(unknown_key_error(
                    file,
                    span_line(raw, key_span),
                    Some("repo"),
                    k,
                    &REPO_KEYS,
                ));
            }
        }

        let Some(name_item) = table.get("name") else {
            return Err(ConfigError::invalid(
                file,
                table_line,
                "missing required setting \"repo.name\"",
                None,
            ));
        };
        let (name_str, name_line) = parse_string_item(raw, file, "repo.name", name_item)?;
        let default_rex = validate_repo_slug(name_str, file, name_line, "repo.name")?;
        if !seen_names.insert(name_str.to_ascii_lowercase()) {
            return Err(ConfigError::invalid(
                file,
                name_line,
                format!("duplicate repository \"{name_str}\" in [[repo]]"),
                None,
            ));
        }

        let Some(folder_item) = table.get("folder") else {
            return Err(ConfigError::invalid(
                file,
                table_line,
                "missing required setting \"repo.folder\"",
                None,
            ));
        };
        let (folder_str, folder_line) = parse_string_item(raw, file, "repo.folder", folder_item)?;
        let valid_folder = (folder_str.starts_with('/') && folder_str.len() > 1)
            || folder_str
                .strip_prefix("~/")
                .is_some_and(|rest| !rest.is_empty());
        if !valid_folder {
            return Err(ConfigError::invalid(
                file,
                folder_line,
                format!(
                    "invalid \"repo.folder\" value \"{folder_str}\"; folder path must start with \"/\" or \"~/\""
                ),
                None,
            ));
        }

        let rex_session = if let Some(rex_item) = table.get("rex_session") {
            let (val, line) = parse_string_item(raw, file, "repo.rex_session", rex_item)?;
            let cleaned = clean_single_line(val);
            if cleaned.is_empty() {
                return Err(ConfigError::invalid(
                    file,
                    line,
                    "setting \"repo.rex_session\" cannot be empty",
                    None,
                ));
            }
            cleaned
        } else {
            default_rex
        };

        let agent = if let Some(agent_item) = table.get("agent") {
            let (val, line) = parse_string_item(raw, file, "repo.agent", agent_item)?;
            Some(parse_provider_value(val, file, line, "repo.agent")?)
        } else {
            None
        };

        let maintainer = if let Some(maintainer_item) = table.get("maintainer") {
            parse_bool_item(raw, file, "repo.maintainer", maintainer_item)?
        } else {
            false
        };

        repos.push(RepoConfig {
            name: name_str.to_owned(),
            folder: folder_str.to_owned(),
            rex_session,
            agent,
            maintainer,
        });
    }

    Ok(repos)
}

fn parse_alerts_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<AlertsConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "alerts")? else {
        return Ok(AlertsConfig::default());
    };

    for (k, _) in table.iter() {
        if !ALERTS_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("alerts"),
                k,
                &ALERTS_KEYS,
            ));
        }
    }

    let mut cfg = AlertsConfig::default();
    if let Some(item) = table.get("notify") {
        cfg.notify = parse_bool_item(raw, file, "alerts.notify", item)?;
    }
    if let Some(item) = table.get("sound") {
        cfg.sound = parse_bool_item(raw, file, "alerts.sound", item)?;
    }
    if let Some(item) = table.get("phone") {
        cfg.phone = parse_bool_item(raw, file, "alerts.phone", item)?;
    }
    if let Some(item) = table.get("quiet") {
        let (val, line) = parse_string_item(raw, file, "alerts.quiet", item)?;
        cfg.quiet = Some(parse_quiet_window(val, file, line)?);
    }
    if let Some(item) = table.get("in_app") {
        cfg.in_app = parse_bool_item(raw, file, "alerts.in_app", item)?;
    }
    if let Some(item) = table.get("toast_duration") {
        let (val, line) = parse_string_item(raw, file, "alerts.toast_duration", item)?;
        if val == "stay" {
            cfg.toast_duration_secs = None;
        } else {
            let Ok(secs) = parse_short_duration(val, file, line, "alerts.toast_duration", false)
            else {
                let suggestion =
                    suggest_closest(val, &["stay"]).map(|best| format!("Did you mean \"{best}\"?"));
                return Err(ConfigError::invalid(
                    file,
                    line,
                    format!(
                        "invalid \"alerts.toast_duration\" value \"{val}\"; expected a duration between 3s and 60s (such as \"8s\") or \"stay\""
                    ),
                    suggestion,
                ));
            };
            if !(MIN_TOAST_DURATION_SECS..=MAX_TOAST_DURATION_SECS).contains(&secs) {
                return Err(ConfigError::invalid(
                    file,
                    line,
                    format!(
                        "setting \"alerts.toast_duration\" must be between 3s and 60s or \"stay\" (got \"{val}\")"
                    ),
                    None,
                ));
            }
            cfg.toast_duration_secs = Some(secs);
        }
    }
    if let Some(item) = table.get("agent_messages") {
        let (val, line) = parse_string_item(raw, file, "alerts.agent_messages", item)?;
        cfg.agent_messages = AgentMessageAlerts::from_str(val).map_err(|()| {
            let valid = ["off", "in_app", "all"];
            let suggestion =
                suggest_closest(val, &valid).map(|best| format!("Did you mean \"{best}\"?"));
            ConfigError::invalid(
                file,
                line,
                format!(
                    "invalid \"alerts.agent_messages\" value \"{val}\"; expected \"off\", \"in_app\", or \"all\""
                ),
                suggestion,
            )
        })?;
    }

    Ok(cfg)
}

fn parse_look_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<LookConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "look")? else {
        return Ok(LookConfig::default());
    };

    for (k, _) in table.iter() {
        if !LOOK_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("look"),
                k,
                &LOOK_KEYS,
            ));
        }
    }

    let mut cfg = LookConfig::default();
    if let Some(item) = table.get("emoji") {
        cfg.emoji = parse_bool_item(raw, file, "look.emoji", item)?;
    }
    if let Some(item) = table.get("motion") {
        cfg.motion = parse_bool_item(raw, file, "look.motion", item)?;
    }
    if let Some(item) = table.get("agent_tab_owner") {
        cfg.agent_tab_owner = parse_bool_item(raw, file, "look.agent_tab_owner", item)?;
    }
    Ok(cfg)
}

fn parse_updates_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<UpdatesConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "updates")? else {
        return Ok(UpdatesConfig::default());
    };

    for (k, _) in table.iter() {
        if !UPDATES_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("updates"),
                k,
                &UPDATES_KEYS,
            ));
        }
    }

    let mut cfg = UpdatesConfig::default();
    if let Some(item) = table.get("check") {
        cfg.check = parse_bool_item(raw, file, "updates.check", item)?;
    }
    Ok(cfg)
}

fn parse_short_duration(
    raw: &str,
    file: &Path,
    line: usize,
    setting: &str,
    allow_zero: bool,
) -> Result<u64, ConfigError> {
    let err = || {
        ConfigError::invalid(
            file,
            line,
            format!(
                "invalid \"{setting}\" duration \"{raw}\"; expected forms like \"30s\", \"2m\", or \"1m30s\""
            ),
            None,
        )
    };
    if raw.is_empty() {
        return Err(err());
    }

    let mut rest = raw;
    let mut total_secs: u64 = 0;
    let mut saw_minutes = false;
    let mut saw_seconds = false;

    while !rest.is_empty() {
        let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digit_len == 0 {
            return Err(err());
        }
        let amount = rest[..digit_len].parse::<u64>().map_err(|_| err())?;
        let after_digits = &rest[digit_len..];
        let Some(unit) = after_digits.chars().next() else {
            return Err(err());
        };
        match unit {
            'm' if !saw_minutes && !saw_seconds => {
                saw_minutes = true;
                total_secs = total_secs
                    .checked_add(amount.checked_mul(60).ok_or_else(err)?)
                    .ok_or_else(err)?;
            }
            's' if !saw_seconds => {
                saw_seconds = true;
                total_secs = total_secs.checked_add(amount).ok_or_else(err)?;
            }
            _ => return Err(err()),
        }
        rest = &after_digits[unit.len_utf8()..];
    }

    if !allow_zero && total_secs == 0 {
        return Err(ConfigError::invalid(
            file,
            line,
            format!("setting \"{setting}\" must be greater than zero"),
            None,
        ));
    }
    Ok(total_secs)
}

fn parse_refresh_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<RefreshConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "refresh")? else {
        return Ok(RefreshConfig::default());
    };

    for (k, _) in table.iter() {
        if !REFRESH_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("refresh"),
                k,
                &REFRESH_KEYS,
            ));
        }
    }

    let mut cfg = RefreshConfig::default();

    if let Some(item) = table.get("focused") {
        let (val, line) = parse_string_item(raw, file, "refresh.focused", item)?;
        let secs = parse_short_duration(val, file, line, "refresh.focused", false)?;
        if !(MIN_REFRESH_FOCUSED_SECS..=MAX_REFRESH_FOCUSED_SECS).contains(&secs) {
            return Err(ConfigError::invalid(
                file,
                line,
                format!("setting \"refresh.focused\" must be between 15s and 10m (got \"{val}\")"),
                None,
            ));
        }
        cfg.focused_secs = secs;
    }

    if let Some(item) = table.get("unfocused") {
        let (val, line) = parse_string_item(raw, file, "refresh.unfocused", item)?;
        let secs = parse_short_duration(val, file, line, "refresh.unfocused", false)?;
        if !(MIN_REFRESH_UNFOCUSED_SECS..=MAX_REFRESH_UNFOCUSED_SECS).contains(&secs) {
            return Err(ConfigError::invalid(
                file,
                line,
                format!(
                    "setting \"refresh.unfocused\" must be between 30s and 30m (got \"{val}\")"
                ),
                None,
            ));
        }
        if secs < cfg.focused_secs {
            return Err(ConfigError::invalid(
                file,
                line,
                format!(
                    "setting \"refresh.unfocused\" ({val}) must be at least \"refresh.focused\" ({})",
                    format_refresh_duration(cfg.focused_secs)
                ),
                None,
            ));
        }
        cfg.unfocused_secs = secs;
    } else {
        cfg.unfocused_secs = DEFAULT_REFRESH_UNFOCUSED_SECS.max(cfg.focused_secs);
    }

    Ok(cfg)
}

fn parse_watch_section(
    raw: &str,
    file: &Path,
    root: &dyn TableLike,
) -> Result<WatchConfig, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "watch")? else {
        return Ok(WatchConfig::default());
    };

    for (k, _) in table.iter() {
        if !WATCH_KEYS.contains(&k) {
            let key_span = table.key(k).and_then(toml_edit::Key::span);
            return Err(unknown_key_error(
                file,
                span_line(raw, key_span),
                Some("watch"),
                k,
                &WATCH_KEYS,
            ));
        }
    }

    let mut cfg = WatchConfig::default();

    if let Some(item) = table.get("poll") {
        let (val, line) = parse_string_item(raw, file, "watch.poll", item)?;
        let secs = parse_short_duration(val, file, line, "watch.poll", false)?;
        if !(MIN_WATCH_POLL_SECS..=MAX_WATCH_POLL_SECS).contains(&secs) {
            return Err(ConfigError::invalid(
                file,
                line,
                format!("setting \"watch.poll\" must be between 15s and 5m (got \"{val}\")"),
                None,
            ));
        }
        cfg.poll_secs = secs;
    }

    if let Some(item) = table.get("settle") {
        let (val, line) = parse_string_item(raw, file, "watch.settle", item)?;
        let secs = parse_short_duration(val, file, line, "watch.settle", true)?;
        if !(MIN_WATCH_SETTLE_SECS..=MAX_WATCH_SETTLE_SECS).contains(&secs) {
            return Err(ConfigError::invalid(
                file,
                line,
                format!("setting \"watch.settle\" must be between 0s and 5m (got \"{val}\")"),
                None,
            ));
        }
        cfg.settle_secs = secs;
    }

    if let Some(item) = table.get("max_settle") {
        let (val, line) = parse_string_item(raw, file, "watch.max_settle", item)?;
        let secs = parse_short_duration(val, file, line, "watch.max_settle", false)?;
        if !(MIN_WATCH_MAX_SETTLE_SECS..=MAX_WATCH_MAX_SETTLE_SECS).contains(&secs) {
            return Err(ConfigError::invalid(
                file,
                line,
                format!("setting \"watch.max_settle\" must be between 30s and 15m (got \"{val}\")"),
                None,
            ));
        }
        if secs < cfg.settle_secs {
            return Err(ConfigError::invalid(
                file,
                line,
                format!(
                    "setting \"watch.max_settle\" ({val}) must be at least \"watch.settle\" ({})",
                    format_refresh_duration(cfg.settle_secs)
                ),
                None,
            ));
        }
        cfg.max_settle_secs = secs;
    } else {
        cfg.max_settle_secs = DEFAULT_WATCH_MAX_SETTLE_SECS.max(cfg.settle_secs);
    }

    Ok(cfg)
}

fn parse_keys_section(raw: &str, file: &Path, root: &dyn TableLike) -> Result<Keymap, ConfigError> {
    let Some(table) = expect_table(raw, file, root, "keys")? else {
        return Ok(Keymap::default());
    };

    let valid_action_names: Vec<&str> = KeyAction::ALL
        .iter()
        .map(|action| action.config_name())
        .collect();
    let mut overrides: BTreeMap<KeyAction, (Vec<KeyCode>, usize)> = BTreeMap::new();

    for (k, item) in table.iter() {
        let key_line = span_line(raw, table.key(k).and_then(toml_edit::Key::span));
        let Some(action) = KeyAction::from_config_name(k) else {
            return Err(unknown_key_error(
                file,
                key_line,
                Some("keys"),
                k,
                &valid_action_names,
            ));
        };

        let val_line = span_line(raw, item.span());
        let parsed_keys = match item.as_value() {
            Some(Value::String(s)) => {
                let code = parse_key_code(s.value()).map_err(|(msg, hint)| {
                    ConfigError::invalid(file, val_line, format!("keys.{k}: {msg}"), hint)
                })?;
                vec![code]
            }
            Some(Value::Array(arr)) => {
                let mut codes = Vec::with_capacity(arr.len());
                for elem in arr {
                    let elem_line = span_line(raw, elem.span());
                    let Some(s) = elem.as_str() else {
                        return Err(ConfigError::invalid(
                            file,
                            elem_line,
                            format!("entries in \"keys.{k}\" must be strings"),
                            None,
                        ));
                    };
                    let code = parse_key_code(s).map_err(|(msg, hint)| {
                        ConfigError::invalid(file, elem_line, format!("keys.{k}: {msg}"), hint)
                    })?;
                    codes.push(code);
                }
                codes
            }
            _ => {
                return Err(ConfigError::invalid(
                    file,
                    val_line,
                    format!("setting \"keys.{k}\" must be a key string or array of key strings"),
                    None,
                ));
            }
        };

        overrides.insert(action, (parsed_keys, val_line));
    }

    Keymap::from_overrides(&overrides, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_complete_example_toml() -> String {
        let marker = "## A complete file";
        let section = CONFIG_DOCS
            .split_once(marker)
            .expect("docs/configuration.md must have 'A complete file' section")
            .1;
        let after_fence = section
            .split_once("```toml\n")
            .expect("complete file section must contain a ```toml block")
            .1;
        let toml_body = after_fence
            .split_once("\n```")
            .expect("toml code block must be closed")
            .0;
        toml_body.to_owned()
    }

    #[test]
    fn complete_example_in_docs_configuration_parses_cleanly() {
        let toml_src = extract_complete_example_toml();
        let cfg = Config::parse_str(&toml_src, Path::new("docs/configuration.md"))
            .expect("documented complete file must parse cleanly");

        assert_eq!(cfg.owners, vec!["acme"]);
        assert_eq!(cfg.update_bots, vec!["acme-renovate"]);
        assert_eq!(cfg.agent.default, AgentProvider::Claude);
        assert_eq!(cfg.agent.report, AgentProvider::Claude);
        assert_eq!(cfg.me.work_days, Weekday::MON_TO_FRI);
        assert_eq!(cfg.me.work_hours.to_string(), "09:00-17:00");
        assert_eq!(cfg.me.respond_within_secs, 8 * 3_600);
        assert_eq!(
            cfg.me.days_off,
            vec![Date::constant(2026, 12, 24), Date::constant(2026, 12, 25)]
        );
        assert_eq!(cfg.teams.len(), 2);
        assert_eq!(cfg.teams[0].key, "WEB");
        assert_eq!(cfg.teams[0].finish, FinishMode::Hold);
        assert_eq!(cfg.teams[0].agent, Some(AgentProvider::Antigravity));
        assert_eq!(cfg.teams[1].key, "API");
        assert_eq!(cfg.teams[1].finish, FinishMode::Auto);
        assert_eq!(cfg.teams[1].agent, Some(AgentProvider::Codex));
        assert_eq!(cfg.repos.len(), 2);
        assert_eq!(cfg.repos[0].rex_session, "web-app");
        assert_eq!(cfg.repos[1].rex_session, "backend");
        assert_eq!(cfg.repos[1].agent, Some(AgentProvider::Grok));
        assert_eq!(
            cfg.alerts.quiet.map(|q| q.to_string()).as_deref(),
            Some("18:00-08:30")
        );
        assert!(cfg.alerts.quiet.expect("quiet window").contains_time(23, 0));
        assert!(cfg.alerts.quiet.expect("quiet window").contains_time(7, 30));
        assert!(!cfg.alerts.quiet.expect("quiet window").contains_time(12, 0));
        assert_eq!(cfg.keys.keys_for(KeyAction::Browser), &[KeyCode::Char('b')]);
        assert_eq!(
            cfg.keys.action_for(FocusContext::Board, KeyCode::Char('o')),
            None
        );
    }

    #[test]
    fn minimal_config_applies_all_documented_defaults() {
        let cfg = Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml"))
            .expect("minimal config parses");
        assert_eq!(cfg.owners, vec!["acme"]);
        assert_eq!(cfg.update_bots, Vec::<String>::new());
        assert_eq!(cfg.agent, AgentConfig::default());
        assert_eq!(cfg.me, MeConfig::default());
        assert_eq!(cfg.teams, Vec::<TeamConfig>::new());
        assert_eq!(cfg.repos, Vec::<RepoConfig>::new());
        assert_eq!(cfg.alerts, AlertsConfig::default());
        assert_eq!(cfg.look, LookConfig::default());
        assert_eq!(cfg.keys, Keymap::default());
    }

    #[test]
    fn agent_precedence_and_report_inheritance_follow_spec() {
        let toml = r#"
owners = ["acme"]

[agent]
default = "codex"

[[team]]
key = "API"
repos = ["acme/api"]
agent = "antigravity"

[[repo]]
name = "acme/api"
folder = "~/code/api"
agent = "grok"
"#;
        let cfg = Config::parse_str(toml, Path::new("config.toml")).expect("valid config");
        assert_eq!(cfg.agent.report, AgentProvider::Codex);

        let api_pr = PrKey::parse("acme/api#121").expect("valid key");
        let web_pr = PrKey::parse("acme/web-app#95").expect("valid key");

        let explicit = cfg.resolve_agent(Some(AgentProvider::Claude), &api_pr, Some("API"));
        assert_eq!(explicit.winner.provider, AgentProvider::Claude);
        assert_eq!(explicit.winner.source, AgentResolutionSource::Explicit);
        assert_eq!(explicit.fallbacks.len(), 3);

        let repo_win = cfg.resolve_agent(None, &api_pr, Some("API"));
        assert_eq!(repo_win.winner.provider, AgentProvider::Grok);
        assert_eq!(
            repo_win.winner.source,
            AgentResolutionSource::Repo("acme/api".to_owned())
        );

        let team_win = cfg.resolve_agent(None, &web_pr, Some("API"));
        assert_eq!(team_win.winner.provider, AgentProvider::Antigravity);
        assert_eq!(
            team_win.winner.source,
            AgentResolutionSource::Team("API".to_owned())
        );

        let default_win = cfg.resolve_agent(None, &web_pr, None);
        assert_eq!(default_win.winner.provider, AgentProvider::Codex);
        assert_eq!(default_win.winner.source, AgentResolutionSource::Default);
    }

    #[test]
    fn xdg_path_resolution_honors_override_xdg_and_home() {
        let explicit = Path::new("/etc/riposte/custom.toml");
        assert_eq!(
            resolve_config_path_with_env(
                Some(explicit),
                Some(OsStr::new("/xdg")),
                Some(OsStr::new("/home/mina"))
            )
            .expect("explicit wins"),
            explicit
        );
        assert_eq!(
            resolve_config_path_with_env(
                None,
                Some(OsStr::new("/xdg")),
                Some(OsStr::new("/home/mina"))
            )
            .expect("xdg wins"),
            PathBuf::from("/xdg/riposte/config.toml")
        );
        assert_eq!(
            resolve_config_path_with_env(
                None,
                Some(OsStr::new("")),
                Some(OsStr::new("/home/mina"))
            )
            .expect("empty xdg falls back to home"),
            PathBuf::from("/home/mina/.config/riposte/config.toml")
        );
        assert!(resolve_config_path_with_env(None, None, None).is_err());
    }

    #[test]
    fn unknown_keys_report_exact_line_and_levenshtein_suggestion() {
        let toml = "owners = [\"acme\"]\n\n\n\n\n\n[me]\nrespond_witin = \"8h\"\n";
        let err = Config::parse_str(toml, Path::new("/home/mina/.config/riposte/config.toml"))
            .expect_err("typo must fail");
        let diag = err.diagnostic().expect("structured diagnostic");
        assert_eq!(diag.line, 8);
        assert!(diag.message.contains("me.respond_witin"));
        assert_eq!(
            diag.suggestion.as_deref(),
            Some("Did you mean \"respond_within\"?")
        );

        let top_typo = "owners = [\"acme\"]\nupdate_bot = []\n";
        let err2 = Config::parse_str(top_typo, Path::new("config.toml")).expect_err("top typo");
        let diag2 = err2.diagnostic().expect("structured diagnostic");
        assert_eq!(diag2.line, 2);
        assert_eq!(
            diag2.suggestion.as_deref(),
            Some("Did you mean \"update_bots\"?")
        );

        let team_typo = "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\nfinsh = \"hold\"\n";
        let err3 = Config::parse_str(team_typo, Path::new("config.toml")).expect_err("team typo");
        let diag3 = err3.diagnostic().expect("structured diagnostic");
        assert_eq!(diag3.line, 4);
        assert_eq!(
            diag3.suggestion.as_deref(),
            Some("Did you mean \"finish\"?")
        );
    }

    #[test]
    fn keymap_validation_enforces_enter_editor_search_and_context_rules() {
        // Valid shared key across mutually exclusive contexts:
        // "b" on Board (browser) and "b" on Week (open_report).
        let shared_ok = r#"
owners = ["acme"]
[keys]
browser = "b"
open_report = "b"
"#;
        let cfg = Config::parse_str(shared_ok, Path::new("config.toml")).expect("valid shared key");
        assert_eq!(
            cfg.keys.action_for(FocusContext::Board, KeyCode::Char('b')),
            Some(KeyAction::Browser)
        );
        assert_eq!(
            cfg.keys.action_for(FocusContext::Week, KeyCode::Char('b')),
            Some(KeyAction::OpenReport)
        );

        // Replacing default frees old key so another action in the same context can take it.
        let swap_ok = r#"
owners = ["acme"]
[keys]
browser = "b"
find = "o"
"#;
        assert!(Config::parse_str(swap_ok, Path::new("config.toml")).is_ok());

        // Collision within same focus context fails.
        let collision = "owners = [\"acme\"]\n[keys]\nbrowser = \"q\"\n";
        let col_err = Config::parse_str(collision, Path::new("config.toml"))
            .expect_err("board collision must fail");
        assert!(col_err.to_string().contains("duplicate keybinding"));

        // Enter forbidden on dangerous actions and every other non-Enter action.
        for forbidden in [
            "go_ahead",
            "confirm",
            "confirm_stop",
            "start_auto",
            "fleche_auto",
            "browser",
            "acknowledge",
        ] {
            let src = format!("owners = [\"acme\"]\n[keys]\n{forbidden} = \"enter\"\n");
            let err = Config::parse_str(&src, Path::new("config.toml"))
                .expect_err("Enter must be rejected");
            assert!(
                err.to_string().contains("physical Enter is reserved"),
                "unexpected error for {forbidden}: {err}"
            );
        }

        // Printable chars and space forbidden for EVERY action active in Editor or Search.
        for (action, bad_key) in [
            ("back", "z"),
            ("back", "space"),
            ("send", "space"),
            ("send", "s"),
            ("apply_filter", "space"),
            ("previous_result", "k"),
            ("next_result", "j"),
            ("page_up", "u"),
            ("page_down", "space"),
        ] {
            let src = format!("owners = [\"acme\"]\n[keys]\n{action} = \"{bad_key}\"\n");
            let err = Config::parse_str(&src, Path::new("config.toml"))
                .expect_err("printable text-entry binding must fail");
            assert!(
                err.to_string().contains("editor or search"),
                "unexpected error for {action}={bad_key}: {err}"
            );
        }

        // Named non-printable rebind in Editor/Search (without colliding) succeeds.
        let non_printable_ok =
            "owners = [\"acme\"]\n[keys]\nprevious_result = \"left\"\nnext_result = \"right\"\n";
        assert!(Config::parse_str(non_printable_ok, Path::new("config.toml")).is_ok());
    }

    #[test]
    fn duration_and_schema_validations_reject_invalid_values() {
        let valid_durations = [("8h", 28_800), ("90m", 5_400), ("1h30m", 5_400)];
        for (input, expected) in valid_durations {
            let src = format!("owners = [\"acme\"]\n[me]\nrespond_within = \"{input}\"\n");
            let cfg = Config::parse_str(&src, Path::new("config.toml")).expect("valid duration");
            assert_eq!(cfg.me.respond_within_secs, expected);
        }

        for bad in [
            "owners = []\n",
            "owners = [\"bad--owner\"]\n",
            "owners = [\"acme\"]\n[me]\nrespond_within = \"0h\"\n",
            "owners = [\"acme\"]\n[me]\nrespond_within = \"30m1h\"\n",
            "owners = [\"acme\"]\n[me]\nwork_hours = \"9:00-17:00\"\n",
            "owners = [\"acme\"]\n[me]\nwork_hours = \"18:00-09:00\"\n",
            "owners = [\"acme\"]\n[me]\ndays_off = [\"2026-02-30\"]\n",
            "owners = [\"acme\"]\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"code/web-app\"\n",
            "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\n[[team]]\nkey = \"web\"\n",
            "owners = [\"acme\"]\n[alerts]\nquiet = \"09:00-09:00\"\n",
        ] {
            assert!(
                Config::parse_str(bad, Path::new("config.toml")).is_err(),
                "expected invalid config to fail: {bad}"
            );
        }
    }

    fn assert_reloaded_exposure(outcome: ReloadOutcome) -> AutoExposure {
        match outcome {
            ReloadOutcome::Reloaded {
                newly_exposed: Some(exp),
            } => exp,
            other => {
                assert!(
                    matches!(
                        other,
                        ReloadOutcome::Reloaded {
                            newly_exposed: Some(_)
                        }
                    ),
                    "expected Reloaded with newly_exposed, got {other:?}"
                );
                AutoExposure {
                    exposure_id: 0,
                    teams: Vec::new(),
                    repos: Vec::new(),
                }
            }
        }
    }

    #[test]
    fn live_reloader_keeps_last_valid_on_error_and_tracks_monotonic_auto_exposures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");

        let v1 = "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\nfinish = \"hold\"\n[[team]]\nkey = \"API\"\nrepos = [\"acme/api\"]\nfinish = \"hold\"\n";
        fs::write(&path, v1).expect("write v1");
        let mut reloader = ConfigReloader::load(&path).expect("load v1");
        assert_eq!(reloader.poll_reload(), ReloadOutcome::Unchanged);
        assert!(reloader.pending_auto_exposure().is_none());

        // Reload 1: invalid edit keeps v1 active and surfaces structured error.
        fs::write(&path, "owners = [\"acme\"]\n[me]\nrespond_witin = \"8h\"\n").expect("write bad");
        let ReloadOutcome::Error(diag) = reloader.poll_reload() else {
            assert!(reloader.reload_error().is_some());
            return;
        };
        assert_eq!(diag.line, 3);
        assert_eq!(
            diag.suggestion.as_deref(),
            Some("Did you mean \"respond_within\"?")
        );
        assert_eq!(reloader.active_config().teams.len(), 2);

        // Reload 2: valid edit exposes API as auto -> exposure_id = 1.
        let v2 = v1.replace(
            "repos = [\"acme/api\"]\nfinish = \"hold\"",
            "repos = [\"acme/api\"]\nfinish = \"auto\"",
        );
        fs::write(&path, &v2).expect("write v2");
        let exp1 = assert_reloaded_exposure(reloader.poll_reload());
        assert_eq!(exp1.exposure_id, 1);
        assert_eq!(exp1.teams, vec!["API"]);
        assert_eq!(exp1.repos, vec!["acme/api"]);
        assert!(reloader.reload_error().is_none());

        // Reload 3: adding a new repo to already-auto API emits exposure_id = 2.
        let v3 = v2.replace(
            "repos = [\"acme/api\"]",
            "repos = [\"acme/api\", \"acme/design-kit\"]",
        );
        fs::write(&path, &v3).expect("write v3");
        let exp2 = assert_reloaded_exposure(reloader.poll_reload());
        assert_eq!(exp2.exposure_id, 2);
        assert_eq!(exp2.teams, Vec::<String>::new());
        assert_eq!(exp2.repos, vec!["acme/design-kit"]);

        // Acknowledging earlier exposure_id (1) MUST NOT clear exposure_id (2).
        assert!(!reloader.acknowledge_auto_exposure(exp1.exposure_id));
        let pending = reloader.pending_auto_exposure().expect("still pending");
        assert_eq!(pending.exposure_id, exp2.exposure_id);
        assert_eq!(pending.teams, vec!["API"]);
        assert_eq!(pending.repos, vec!["acme/api", "acme/design-kit"]);
        assert!(reloader.acknowledge_auto_exposure(exp2.exposure_id));
        assert!(reloader.pending_auto_exposure().is_none());

        // Reload 4: later flipping WEB to auto creates exposure_id = 3; acknowledging 2 fails.
        let v4 = v3.replace("finish = \"hold\"", "finish = \"auto\"");
        fs::write(&path, v4).expect("write v4");
        let exp3 = assert_reloaded_exposure(reloader.poll_reload());
        assert_eq!(exp3.exposure_id, 3);
        assert_eq!(exp3.teams, vec!["WEB"]);
        assert_eq!(exp3.repos, vec!["acme/web-app"]);
        assert!(!reloader.acknowledge_auto_exposure(exp2.exposure_id));
        assert!(reloader.acknowledge_auto_exposure(exp3.exposure_id));
    }

    #[tokio::test]
    async fn watcher_detects_edits_within_one_second() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        fs::write(&path, "owners = [\"acme\"]\n").expect("write initial");

        let reloader = ConfigReloader::load(&path).expect("load initial");
        let cancel = CancellationToken::new();
        let mut handle = reloader.spawn_watcher(Duration::from_millis(50), cancel.clone());
        assert_eq!(handle.poll_interval(), Duration::from_millis(50));

        fs::write(&path, "owners = [\"acme\"]\n[look]\nemoji = false\n").expect("update file");
        tokio::time::timeout(Duration::from_secs(1), handle.changed())
            .await
            .expect("watcher must notify within 1 second")
            .expect("watch channel open");
        assert!(!handle.state().active.look.emoji);
        cancel.cancel();
    }

    #[tokio::test]
    async fn watcher_handle_clamps_interval_and_acknowledges_auto_exposures() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");

        let v1 = "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\nfinish = \"hold\"\n[[team]]\nkey = \"API\"\nrepos = [\"acme/api\"]\nfinish = \"hold\"\n";
        fs::write(&path, v1).expect("write v1");

        // Passing an interval larger than 1 s MUST be clamped to <= 1 s.
        let reloader_clamped = ConfigReloader::load(&path).expect("load clamped");
        let cancel_clamped = CancellationToken::new();
        let clamped_handle =
            reloader_clamped.spawn_watcher(Duration::from_secs(60), cancel_clamped.clone());
        assert!(clamped_handle.poll_interval() <= MAX_RELOAD_POLL_INTERVAL);
        cancel_clamped.cancel();

        let reloader = ConfigReloader::load(&path).expect("load initial");
        let cancel = CancellationToken::new();
        let mut handle = reloader.spawn_watcher(Duration::from_millis(50), cancel.clone());
        let mut subscriber = handle.subscribe();
        assert!(handle.state().pending_auto_exposure.is_none());

        // Reload 1: expose API as auto.
        let v2 = v1.replace(
            "repos = [\"acme/api\"]\nfinish = \"hold\"",
            "repos = [\"acme/api\"]\nfinish = \"auto\"",
        );
        fs::write(&path, &v2).expect("write v2");
        tokio::time::timeout(Duration::from_secs(1), handle.changed())
            .await
            .expect("detect auto exposure within 1 s")
            .expect("channel open");
        let exp1 = handle
            .state()
            .pending_auto_exposure
            .expect("pending exposure after API -> auto");
        assert_eq!(exp1.exposure_id, 1);
        assert_eq!(exp1.teams, vec!["API"]);

        // Wrong exposure_id is rejected; matching exposure_id clears pending warning and notifies
        // watch subscribers cleanly.
        assert!(
            !handle
                .acknowledge_auto_exposure(exp1.exposure_id + 99)
                .await
        );
        assert!(handle.state().pending_auto_exposure.is_some());
        assert!(handle.acknowledge_auto_exposure(exp1.exposure_id).await);
        tokio::time::timeout(Duration::from_secs(1), handle.changed())
            .await
            .expect("ack publishes cleared state")
            .expect("channel open");
        assert!(handle.state().pending_auto_exposure.is_none());
        assert!(
            subscriber
                .borrow_and_update()
                .pending_auto_exposure
                .is_none()
        );

        // Reload 2: expose WEB as auto -> surfaces a fresh unacknowledged exposure_id.
        let v3 = v2.replace(
            "repos = [\"acme/web-app\"]\nfinish = \"hold\"",
            "repos = [\"acme/web-app\"]\nfinish = \"auto\"",
        );
        fs::write(&path, &v3).expect("write v3");
        tokio::time::timeout(Duration::from_secs(1), handle.changed())
            .await
            .expect("detect second auto exposure within 1 s")
            .expect("channel open");
        let exp2 = handle
            .state()
            .pending_auto_exposure
            .expect("second pending exposure");
        assert!(exp2.exposure_id > exp1.exposure_id);
        assert_eq!(exp2.teams, vec!["WEB"]);
        assert!(!handle.acknowledge_auto_exposure(exp1.exposure_id).await);
        assert!(handle.acknowledge_auto_exposure(exp2.exposure_id).await);
        tokio::time::timeout(Duration::from_secs(1), handle.changed())
            .await
            .expect("second ack publishes cleared state")
            .expect("channel open");
        assert!(handle.state().pending_auto_exposure.is_none());
        cancel.cancel();
    }

    #[test]
    fn config_diagnostics_strip_terminal_escape_sequences() {
        let hostile_toml = "owners = [\"acme\\u001b[31m\"]\n";
        let hostile_path = Path::new("/tmp/cfg\x1b]0;spoof\x07/config.toml");
        let err = Config::parse_str(hostile_toml, hostile_path)
            .expect_err("owner with ESC must fail validation");
        let diag = err.diagnostic().expect("structured diagnostic");
        let rendered = diag.to_string();
        assert!(
            !rendered.contains('\x1b'),
            "ConfigDiagnostic::to_string() must emit zero ESC bytes: {rendered:?}"
        );
        assert!(
            !diag.message.contains('\x1b'),
            "ConfigDiagnostic::message must contain zero ESC bytes: {:?}",
            diag.message
        );
        assert!(
            !err.to_string().contains('\x1b'),
            "ConfigError::to_string() must emit zero ESC bytes"
        );
    }

    #[test]
    fn update_bots_rejects_search_qualifier_injection_and_accepts_valid_logins() {
        let valid = "owners = [\"acme\"]\nupdate_bots = [\"acme-renovate\", \"renovate[bot]\", \"dependabot[bot]\"]\n";
        let cfg = Config::parse_str(valid, Path::new("config.toml")).expect("valid bot logins");
        assert_eq!(
            cfg.update_bots,
            vec!["acme-renovate", "renovate[bot]", "dependabot[bot]"]
        );

        for malicious in [
            "bot is:private org:other",
            "bot\nauthor:evil",
            "bot\" OR is:private",
            "bot(evil)",
            "[bot]",
            "renovate[bot][bot]",
            "renovate[BOT]",
            "app/renovate",
            "-leading",
            "trailing-",
            "double--hyphen",
            "bot\x1b[31m",
        ] {
            let escaped = malicious
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
                .replace('\x1b', "\\u001b");
            let src = format!("owners = [\"acme\"]\nupdate_bots = [\"{escaped}\"]\n");
            let err = Config::parse_str(&src, Path::new("config.toml"))
                .expect_err("malicious update_bot must be rejected");
            assert!(
                !err.to_string().contains('\x1b'),
                "diagnostic for {malicious:?} must never contain ESC"
            );
        }
    }

    #[test]
    fn configured_repos_deduplicates_team_and_repo_entries_case_insensitively() {
        let src = r#"
owners = ["acme"]

[[team]]
key = "WEB"
repos = ["acme/web-app", "acme/design-kit"]

[[team]]
key = "API"
repos = ["acme/api", "ACME/WEB-APP"]

[[repo]]
name = "acme/api"
folder = "~/dev/api"

[[repo]]
name = "acme/cli-helper"
folder = "~/dev/cli-helper"
"#;
        let cfg = Config::parse_str(src, Path::new("config.toml")).expect("valid config");
        assert_eq!(
            cfg.configured_repos(),
            vec![
                "acme/web-app",
                "acme/design-kit",
                "acme/api",
                "acme/cli-helper"
            ]
        );

        let minimal = Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml"))
            .expect("minimal config");
        assert_eq!(minimal.configured_repos(), Vec::<String>::new());
    }

    #[test]
    fn look_agent_tab_owner_defaults_true_parses_false_and_rejects_non_bool() {
        let default_cfg =
            Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml")).expect("default");
        assert!(default_cfg.look.agent_tab_owner);

        let hidden = Config::parse_str(
            "owners = [\"acme\"]\n\n[look]\nagent_tab_owner = false\n",
            Path::new("config.toml"),
        )
        .expect("valid false");
        assert!(!hidden.look.agent_tab_owner);

        let invalid = Config::parse_str(
            "owners = [\"acme\"]\n\n[look]\nagent_tab_owner = \"no\"\n",
            Path::new("config.toml"),
        )
        .expect_err("non-boolean must be rejected");
        let diag = invalid.diagnostic().expect("diagnostic");
        assert_eq!(diag.line, 4);
    }

    #[test]
    fn updates_check_defaults_true_parses_false_and_validates_keys() {
        let default_cfg =
            Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml")).expect("default");
        assert!(default_cfg.updates.check);

        let disabled = Config::parse_str(
            "owners = [\"acme\"]\n\n[updates]\ncheck = false\n",
            Path::new("config.toml"),
        )
        .expect("valid false");
        assert!(!disabled.updates.check);

        let invalid = Config::parse_str(
            "owners = [\"acme\"]\n\n[updates]\ncheck = \"never\"\n",
            Path::new("config.toml"),
        )
        .expect_err("non-boolean must be rejected");
        let diag = invalid.diagnostic().expect("diagnostic");
        assert_eq!(diag.line, 4);

        let typo = Config::parse_str(
            "owners = [\"acme\"]\n\n[updates]\nchek = false\n",
            Path::new("config.toml"),
        )
        .expect_err("typo must be rejected");
        let diag = typo.diagnostic().expect("diagnostic");
        assert_eq!(diag.line, 4);
        assert_eq!(diag.suggestion.as_deref(), Some("Did you mean \"check\"?"));
    }

    #[test]
    fn refresh_cadence_defaults_parses_custom_and_validates_bounds_and_order() {
        let default_cfg =
            Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml")).expect("default");
        assert_eq!(
            default_cfg.refresh.focused_secs,
            DEFAULT_REFRESH_FOCUSED_SECS
        );
        assert_eq!(
            default_cfg.refresh.unfocused_secs,
            DEFAULT_REFRESH_UNFOCUSED_SECS
        );
        assert_eq!(format_refresh_duration(30), "30s");
        assert_eq!(format_refresh_duration(120), "2m");
        assert_eq!(format_refresh_duration(90), "1m30s");

        let custom = Config::parse_str(
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"20s\"\nunfocused = \"1m30s\"\n",
            Path::new("config.toml"),
        )
        .expect("valid custom refresh");
        assert_eq!(custom.refresh.focused_secs, 20);
        assert_eq!(custom.refresh.unfocused_secs, 90);

        // Omitting unfocused when focused > 2m raises unfocused to match focused.
        let focused_only = Config::parse_str(
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"4m\"\n",
            Path::new("config.toml"),
        )
        .expect("focused-only refresh");
        assert_eq!(focused_only.refresh.focused_secs, 240);
        assert_eq!(focused_only.refresh.unfocused_secs, 240);

        // Below minimum focused (15s) rejected with line number.
        let too_fast = Config::parse_str(
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"10s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("10s focused must fail");
        assert_eq!(too_fast.diagnostic().expect("diag").line, 4);

        // Below minimum unfocused (30s) rejected.
        let unfocused_too_fast = Config::parse_str(
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"15s\"\nunfocused = \"20s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("20s unfocused must fail");
        assert_eq!(unfocused_too_fast.diagnostic().expect("diag").line, 5);

        // unfocused < focused rejected.
        let inverted = Config::parse_str(
            "owners = [\"acme\"]\n\n[refresh]\nfocused = \"2m\"\nunfocused = \"1m\"\n",
            Path::new("config.toml"),
        )
        .expect_err("unfocused < focused must fail");
        assert_eq!(inverted.diagnostic().expect("diag").line, 5);

        // Unknown key reports suggestion.
        let typo = Config::parse_str(
            "owners = [\"acme\"]\n\n[refresh]\nfocsed = \"30s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("typo must fail");
        let diag = typo.diagnostic().expect("diag");
        assert_eq!(diag.line, 4);
        assert_eq!(
            diag.suggestion.as_deref(),
            Some("Did you mean \"focused\"?")
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn watch_preferences_defaults_parses_custom_and_validates_bounds_and_order() {
        let default_cfg =
            Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml")).expect("default");
        assert_eq!(default_cfg.watch.poll_secs, DEFAULT_WATCH_POLL_SECS);
        assert_eq!(default_cfg.watch.settle_secs, DEFAULT_WATCH_SETTLE_SECS);
        assert_eq!(
            default_cfg.watch.max_settle_secs,
            DEFAULT_WATCH_MAX_SETTLE_SECS
        );

        let custom = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"30s\"\nsettle = \"45s\"\nmax_settle = \"2m\"\n",
            Path::new("config.toml"),
        )
        .expect("valid custom watch");
        assert_eq!(custom.watch.poll_secs, 30);
        assert_eq!(custom.watch.settle_secs, 45);
        assert_eq!(custom.watch.max_settle_secs, 120);

        // Zero settle opts out of comment/push waiting while keeping default max_settle.
        let zero_settle = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nsettle = \"0s\"\n",
            Path::new("config.toml"),
        )
        .expect("zero settle must be accepted");
        assert_eq!(zero_settle.watch.settle_secs, 0);
        assert_eq!(
            zero_settle.watch.max_settle_secs,
            DEFAULT_WATCH_MAX_SETTLE_SECS
        );

        // Omitting max_settle when settle > 3m raises max_settle to match settle.
        let settle_only = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nsettle = \"4m\"\n",
            Path::new("config.toml"),
        )
        .expect("settle-only watch");
        assert_eq!(settle_only.watch.settle_secs, 240);
        assert_eq!(settle_only.watch.max_settle_secs, 240);

        // Exact lower and upper boundary values are accepted.
        let min_bounds = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"15s\"\nsettle = \"0s\"\nmax_settle = \"30s\"\n",
            Path::new("config.toml"),
        )
        .expect("minimum bounds accepted");
        assert_eq!(min_bounds.watch.poll_secs, MIN_WATCH_POLL_SECS);
        assert_eq!(min_bounds.watch.settle_secs, MIN_WATCH_SETTLE_SECS);
        assert_eq!(min_bounds.watch.max_settle_secs, MIN_WATCH_MAX_SETTLE_SECS);

        let max_bounds = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"5m\"\nsettle = \"5m\"\nmax_settle = \"15m\"\n",
            Path::new("config.toml"),
        )
        .expect("maximum bounds accepted");
        assert_eq!(max_bounds.watch.poll_secs, MAX_WATCH_POLL_SECS);
        assert_eq!(max_bounds.watch.settle_secs, MAX_WATCH_SETTLE_SECS);
        assert_eq!(max_bounds.watch.max_settle_secs, MAX_WATCH_MAX_SETTLE_SECS);

        // Out-of-range poll, settle, and max_settle rejected with exact line numbers.
        let poll_too_fast = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"10s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("10s poll must fail");
        assert_eq!(poll_too_fast.diagnostic().expect("diag").line, 4);

        let poll_too_slow = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"6m\"\n",
            Path::new("config.toml"),
        )
        .expect_err("6m poll must fail");
        assert_eq!(poll_too_slow.diagnostic().expect("diag").line, 4);

        let poll_zero = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"0s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("0s poll must fail");
        assert_eq!(poll_zero.diagnostic().expect("diag").line, 4);

        let settle_too_long = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nsettle = \"6m\"\n",
            Path::new("config.toml"),
        )
        .expect_err("6m settle must fail");
        assert_eq!(settle_too_long.diagnostic().expect("diag").line, 4);

        let max_settle_too_short = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nmax_settle = \"20s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("20s max_settle must fail");
        assert_eq!(max_settle_too_short.diagnostic().expect("diag").line, 4);

        let max_settle_too_long = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nmax_settle = \"16m\"\n",
            Path::new("config.toml"),
        )
        .expect_err("16m max_settle must fail");
        assert_eq!(max_settle_too_long.diagnostic().expect("diag").line, 4);

        let max_settle_zero = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nmax_settle = \"0s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("0s max_settle must fail");
        assert_eq!(max_settle_zero.diagnostic().expect("diag").line, 4);

        let malformed_unit = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\npoll = \"1h\"\n",
            Path::new("config.toml"),
        )
        .expect_err("unsupported unit must fail");
        assert_eq!(malformed_unit.diagnostic().expect("diag").line, 4);

        // max_settle < settle rejected.
        let inverted = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nsettle = \"2m\"\nmax_settle = \"1m\"\n",
            Path::new("config.toml"),
        )
        .expect_err("max_settle < settle must fail");
        assert_eq!(inverted.diagnostic().expect("diag").line, 5);

        // Unknown key reports suggestion.
        let typo = Config::parse_str(
            "owners = [\"acme\"]\n\n[watch]\nsetle = \"45s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("typo must fail");
        let diag = typo.diagnostic().expect("diag");
        assert_eq!(diag.line, 4);
        assert_eq!(diag.suggestion.as_deref(), Some("Did you mean \"settle\"?"));
    }

    #[test]
    fn alerts_in_app_and_agent_message_preferences_validate_cleanly() {
        let default_cfg =
            Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml")).expect("default");
        assert!(default_cfg.alerts.in_app);
        assert_eq!(
            default_cfg.alerts.toast_duration_secs,
            Some(DEFAULT_TOAST_DURATION_SECS)
        );
        assert_eq!(default_cfg.alerts.agent_messages, AgentMessageAlerts::InApp);
        assert_eq!(format_toast_duration(Some(8)), "8s");
        assert_eq!(format_toast_duration(None), "stay");

        let custom = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\nin_app = false\ntoast_duration = \"stay\"\nagent_messages = \"all\"\n",
            Path::new("config.toml"),
        )
        .expect("custom alerts");
        assert!(!custom.alerts.in_app);
        assert_eq!(custom.alerts.toast_duration_secs, None);
        assert_eq!(custom.alerts.agent_messages, AgentMessageAlerts::All);

        let min_max = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\ntoast_duration = \"3s\"\nagent_messages = \"off\"\n",
            Path::new("config.toml"),
        )
        .expect("3s min");
        assert_eq!(min_max.alerts.toast_duration_secs, Some(3));
        assert_eq!(min_max.alerts.agent_messages, AgentMessageAlerts::Off);

        let max_dur = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\ntoast_duration = \"1m\"\n",
            Path::new("config.toml"),
        )
        .expect("60s max");
        assert_eq!(max_dur.alerts.toast_duration_secs, Some(60));

        // Reject out-of-bounds durations, invalid enum, and typos with line numbers.
        let too_short = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\ntoast_duration = \"2s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("2s rejected");
        assert_eq!(too_short.diagnostic().expect("diag").line, 4);

        let too_long = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\ntoast_duration = \"61s\"\n",
            Path::new("config.toml"),
        )
        .expect_err("61s rejected");
        assert_eq!(too_long.diagnostic().expect("diag").line, 4);

        let typo_stay = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\ntoast_duration = \"stya\"\n",
            Path::new("config.toml"),
        )
        .expect_err("typo stay rejected");
        let diag = typo_stay.diagnostic().expect("diag");
        assert_eq!(diag.line, 4);
        assert!(diag.message.contains("3s and 60s"));
        assert_eq!(diag.suggestion.as_deref(), Some("Did you mean \"stay\"?"));

        let bad_mode = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\nagent_messages = \"inapp\"\n",
            Path::new("config.toml"),
        )
        .expect_err("bad mode rejected");
        let diag = bad_mode.diagnostic().expect("diag");
        assert_eq!(diag.line, 4);
        assert_eq!(diag.suggestion.as_deref(), Some("Did you mean \"in_app\"?"));

        let bad_key = Config::parse_str(
            "owners = [\"acme\"]\n\n[alerts]\ninapp = false\n",
            Path::new("config.toml"),
        )
        .expect_err("typo key rejected");
        let diag = bad_key.diagnostic().expect("diag");
        assert_eq!(diag.line, 4);
        assert_eq!(diag.suggestion.as_deref(), Some("Did you mean \"in_app\"?"));
    }

    #[test]
    fn merge_keybinding_defaults_to_uppercase_m_supports_override_and_rejects_enter() {
        let default_cfg =
            Config::parse_str("owners = [\"acme\"]\n", Path::new("config.toml")).expect("valid");
        assert_eq!(
            default_cfg.keys.keys_for(KeyAction::Merge),
            &[KeyCode::Char('M')]
        );
        assert_eq!(
            default_cfg
                .keys
                .action_for(FocusContext::Board, KeyCode::Char('M')),
            Some(KeyAction::Merge)
        );

        let custom_cfg = Config::parse_str(
            "owners = [\"acme\"]\n\n[keys]\nmerge = \"L\"\n",
            Path::new("config.toml"),
        )
        .expect("custom merge key valid");
        assert_eq!(
            custom_cfg.keys.keys_for(KeyAction::Merge),
            &[KeyCode::Char('L')]
        );
        assert_eq!(
            custom_cfg
                .keys
                .action_for(FocusContext::Board, KeyCode::Char('M')),
            None
        );

        let enter_err = Config::parse_str(
            "owners = [\"acme\"]\n\n[keys]\nmerge = \"enter\"\n",
            Path::new("config.toml"),
        )
        .expect_err("merge = enter must be rejected");
        assert!(enter_err.diagnostic().is_some());
    }

    #[test]
    fn repo_maintainer_flag_defaults_false_parses_true_and_validates_type_and_typos() {
        let cfg = Config::parse_str(
            "owners = [\"acme\"]\n\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n\n[[repo]]\nname = \"acme/design-kit\"\nfolder = \"~/code/design-kit\"\nmaintainer = true\n",
            Path::new("config.toml"),
        )
        .expect("valid repo maintainer config");
        assert!(!cfg.repos[0].maintainer);
        assert!(cfg.repos[1].maintainer);
        assert_eq!(cfg.maintainer_repos(), vec!["acme/design-kit".to_owned()]);

        let bad_type = Config::parse_str(
            "owners = [\"acme\"]\n\n[[repo]]\nname = \"acme/design-kit\"\nfolder = \"~/code/design-kit\"\nmaintainer = \"yes\"\n",
            Path::new("config.toml"),
        )
        .expect_err("non-boolean maintainer must fail");
        let diag = bad_type.diagnostic().expect("diag");
        assert_eq!(diag.line, 6);
        assert!(diag.message.contains("boolean"));

        let typo = Config::parse_str(
            "owners = [\"acme\"]\n\n[[repo]]\nname = \"acme/design-kit\"\nfolder = \"~/code/design-kit\"\nmaintaner = true\n",
            Path::new("config.toml"),
        )
        .expect_err("typo must suggest maintainer");
        let diag = typo.diagnostic().expect("diag");
        assert_eq!(diag.line, 6);
        assert_eq!(
            diag.suggestion.as_deref(),
            Some("Did you mean \"maintainer\"?")
        );
    }
}
