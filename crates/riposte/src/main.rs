//! Binary entrypoint wiring CLI commands and the terminal dashboard.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use jiff::tz::TimeZone;
use riposte_app::agent::{
    AgentEnvProbe, AgentError, AttachOutcome, StartSessionOutcome, StartSessionRequest,
    SystemAgentEnvProbe, active_session_target_for_pr, find_active_session_for_pr,
    focus_pr_session, format_sessions_list, list_session_views, start_workflow_session,
    stop_session_by_id,
};
use riposte_app::backend::{
    BackfillState, DashboardSnapshot, LiveBackend, LiveBackendOptions, ReportSnapshot,
    ReportStatus, UiBackend, UserAction, WeekSnapshot, restore_viewer_from_metadata,
};
use riposte_app::config::{
    AlertsConfig, CONFIG_DOCS, Config, ConfigEnvProbe, ConfigReloader, SystemConfigEnvProbe,
    check_config_environment, resolve_config_path_with_env,
};
use riposte_app::demo::{
    DEMO_FROZEN_EPOCH_SECS, DEMO_ISO_WEEK, DemoBackend, build_demo_weekly_report_facts,
};
use riposte_app::flows::{
    AskRequest, AskSettledRequest, BudgetedPrDetail, BudgetedViewerResolve, DoneRequest, FlowError,
    HistoryRequest, HoldRequest, SessionContext, SetupDiscoveryRequest, StateRequest, WatchRequest,
    WatchTimings, apply_setup_plan, build_setup_plan, discover_setup_with_progress,
    fetch_pr_detail_for_workflow, format_doctor_report, format_done_report, format_history_report,
    format_hold_outcome, format_setup_preview, format_state_report, format_watch_outcome,
    parse_hold_plan_file, parse_pr_arg, parse_question_file, resolve_viewer_budgeted, run_ask,
    run_ask_settled, run_doctor, run_done, run_history, run_hold, run_state, run_watch,
};
use riposte_app::github::{
    BackfillOutcome, GhCliReader, GitHubError, GitHubReader, run_historical_backfill,
};
use riposte_app::host::{NoopHost, SystemTerminalHost, TerminalHost, TerminalProbe, TtyProbe};
use riposte_app::program::{Clock, FakeClock, ProgramRunner, SystemClock, SystemProgramRunner};
use riposte_app::report::{
    build_weekly_report_facts, compute_weekly_metrics_from_store, generate_weekly_report,
    render_facts_only_markdown, resolve_reports_dir_with_env, save_weekly_report_local,
    verify_report_draft,
};
use riposte_app::skills::{
    SkillAsset, SkillEnv, SkillInstallState, format_skills_install_report, format_skills_status,
    inspect_skills, install_skills, load_embedded_skills, load_skills_from_dir,
    skill_version_mismatch_hint,
};
use riposte_app::store::{SqliteStore, StoreHandle};
use riposte_core::agent::{AgentProvider, FinishMode, HoldActionKind, Role, WorkflowKind};
use riposte_core::alert::{AlertEvent, PersonNeededKind, coalesce_alerts};
use riposte_core::board::{
    AttentionGroup, BoardContext, BoardItem, ClassifiedBoard, DEFAULT_RESPOND_WITHIN_SECS,
    assign_team, classify_board, format_age_label,
};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::{PrKey, Viewer};
use riposte_core::week::{
    IsoWeek, WorkingCalendar, WorkingSchedule, format_compact_age, render_sparkline,
};
use riposte_tui::run_tui_with_reply_guard;
use serde_json::json;
use tokio_util::sync::CancellationToken;

/// Deterministic CLI exit codes documented in `docs/architecture.md#cli-command-surface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum CliExit {
    Ok = 0,
    Error = 1,
    Usage = 2,
    AuthRequired = 3,
    Interrupted = 130,
}

impl From<CliExit> for ExitCode {
    fn from(code: CliExit) -> Self {
        Self::from(code as u8)
    }
}

impl CliExit {
    const fn from_flow_error(err: &FlowError) -> Self {
        match err.exit_code() {
            2 => Self::Usage,
            3 => Self::AuthRequired,
            130 => Self::Interrupted,
            _ => Self::Error,
        }
    }

    const fn from_exit_u8(code: u8) -> Self {
        match code {
            0 => Self::Ok,
            2 => Self::Usage,
            3 => Self::AuthRequired,
            130 => Self::Interrupted,
            _ => Self::Error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RoleArg {
    Author,
    Reviewer,
    Lander,
}

impl From<RoleArg> for Role {
    fn from(arg: RoleArg) -> Self {
        match arg {
            RoleArg::Author => Self::Author,
            RoleArg::Reviewer => Self::Reviewer,
            RoleArg::Lander => Self::Lander,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum AgentArg {
    Claude,
    Antigravity,
    Codex,
    Grok,
}

impl From<AgentArg> for AgentProvider {
    fn from(arg: AgentArg) -> Self {
        match arg {
            AgentArg::Claude => Self::Claude,
            AgentArg::Antigravity => Self::Antigravity,
            AgentArg::Codex => Self::Codex,
            AgentArg::Grok => Self::Grok,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum WorkflowArg {
    Attack,
    Defend,
    Fleche,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum AlertKindArg {
    #[default]
    Needed,
    New,
    Merged,
}

impl From<WorkflowArg> for WorkflowKind {
    fn from(arg: WorkflowArg) -> Self {
        match arg {
            WorkflowArg::Attack => Self::Attack,
            WorkflowArg::Defend => Self::Defend,
            WorkflowArg::Fleche => Self::Fleche,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "riposte",
    version,
    about = "Know which pull requests need you. Let your coding agents do the rounds."
)]
struct Cli {
    /// Override configuration file path instead of XDG default resolution.
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Launch the interactive terminal dashboard with offline deterministic demo data.
    #[arg(long)]
    demo: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print pull requests in dashboard board order as plain sentences or JSON.
    List {
        /// Output structured sanitized JSON instead of plain text.
        #[arg(long)]
        json: bool,
        /// Filter pull requests to one configured team key (case-insensitive).
        #[arg(long, value_name = "KEY")]
        team: Option<String>,
        /// Read only cached local snapshots with zero GitHub requests.
        #[arg(long)]
        known: bool,
        /// Use deterministic offline demo data with zero network or disk access.
        #[arg(long)]
        demo: bool,
    },
    /// Print weekly flow metrics or draft a local fact-checked weekly report.
    Week {
        /// Optional ISO 8601 week (`YYYY-WNN`, for example `2026-W51`); defaults to current week.
        #[arg(value_name = "YYYY-WNN")]
        iso_week: Option<String>,
        /// Draft and save a local fact-checked weekly Markdown report (`0600`).
        #[arg(long)]
        report: bool,
        /// Output structured sanitized JSON instead of plain text.
        #[arg(long)]
        json: bool,
        /// Use deterministic offline demo data with zero network or disk writes.
        #[arg(long)]
        demo: bool,
    },
    /// Dispatch a single-channel preview alert respecting [alerts] settings.
    Alert {
        /// Interrupt reason to preview (`needed`, `new`, or `merged`; defaults to `needed`).
        #[arg(value_enum)]
        kind: Option<AlertKindArg>,
    },
    /// Rex command palette integration (`list` active PRs or `choose` a PR).
    Palette {
        #[command(subcommand)]
        action: PaletteAction,
    },
    /// Inspect and validate Riposte's TOML configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Launch a coding agent workflow session on a pull request.
    Start {
        /// Workflow skill to run (`attack`, `defend`, or `fleche`).
        #[arg(value_enum)]
        workflow: WorkflowArg,
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Approve or merge automatically once checks and rules pass (overrides hold default).
        #[arg(long)]
        auto: bool,
        /// Explicit coding agent provider override (`claude`, `antigravity`, `codex`, `grok`).
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
    },
    /// List active coding agent sessions linked to pull requests.
    Sessions,
    /// Focus or attach to the active coding agent session for a pull request.
    Go {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
    },
    /// Stop the active coding agent session linked to a pull request.
    Stop {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Confirm stopping without prompting interactively.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Inspect or install Riposte's embedded multi-agent workflow skills.
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Discover recent PRs, local clones, agents, and Rex sessions to create or update config.toml.
    Setup {
        /// Save proposed configuration (and install skills) without interactive prompts.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Additional local directories to scan for Git clones.
        #[arg(long = "scan-dir", value_name = "DIR")]
        scan_dirs: Vec<PathBuf>,
        /// Skip offering to install embedded workflow skills after setup.
        #[arg(long)]
        skip_skills: bool,
    },
    /// Verify GitHub sign-in, Git, Rex, agent CLIs, configuration, local folders, and skills.
    Doctor,
    /// Print outstanding PR items and mark them seen for a workflow role.
    State {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Workflow role (`author`, `reviewer`, or `lander`).
        #[arg(long, value_enum)]
        role: RoleArg,
        /// Show full PR state rather than only incremental news since last seen.
        #[arg(long)]
        all: bool,
        /// Coding agent provider override for session linking.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Explicit local session identifier override.
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,
    },
    /// Wait until settled GitHub news or a user reply arrives, then print it.
    Watch {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Workflow role (`author`, `reviewer`, or `lander`).
        #[arg(long, value_enum)]
        role: RoleArg,
        /// Wake immediately once required checks finish passing or failing.
        #[arg(long)]
        checks: bool,
        /// Maximum watch duration in whole hours (`>= 1`).
        #[arg(long, value_name = "N")]
        max_hours: Option<u64>,
        /// Coding agent provider override for session linking.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Explicit local session identifier override.
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,
    },
    /// Print condensed local-time PR timeline and observed counts for completion reports.
    History {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Optional workflow role hint for session linking.
        #[arg(long, value_enum)]
        role: Option<RoleArg>,
        /// Coding agent provider override for session linking.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Explicit local session identifier override.
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,
    },
    /// Register a commit-pinned hold and wait for GO, NOT YET, STALE, or GONE.
    Hold {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Workflow role (`author`, `reviewer`, or `lander`).
        #[arg(long, value_enum)]
        role: RoleArg,
        /// Full 40-character lowercase hexadecimal head commit SHA.
        #[arg(long, value_name = "SHA")]
        head: String,
        /// UTF-8 file describing the planned review text, merge plan, and impact.
        #[arg(long, value_name = "PATH")]
        text_file: PathBuf,
        /// Coding agent provider override for session linking.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Explicit local session identifier override.
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,
    },
    /// Record a non-blocking agent question (2-4 options) or settle an existing question.
    Ask {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Workflow role (`author`, `reviewer`, or `lander`), required with `--text-file`.
        #[arg(long, value_enum)]
        role: Option<RoleArg>,
        /// UTF-8 file containing the structured question prompt and 2-4 options.
        #[arg(long, value_name = "PATH")]
        text_file: Option<PathBuf>,
        /// Mark the identified open or answered question settled and exit.
        #[arg(long, value_name = "ID")]
        settled: Option<String>,
        /// Coding agent provider override for session linking.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Explicit local session identifier override.
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,
    },
    /// Mark a workflow complete and clear seen markers, holds, questions, and watching state.
    Done {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Optional workflow role hint for session resolution.
        #[arg(long, value_enum)]
        role: Option<RoleArg>,
        /// Coding agent provider override for session resolution.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Explicit local session identifier override.
        #[arg(long, value_name = "ID")]
        session_id: Option<String>,
    },
}

#[derive(Debug, Clone, Subcommand)]
enum PaletteAction {
    /// List active pull requests in board order for Rex `rex.ui.pick`.
    List {
        /// Output structured sanitized JSON instead of tab-delimited lines.
        #[arg(long)]
        json: bool,
        /// Use deterministic offline demo data.
        #[arg(long)]
        demo: bool,
    },
    /// Focus an active linked agent session for `<pr>`, or open its canonical GitHub URL.
    Choose {
        /// Pull request slug (`owner/repo#number`) or canonical GitHub PR URL.
        pr: String,
        /// Use deterministic offline demo data.
        #[arg(long)]
        demo: bool,
    },
}

#[derive(Debug, Clone, Copy, Subcommand)]
enum ConfigAction {
    /// Print embedded configuration documentation for this Riposte version.
    Docs,
    /// Print the resolved configuration file path.
    Path,
    /// Validate syntax, unknown keys, keybindings, local folders, and agent binaries.
    Check,
}

#[derive(Debug, Clone, Subcommand)]
enum SkillsAction {
    /// Show installation and version alignment status across coding agent skill directories.
    Status {
        /// Restrict check to one coding agent provider.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Load skills from a local directory instead of the embedded binary bundle.
        #[arg(long, value_name = "DIR")]
        from: Option<PathBuf>,
    },
    /// Install or upgrade embedded workflow skills with diff review and hand-edit backups.
    Install {
        /// Restrict installation to one coding agent provider.
        #[arg(long, value_enum)]
        agent: Option<AgentArg>,
        /// Load skills from a local directory instead of the embedded binary bundle.
        #[arg(long, value_name = "DIR")]
        from: Option<PathBuf>,
        /// Confirm replacing hand-edited files (still saving timestamped .bak backups).
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Debug, Default, Clone)]
struct CliEnv {
    xdg_config_home: Option<OsString>,
    xdg_data_home: Option<OsString>,
    home: Option<OsString>,
    codex_home: Option<OsString>,
    vars: BTreeMap<String, String>,
}

impl CliEnv {
    fn from_process() -> Self {
        let tracked = [
            "RIPOSTE_AGENT",
            "RIPOSTE_SESSION_ID",
            "RIPOSTE_VIEWER",
            "RIPOSTE_VIEWER_TEAMS",
            "CLAUDE_SESSION_ID",
            "AGY_CONVERSATION_ID",
            "CODEX_THREAD_ID",
            "GROK_SESSION_ID",
            "REX_BLOCK",
            "REX_CLIENT",
        ];
        let mut vars = BTreeMap::new();
        for key in tracked {
            if let Ok(val) = std::env::var(key) {
                vars.insert(key.to_owned(), val);
            }
        }
        Self {
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME"),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::home_dir().map(PathBuf::into_os_string)),
            codex_home: std::env::var_os("CODEX_HOME"),
            vars,
        }
    }

    fn get_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }

    fn skill_env(&self) -> SkillEnv {
        SkillEnv::new(
            self.home
                .as_ref()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            self.codex_home
                .as_ref()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            self.xdg_data_home
                .as_ref()
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        )
    }
}

struct SkillRuntimeDeps {
    store: StoreHandle,
    reader: Arc<dyn GitHubReader>,
    runner: Arc<dyn ProgramRunner>,
    agent_env: Arc<dyn AgentEnvProbe>,
    host: Arc<dyn TerminalHost>,
    clock: Arc<dyn Clock>,
    cancel: CancellationToken,
    calendar: WorkingCalendar,
    viewer: Viewer,
    config_override: Option<PathBuf>,
    default_provider: Option<AgentProvider>,
    default_finish: Option<FinishMode>,
}

fn load_optional_config(config_override: Option<&Path>, env: &CliEnv) -> Option<Config> {
    let path = resolve_config_path_with_env(
        config_override,
        env.xdg_config_home.as_deref(),
        env.home.as_deref(),
    )
    .ok()?;
    Config::load_from_path(&path).ok()
}

fn build_initial_viewer(env: &CliEnv) -> Viewer {
    let login = env
        .get_var("RIPOSTE_VIEWER")
        .map(|raw| clean_single_line(&raw))
        .filter(|s| !s.is_empty())
        .unwrap_or_default();

    let mut teams: Vec<String> = Vec::new();
    if let Some(raw_teams) = env.get_var("RIPOSTE_VIEWER_TEAMS") {
        for part in raw_teams.split(',') {
            let cleaned = clean_single_line(part);
            if !cleaned.is_empty() && !teams.iter().any(|t| t.eq_ignore_ascii_case(&cleaned)) {
                teams.push(cleaned);
            }
        }
    }

    Viewer::with_teams(login, teams)
}

fn build_session_ctx(
    agent: Option<AgentArg>,
    session_id: Option<&str>,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
) -> Result<SessionContext, FlowError> {
    SessionContext::from_flags_and_env(
        agent.map(AgentProvider::from),
        session_id,
        deps.default_provider,
        deps.default_finish,
        |key| env.get_var(key),
    )
}

fn prompt_yes_no(
    prompt: &str,
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
) -> io::Result<bool> {
    write!(stdout, "{prompt}")?;
    stdout.flush()?;
    let mut line = String::new();
    let bytes = stdin.read_line(&mut line)?;
    if bytes == 0 {
        return Ok(false);
    }
    let answer = line.trim().to_ascii_lowercase();
    Ok(matches!(answer.as_str(), "y" | "yes"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandOutput {
    exit: CliExit,
    stdout: String,
    stderr: String,
}

impl CommandOutput {
    const fn ok(stdout: String) -> Self {
        Self {
            exit: CliExit::Ok,
            stdout,
            stderr: String::new(),
        }
    }

    fn err(msg: impl Into<String>) -> Self {
        Self {
            exit: CliExit::Error,
            stdout: String::new(),
            stderr: format!("{}\n", clean_multiline(&msg.into())),
        }
    }

    fn usage(msg: impl Into<String>) -> Self {
        Self {
            exit: CliExit::Usage,
            stdout: String::new(),
            stderr: format!("{}\n", clean_single_line(&msg.into())),
        }
    }

    fn from_flow_error(err: &FlowError) -> Self {
        let exit = CliExit::from_flow_error(err);
        let stderr = if matches!(err, FlowError::Interrupted) {
            String::new()
        } else {
            format!("{}\n", clean_multiline(&err.to_string()))
        };
        Self {
            exit,
            stdout: String::new(),
            stderr,
        }
    }

    fn from_agent_error(err: &AgentError) -> Self {
        Self::err(err.to_string())
    }

    fn with_skill_mismatch_hint(mut self, env: &CliEnv, provider: AgentProvider) -> Self {
        if self.exit == CliExit::Ok
            && let Some(hint) = skill_version_mismatch_hint(&env.skill_env(), provider)
        {
            self.stderr.push_str(&hint);
            self.stderr.push('\n');
        }
        self
    }

    fn write_to(&self, stdout: &mut dyn Write, stderr: &mut dyn Write) -> CliExit {
        if !self.stdout.is_empty() {
            let _ = write!(stdout, "{}", self.stdout);
        }
        if !self.stderr.is_empty() {
            let _ = write!(stderr, "{}", self.stderr);
        }
        self.exit
    }
}

fn active_provider_for_hint(ctx: &SessionContext, deps: &SkillRuntimeDeps) -> AgentProvider {
    ctx.provider
        .or(deps.default_provider)
        .unwrap_or(AgentProvider::Claude)
}

#[allow(clippy::too_many_lines)]
async fn execute_skill_command(
    command: Command,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdin: &mut (dyn BufRead + Send),
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    match command {
        Command::Config { .. }
        | Command::Skills { .. }
        | Command::Setup { .. }
        | Command::Doctor => CliExit::Error,
        Command::List {
            json,
            team,
            known,
            demo,
        } => {
            run_list_command(
                json,
                team.as_deref(),
                known,
                demo,
                deps,
                env,
                stdout,
                stderr,
            )
            .await
        }
        Command::Week {
            iso_week,
            report,
            json,
            demo,
        } => {
            run_week_command(
                iso_week.as_deref(),
                report,
                json,
                demo,
                deps,
                env,
                stdout,
                stderr,
            )
            .await
        }
        Command::Alert { kind } => {
            run_alert_command(kind.unwrap_or_default(), deps, env, stdout, stderr).await
        }
        Command::Palette { action } => run_palette_command(action, deps, env, stdout, stderr).await,
        Command::Start {
            workflow,
            pr,
            auto,
            agent,
        } => run_start_command(workflow, &pr, auto, agent, deps, env, stdout, stderr).await,
        Command::Sessions => {
            let cfg = load_optional_config(deps.config_override.as_deref(), env);
            let out = match list_session_views(
                &deps.store,
                cfg.as_ref(),
                deps.agent_env.as_ref(),
                deps.clock.as_ref(),
            )
            .await
            {
                Ok(views) => CommandOutput::ok(format_sessions_list(&views)),
                Err(err) => CommandOutput::from_agent_error(&err),
            };
            out.write_to(stdout, stderr)
        }
        Command::Go { pr } => run_go_command(&pr, deps, env, stdout, stderr).await,
        Command::Stop { pr, yes } => run_stop_command(&pr, yes, deps, stdin, stdout, stderr).await,
        Command::State {
            pr,
            role,
            all,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let hint_provider = active_provider_for_hint(&session_ctx, deps);
            let maintainer_repos = load_optional_config(deps.config_override.as_deref(), env)
                .map_or_else(Vec::new, |cfg| cfg.maintainer_repos());
            let req = StateRequest {
                pr_key,
                role: role.into(),
                all,
                viewer: deps.viewer.clone(),
                maintainer_repos,
                session_ctx,
            };
            let out = match run_state(deps.reader.as_ref(), &deps.store, deps.clock.as_ref(), req)
                .await
            {
                Ok(report) => {
                    let provider = report.session.provider;
                    CommandOutput::ok(format_state_report(&report))
                        .with_skill_mismatch_hint(env, provider)
                }
                Err(err) => CommandOutput::from_flow_error(&err)
                    .with_skill_mismatch_hint(env, hint_provider),
            };
            out.write_to(stdout, stderr)
        }
        Command::Watch {
            pr,
            role,
            checks,
            max_hours,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let hint_provider = active_provider_for_hint(&session_ctx, deps);
            let timings = load_optional_config(deps.config_override.as_deref(), env)
                .map_or_else(WatchTimings::default, |cfg| {
                    WatchTimings::from_config(cfg.watch)
                });
            let req = WatchRequest {
                pr_key,
                role: role.into(),
                watch_checks: checks,
                max_hours,
                viewer: deps.viewer.clone(),
                session_ctx,
                timings,
            };
            let out = match run_watch(
                deps.reader.as_ref(),
                &deps.store,
                deps.clock.as_ref(),
                &deps.cancel,
                req,
            )
            .await
            {
                Ok(outcome) => CommandOutput::ok(format_watch_outcome(&outcome))
                    .with_skill_mismatch_hint(env, hint_provider),
                Err(err) => CommandOutput::from_flow_error(&err),
            };
            out.write_to(stdout, stderr)
        }
        Command::History {
            pr,
            role,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let hint_provider = active_provider_for_hint(&session_ctx, deps);
            let req = HistoryRequest {
                pr_key,
                role: role.map(Role::from),
                calendar: deps.calendar.clone(),
                session_ctx,
            };
            let out = match run_history(deps.reader.as_ref(), &deps.store, deps.clock.as_ref(), req)
                .await
            {
                Ok(report) => CommandOutput::ok(format_history_report(&report))
                    .with_skill_mismatch_hint(env, hint_provider),
                Err(err) => CommandOutput::from_flow_error(&err),
            };
            out.write_to(stdout, stderr)
        }
        Command::Hold {
            pr,
            role,
            head,
            text_file,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let role_val: Role = role.into();
            let plan = match parse_hold_plan_file(&text_file, role_val) {
                Ok(parsed) => parsed,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let hint_provider = active_provider_for_hint(&session_ctx, deps);
            let maintainer_repos = load_optional_config(deps.config_override.as_deref(), env)
                .map_or_else(Vec::new, |cfg| cfg.maintainer_repos());
            let req = HoldRequest {
                pr_key,
                role: role_val,
                head_sha: head,
                plan,
                maintainer_repos,
                session_ctx,
            };
            let out = match run_hold(
                deps.reader.as_ref(),
                &deps.store,
                deps.clock.as_ref(),
                &deps.cancel,
                req,
            )
            .await
            {
                Ok(outcome) => CommandOutput::ok(format_hold_outcome(&outcome))
                    .with_skill_mismatch_hint(env, hint_provider),
                Err(err) => CommandOutput::from_flow_error(&err),
            };
            out.write_to(stdout, stderr)
        }
        Command::Ask {
            pr,
            role,
            text_file,
            settled,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let hint_provider = active_provider_for_hint(&session_ctx, deps);
            let out = match (text_file, settled) {
                (Some(_), Some(_)) => {
                    CommandOutput::usage("specify either --text-file or --settled, not both")
                }
                (None, None) => CommandOutput::usage(
                    "riposte ask requires either --text-file <path> or --settled <id>",
                ),
                (Some(path), None) => {
                    let Some(role_arg) = role else {
                        return CommandOutput::usage(
                            "riposte ask --text-file requires --role <author|reviewer|lander>",
                        )
                        .write_to(stdout, stderr);
                    };
                    let input = match parse_question_file(&path) {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            return CommandOutput::from_flow_error(&err).write_to(stdout, stderr);
                        }
                    };
                    let req = AskRequest {
                        pr_key,
                        role: role_arg.into(),
                        input,
                        session_ctx,
                    };
                    match run_ask(&deps.store, deps.clock.as_ref(), req).await {
                        Ok(record) => {
                            CommandOutput::ok(format!("{}\n", clean_single_line(&record.id)))
                                .with_skill_mismatch_hint(env, hint_provider)
                        }
                        Err(err) => CommandOutput::from_flow_error(&err),
                    }
                }
                (None, Some(question_id)) => {
                    let req = AskSettledRequest {
                        pr_key,
                        question_id,
                        role: role.map(Role::from),
                        session_ctx,
                    };
                    match run_ask_settled(&deps.store, deps.clock.as_ref(), req).await {
                        Ok(record) => CommandOutput::ok(format!(
                            "Settled {}\n",
                            clean_single_line(&record.id)
                        ))
                        .with_skill_mismatch_hint(env, hint_provider),
                        Err(err) => CommandOutput::from_flow_error(&err),
                    }
                }
            };
            out.write_to(stdout, stderr)
        }
        Command::Done {
            pr,
            role,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };
            let hint_provider = active_provider_for_hint(&session_ctx, deps);
            let req = DoneRequest {
                pr_key,
                role: role.map(Role::from),
                session_ctx,
            };
            let out = match run_done(&deps.store, deps.clock.as_ref(), req).await {
                Ok(report) => CommandOutput::ok(format_done_report(&report))
                    .with_skill_mismatch_hint(env, hint_provider),
                Err(err) => CommandOutput::from_flow_error(&err),
            };
            out.write_to(stdout, stderr)
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_list_command(
    as_json: bool,
    team_filter: Option<&str>,
    known_only: bool,
    demo: bool,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    if demo {
        let backend = DemoBackend::new();
        let snap = backend.current_snapshot();
        return render_list_snapshot(&snap, as_json, team_filter, stdout, stderr);
    }

    if known_only {
        let cfg = load_optional_config(deps.config_override.as_deref(), env);
        let board_data = match load_cached_board_for_cli(&deps.store, cfg.as_ref(), deps).await {
            Ok(data) => data,
            Err(err) => return CommandOutput::err(err).write_to(stdout, stderr),
        };
        return render_list_parts(
            &board_data.board,
            &board_data.team_keys,
            board_data.refreshed_at,
            board_data.offline_since.is_some(),
            false,
            as_json,
            team_filter,
            stdout,
            stderr,
        );
    }

    let config_path = match resolve_config_path_with_env(
        deps.config_override.as_deref(),
        env.xdg_config_home.as_deref(),
        env.home.as_deref(),
    ) {
        Ok(path) => path,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };
    let reloader = match ConfigReloader::load(&config_path) {
        Ok(r) => r,
        Err(err) => {
            let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
            let _ = writeln!(stderr, "Run `riposte setup` to create or fix config.toml.");
            return CliExit::Error;
        }
    };

    // Validate --team early before spending GitHub GraphQL points.
    if let Some(team_arg) = team_filter {
        let configured_keys = reloader.active_config().team_keys();
        if !configured_keys
            .iter()
            .any(|k| k.eq_ignore_ascii_case(team_arg))
        {
            return unknown_team_usage(team_arg, &configured_keys, stderr);
        }
    }

    // One-shot CLI board reads MUST never emit OSC 0 / OSC 7577 escapes to stdout and MUST never
    // claim, prune, or dispatch dashboard alerts.
    let mut cfg = LiveBackendOptions::new(
        deps.store.clone(),
        reloader,
        deps.reader.clone(),
        deps.runner.clone(),
        deps.agent_env.clone(),
        Arc::new(NoopHost::default()),
        deps.clock.clone(),
        deps.calendar.time_zone().clone(),
    );
    cfg.initial_viewer = deps.viewer.clone();
    cfg.initial_focused = true;
    cfg.auto_start_network_refresh = false;
    cfg.liveness_polling_enabled = false;
    cfg.alerts_enabled = false;
    cfg.emit_terminal_escapes = false;

    let backend = match LiveBackend::start(cfg).await {
        Ok(b) => b,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };
    let rx = backend.subscribe();
    let refresh_res = backend
        .dispatch(UserAction::Refresh { force_pr: None })
        .await;
    let snap = rx.borrow().clone();
    backend.shutdown().await;

    if snap.refresh.signed_out {
        let _ = writeln!(stderr, "Signed out. Run `gh auth login`, then refresh.");
        return CliExit::AuthRequired;
    }
    if let Err(err) = refresh_res {
        return CommandOutput::err(err.to_string()).write_to(stdout, stderr);
    }

    render_list_snapshot(&snap, as_json, team_filter, stdout, stderr)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_week_command(
    raw_iso_week: Option<&str>,
    write_report: bool,
    as_json: bool,
    demo: bool,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    if demo {
        return run_week_demo_command(raw_iso_week, write_report, as_json, env, stdout, stderr)
            .await;
    }

    let now = deps.clock.now();
    let tz = deps.calendar.time_zone();
    let current_week = IsoWeek::from_timestamp_in_tz(now, tz);
    let selected_week = match validate_cli_iso_week(raw_iso_week, current_week) {
        Ok(week) => week,
        Err(msg) => return CommandOutput::usage(msg).write_to(stdout, stderr),
    };

    let config_path = match resolve_config_path_with_env(
        deps.config_override.as_deref(),
        env.xdg_config_home.as_deref(),
        env.home.as_deref(),
    ) {
        Ok(path) => path,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };
    let config = match Config::load_from_path(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
            let _ = writeln!(stderr, "Run `riposte setup` to create or fix config.toml.");
            return CliExit::Error;
        }
    };

    let refresh_meta = deps.store.load_refresh_metadata().await.unwrap_or_default();
    let mut viewer = restore_viewer_from_metadata(&deps.viewer, &refresh_meta);
    let mut offline = false;

    if clean_single_line(&viewer.login).is_empty() {
        match resolve_viewer_budgeted(
            deps.reader.as_ref(),
            &deps.store,
            deps.clock.as_ref(),
            &viewer,
        )
        .await
        {
            Ok(BudgetedViewerResolve::Resolved(resolved)) => viewer = resolved,
            Err(FlowError::AuthRequired(msg)) => {
                let _ = writeln!(
                    stderr,
                    "Signed out. Run `gh auth login`. ({})",
                    clean_single_line(&msg)
                );
                return CliExit::AuthRequired;
            }
            Err(FlowError::GitHub(GitHubError::Offline(_))) => {
                offline = true;
            }
            Ok(BudgetedViewerResolve::BudgetDeferred) | Err(_) => {}
        }
    }

    // Attempt budgeted read-only historical backfill when online; cleanly degrade to cached data
    // if offline or quota-constrained.
    let window_start = selected_week.rolling_eight_weeks()[0].start_timestamp(tz);
    let backfill_state = match run_historical_backfill(
        deps.reader.as_ref(),
        &deps.store,
        deps.clock.as_ref(),
        &config.owners,
        window_start,
        tz,
    )
    .await
    {
        Ok(BackfillOutcome::Completed { .. } | BackfillOutcome::AlreadyCurrent) => {
            BackfillState::Complete
        }
        Ok(BackfillOutcome::DeferredLowQuota { .. }) => BackfillState::DeferredLowQuota,
        Err(GitHubError::AuthRequired(msg)) => {
            let has_cached = !deps
                .store
                .load_past_prs()
                .await
                .unwrap_or_default()
                .is_empty()
                || !deps
                    .store
                    .load_snapshots()
                    .await
                    .unwrap_or_default()
                    .is_empty();
            if !has_cached {
                let _ = writeln!(
                    stderr,
                    "Signed out. Run `gh auth login`. ({})",
                    clean_single_line(&msg)
                );
                return CliExit::AuthRequired;
            }
            BackfillState::Idle
        }
        Err(GitHubError::Offline(_)) => {
            offline = true;
            BackfillState::Idle
        }
        Ok(BackfillOutcome::DeferredByBudget { .. }) | Err(_) => BackfillState::Idle,
    };

    let loaded = match compute_weekly_metrics_from_store(
        &deps.store,
        &config,
        &viewer,
        selected_week,
        current_week,
        now,
        tz,
    )
    .await
    {
        Ok(data) => data,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };

    let week_snap = WeekSnapshot::from_metrics(&loaded.metrics, backfill_state);

    if write_report {
        let facts =
            build_weekly_report_facts(loaded.metrics, &loaded.prs, &viewer.login, &config, tz);
        let generated = generate_weekly_report(
            &facts,
            config.agent.report,
            deps.runner.as_ref(),
            deps.agent_env.as_ref(),
            &deps.cancel,
        )
        .await;
        if deps.cancel.is_cancelled() {
            return CliExit::Interrupted;
        }
        let reports_dir = match resolve_reports_dir_with_env(
            None,
            env.xdg_data_home.as_deref(),
            env.home.as_deref(),
        ) {
            Ok(dir) => dir,
            Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        };
        let saved = match save_weekly_report_local(
            &reports_dir,
            selected_week,
            &generated.markdown,
            generated.status,
            &deps.store,
            deps.clock.as_ref(),
        )
        .await
        {
            Ok(s) => s,
            Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        };
        let report_snap = ReportSnapshot {
            iso_week: selected_week.to_string(),
            reminder_due: false,
            provider: config.agent.report,
            status: saved.status.clone(),
            local_path: Some(saved.path.clone()),
            can_open: true,
        };
        return render_week_cli_output(
            &week_snap,
            &report_snap,
            Some(&saved),
            generated.issues.len(),
            generated.omitted_appended.len(),
            offline,
            false,
            as_json,
            stdout,
            stderr,
        );
    }

    let stored_report = deps
        .store
        .load_report(selected_week.to_string())
        .await
        .unwrap_or(None);
    let report_snap = match stored_report {
        Some(rec) => {
            let status = match rec.state.as_str() {
                "writing" => ReportStatus::Writing,
                "draft" => ReportStatus::Draft,
                "needs_review" => ReportStatus::NeedsReview,
                "facts_only" => ReportStatus::FactsOnly,
                other => ReportStatus::Failed {
                    reason: clean_single_line(other),
                },
            };
            let can_open = !matches!(status, ReportStatus::Absent | ReportStatus::Failed { .. });
            ReportSnapshot {
                iso_week: rec.iso_week,
                reminder_due: false,
                provider: config.agent.report,
                status,
                local_path: Some(PathBuf::from(rec.local_path)),
                can_open,
            }
        }
        None => ReportSnapshot {
            iso_week: selected_week.to_string(),
            reminder_due: false,
            provider: config.agent.report,
            status: ReportStatus::Absent,
            local_path: None,
            can_open: false,
        },
    };

    render_week_cli_output(
        &week_snap,
        &report_snap,
        None,
        0,
        0,
        offline,
        false,
        as_json,
        stdout,
        stderr,
    )
}

#[allow(clippy::too_many_lines)]
async fn run_week_demo_command(
    raw_iso_week: Option<&str>,
    write_report: bool,
    as_json: bool,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let current_demo = IsoWeek::parse(DEMO_ISO_WEEK).unwrap_or_else(|_| {
        IsoWeek::new(2026, 51).unwrap_or_else(|_| {
            // 2026-W51 is statically valid.
            IsoWeek::from_timestamp_in_tz(jiff::Timestamp::UNIX_EPOCH, &TimeZone::UTC)
        })
    });
    let selected_week = match validate_cli_iso_week(raw_iso_week, current_demo) {
        Ok(week) => week,
        Err(msg) => return CommandOutput::usage(msg).write_to(stdout, stderr),
    };

    let backend = DemoBackend::new();
    let _ = backend
        .dispatch(UserAction::LoadWeek {
            iso_week: Some(selected_week.to_string()),
        })
        .await;
    let snap = backend.current_snapshot();

    if write_report {
        // Run the REAL deterministic report pipeline (build_weekly_report_facts ->
        // render_facts_only_markdown -> verify_report_draft -> save_weekly_report_local with 0600
        // persistence and SHA-256 hand-edit protection) using an isolated demo SQLite store with
        // zero network calls.
        let reports_dir = match resolve_reports_dir_with_env(
            None,
            env.xdg_data_home.as_deref(),
            env.home.as_deref(),
        ) {
            Ok(dir) => dir,
            Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        };
        let demo_db_path = reports_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&reports_dir)
            .join("demo-reports.db");
        let demo_store = match SqliteStore::open(&demo_db_path).await {
            Ok(store) => store,
            Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        };
        let facts = build_demo_weekly_report_facts(selected_week);
        let raw_md = render_facts_only_markdown(&facts);
        let verified = verify_report_draft(&raw_md, &facts);
        let status = if verified.needs_review {
            ReportStatus::NeedsReview
        } else {
            ReportStatus::FactsOnly
        };
        let demo_clock = FakeClock::new(
            jiff::Timestamp::from_second(DEMO_FROZEN_EPOCH_SECS)
                .unwrap_or(jiff::Timestamp::UNIX_EPOCH),
        );
        let saved = match save_weekly_report_local(
            &reports_dir,
            selected_week,
            &verified.markdown,
            status,
            &demo_store,
            &demo_clock,
        )
        .await
        {
            Ok(s) => s,
            Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        };
        let report_snap = ReportSnapshot {
            iso_week: selected_week.to_string(),
            reminder_due: false,
            provider: snap.report.provider,
            status: saved.status.clone(),
            local_path: Some(saved.path.clone()),
            can_open: true,
        };
        return render_week_cli_output(
            &snap.week,
            &report_snap,
            Some(&saved),
            verified.issues.len(),
            verified.omitted_appended.len(),
            false,
            true,
            as_json,
            stdout,
            stderr,
        );
    }

    render_week_cli_output(
        &snap.week,
        &snap.report,
        None,
        0,
        0,
        false,
        true,
        as_json,
        stdout,
        stderr,
    )
}

fn validate_cli_iso_week(raw: Option<&str>, current_week: IsoWeek) -> Result<IsoWeek, String> {
    let Some(s) = raw else {
        return Ok(current_week);
    };
    let clean = clean_single_line(s);
    let parsed = IsoWeek::parse(&clean).map_err(|_| {
        format!("Invalid ISO week {clean:?}; expected YYYY-WNN (for example 2026-W51).")
    })?;
    if parsed > current_week {
        return Err(format!(
            "Week {parsed} is in the future (current week is {current_week})."
        ));
    }
    Ok(parsed)
}

fn report_status_plain_label(status: &ReportStatus) -> String {
    match status {
        ReportStatus::Absent => "No draft yet".to_owned(),
        ReportStatus::Writing => "Writing locally".to_owned(),
        ReportStatus::Draft => "Draft saved".to_owned(),
        ReportStatus::NeedsReview => "Check marked claims".to_owned(),
        ReportStatus::FactsOnly => "Agent unavailable. Facts saved.".to_owned(),
        ReportStatus::Failed { reason } => format!("Failed: {}", clean_single_line(reason)),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_week_cli_output(
    week: &WeekSnapshot,
    report: &ReportSnapshot,
    saved: Option<&riposte_app::report::SavedReport>,
    issues_count: usize,
    omitted_appended_count: usize,
    offline: bool,
    demo: bool,
    as_json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> CliExit {
    let status_label = report_status_plain_label(&report.status);
    let rounds_pct = if week.total_rounds == 0 {
        0
    } else {
        (u64::from(week.handled_rounds) * 100 + u64::from(week.total_rounds) / 2)
            / u64::from(week.total_rounds)
    };
    let prs_pct = if week.total_prs == 0 {
        0
    } else {
        (u64::from(week.handled_prs) * 100 + u64::from(week.total_prs) / 2)
            / u64::from(week.total_prs)
    };

    if as_json {
        let payload = json!({
            "demo": demo,
            "offline": offline,
            "iso_week": clean_single_line(&week.iso_week),
            "date_range": clean_single_line(&week.date_range_label),
            "backfill_state": week.backfill_state,
            "team_merged_counts": week.team_merged_counts.iter().map(|(k, c)| json!({"team": clean_single_line(k), "merged": c})).collect::<Vec<_>>(),
            "your_prs": {
                "merged": week.merged_series,
                "ready_to_merged": week.ready_to_merged_series,
                "first_human_review": week.first_human_review_series,
                "rounds": week.rounds_series,
            },
            "your_reviews": {
                "given": week.reviews_given_series,
                "response": week.review_response_series,
            },
            "agents_share": {
                "handled_rounds": week.handled_rounds,
                "total_rounds": week.total_rounds,
                "rounds_percent": rounds_pct,
                "handled_prs": week.handled_prs,
                "total_prs": week.total_prs,
                "prs_percent": prs_pct,
                "interventions": week.interventions,
                "providers": week.provider_shares.iter().map(|p| json!({
                    "provider": p.provider.display_name(),
                    "rounds": p.rounds,
                    "distinct_prs": p.distinct_prs,
                })).collect::<Vec<_>>(),
            },
            "stuck": week.stuck.iter().map(|s| json!({
                "pr": s.pr_key.slug(),
                "title": clean_single_line(&s.title),
                "idle_secs": s.idle_secs,
                "idle_age": format_compact_age(s.idle_secs),
                "waiting": clean_single_line(&s.waiting_summary),
            })).collect::<Vec<_>>(),
            "report": {
                "iso_week": clean_single_line(&report.iso_week),
                "provider": report.provider.display_name(),
                "status": report.status,
                "status_label": status_label,
                "local_path": report.local_path.as_ref().map(|p| clean_single_line(&p.to_string_lossy())),
                "can_open": report.can_open,
                "preserved_hand_edit": saved.map(|s| s.preserved_hand_edit),
                "sha256_hex": saved.map(|s| s.sha256_hex.as_str()),
                "issues_count": issues_count,
                "omitted_appended_count": omitted_appended_count,
            },
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
                return CliExit::Ok;
            }
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                return CliExit::Error;
            }
        }
    }

    if offline {
        let _ = writeln!(stdout, "Offline. Showing saved weekly numbers.");
    }
    if matches!(week.backfill_state, BackfillState::DeferredLowQuota) {
        let _ = writeln!(
            stdout,
            "Historical backfill deferred while GitHub quota is below 1,000 points."
        );
    }

    let _ = writeln!(
        stdout,
        "{}  {}",
        clean_single_line(&week.iso_week),
        clean_single_line(&week.date_range_label)
    );
    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "Your PRs");
    let _ = writeln!(
        stdout,
        "  Merged              {:>5}  {}",
        week.merged_series.latest_display.as_deref().unwrap_or("-"),
        render_sparkline(&week.merged_series.samples, false),
    );
    if !week.team_merged_counts.is_empty() {
        let teams_line: Vec<String> = week
            .team_merged_counts
            .iter()
            .map(|(k, c)| format!("{} {c}", clean_single_line(k)))
            .collect();
        let _ = writeln!(stdout, "  {}", teams_line.join("   "));
    }
    for (label, series) in [
        ("Time to merge", &week.ready_to_merged_series),
        ("First human review", &week.first_human_review_series),
        ("Rounds", &week.rounds_series),
    ] {
        let trend_suffix = series
            .trend
            .map_or_else(String::new, |t| format!("  {}", t.label()));
        let _ = writeln!(
            stdout,
            "  {label:<18}  {:>5}  {}{trend_suffix}",
            series.latest_display.as_deref().unwrap_or("-"),
            render_sparkline(&series.samples, false),
        );
    }

    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "Your reviews");
    let _ = writeln!(
        stdout,
        "  Given               {:>5}  {}",
        week.reviews_given_series
            .latest_display
            .as_deref()
            .unwrap_or("-"),
        render_sparkline(&week.reviews_given_series.samples, false),
    );
    let resp_trend = week
        .review_response_series
        .trend
        .map_or_else(String::new, |t| format!("  {}", t.label()));
    let _ = writeln!(
        stdout,
        "  Response            {:>5}  {}{resp_trend}",
        week.review_response_series
            .latest_display
            .as_deref()
            .unwrap_or("-"),
        render_sparkline(&week.review_response_series.samples, false),
    );

    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "Agents' share");
    let _ = writeln!(
        stdout,
        "  Rounds              {}/{}  ({rounds_pct}%)",
        week.handled_rounds, week.total_rounds
    );
    let _ = writeln!(
        stdout,
        "  PRs                 {}/{}  ({prs_pct}%)",
        week.handled_prs, week.total_prs
    );
    let _ = writeln!(stdout, "  Questions asked     {}", week.interventions);
    for share in &week.provider_shares {
        let _ = writeln!(
            stdout,
            "  {:<18}  {:>2} rounds   {:>2} PRs",
            share.provider.display_name(),
            share.rounds,
            share.distinct_prs
        );
    }

    if !week.stuck.is_empty() {
        let _ = writeln!(stdout);
        let _ = writeln!(stdout, "Stuck ({})", week.stuck.len());
        for s in &week.stuck {
            let _ = writeln!(
                stdout,
                "  {}  {}  ({})  {}",
                s.pr_key.slug(),
                clean_single_line(&s.title),
                format_compact_age(s.idle_secs),
                clean_single_line(&s.waiting_summary),
            );
        }
    }

    let _ = writeln!(stdout);
    let _ = writeln!(
        stdout,
        "Report: {status_label} ({} · local only)",
        report.provider.display_name()
    );
    if let Some(path) = &report.local_path {
        let _ = writeln!(
            stdout,
            "Path: {}",
            clean_single_line(&path.to_string_lossy())
        );
    }
    if saved.is_some_and(|s| s.preserved_hand_edit) {
        let _ = writeln!(
            stdout,
            "Preserved hand-edited report by saving a new versioned file."
        );
    }

    CliExit::Ok
}

struct CachedCliBoard {
    board: ClassifiedBoard,
    team_keys: Vec<String>,
    refreshed_at: Option<jiff::Timestamp>,
    offline_since: Option<jiff::Timestamp>,
}

async fn load_cached_board_for_cli(
    store: &StoreHandle,
    config: Option<&Config>,
    deps: &SkillRuntimeDeps,
) -> Result<CachedCliBoard, String> {
    let snapshots = store.load_snapshots().await.map_err(|e| e.to_string())?;
    let meta = store
        .load_refresh_metadata()
        .await
        .map_err(|e| e.to_string())?;
    let sessions = store.load_sessions().await.map_err(|e| e.to_string())?;
    let open_holds = store.load_open_holds().await.map_err(|e| e.to_string())?;
    let open_questions = store
        .load_open_questions()
        .await
        .map_err(|e| e.to_string())?;

    let mut hold_by_session = BTreeMap::new();
    for h in open_holds {
        hold_by_session.insert(h.session_id.clone(), h);
    }
    let mut question_by_session = BTreeMap::new();
    for q in open_questions {
        question_by_session.insert(q.session_id.clone(), q);
    }

    let agent_states: Vec<_> = sessions
        .into_iter()
        .filter(|s| !s.stopped)
        .map(|s| {
            let q = question_by_session.get(&s.session_id).cloned();
            let h = hold_by_session.get(&s.session_id).cloned();
            s.into_agent_state(q, h)
        })
        .collect();

    let prs: Vec<_> = snapshots.into_iter().map(|s| s.pr).collect();
    let team_rules = config.map_or_else(Vec::new, Config::team_rules);
    let configured_repos = config.map_or_else(Vec::new, Config::configured_repos);
    let maintainer_repos = config.map_or_else(Vec::new, Config::maintainer_repos);
    let team_keys = config.map_or_else(Vec::new, Config::team_keys);
    let update_bots = config.map_or_else(Vec::new, |c| c.update_bots.clone());
    let respond_within_secs =
        config.map_or(DEFAULT_RESPOND_WITHIN_SECS, |c| c.me.respond_within_secs);

    let effective_viewer = restore_viewer_from_metadata(&deps.viewer, &meta);
    let ctx = BoardContext {
        viewer: &effective_viewer,
        teams: &team_rules,
        configured_repos: &configured_repos,
        maintainer_repos: &maintainer_repos,
        update_bots: &update_bots,
        calendar: &deps.calendar,
        respond_within_secs,
        now: deps.clock.now(),
    };
    let board = classify_board(&prs, &agent_states, &ctx);

    Ok(CachedCliBoard {
        board,
        team_keys,
        refreshed_at: meta.last_complete_refresh_at,
        offline_since: meta.offline_since,
    })
}

fn unknown_team_usage(
    team_arg: &str,
    configured_keys: &[String],
    stderr: &mut dyn Write,
) -> CliExit {
    let clean_arg = clean_single_line(team_arg);
    if configured_keys.is_empty() {
        let _ = writeln!(
            stderr,
            "Unknown team {clean_arg:?}: no teams are configured in config.toml."
        );
    } else {
        let valid: Vec<String> = configured_keys
            .iter()
            .map(|k| clean_single_line(k))
            .collect();
        let _ = writeln!(
            stderr,
            "Unknown team {clean_arg:?}; configured teams: {}.",
            valid.join(", ")
        );
    }
    CliExit::Usage
}

fn render_list_snapshot(
    snap: &DashboardSnapshot,
    as_json: bool,
    team_filter: Option<&str>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> CliExit {
    render_list_parts(
        &snap.board,
        &snap.config.team_keys,
        snap.refresh.last_complete_refresh_at,
        snap.refresh.offline_since.is_some(),
        snap.is_demo,
        as_json,
        team_filter,
        stdout,
        stderr,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_list_parts(
    board: &ClassifiedBoard,
    configured_team_keys: &[String],
    refreshed_at: Option<jiff::Timestamp>,
    offline: bool,
    demo: bool,
    as_json: bool,
    team_filter: Option<&str>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> CliExit {
    let canonical_team = if let Some(raw) = team_filter {
        let Some(matched) = configured_team_keys
            .iter()
            .find(|k| k.eq_ignore_ascii_case(raw))
        else {
            return unknown_team_usage(raw, configured_team_keys, stderr);
        };
        Some(matched.as_str())
    } else {
        None
    };

    let visible = board.visible_items(canonical_team, true);

    if as_json {
        let active_json: Vec<serde_json::Value> = visible
            .iter()
            .filter(|item| item.group != AttentionGroup::DoneToday)
            .map(|item| board_item_to_json(item))
            .collect();
        let done_json: Vec<serde_json::Value> = visible
            .iter()
            .filter(|item| item.group == AttentionGroup::DoneToday)
            .map(|item| board_item_to_json(item))
            .collect();
        let teams_json: Vec<serde_json::Value> = board
            .team_counts
            .iter()
            .map(|t| {
                json!({
                    "key": clean_single_line(&t.key),
                    "needs_you_count": t.needs_you_count,
                })
            })
            .collect();

        let payload = json!({
            "demo": demo,
            "offline": offline,
            "refreshed_at": refreshed_at.map(|ts| ts.to_string()),
            "team_filter": canonical_team.map(clean_single_line),
            "all_needs_you_count": board.all_needs_you_count,
            "teams": teams_json,
            "groups": {
                "needs_you": visible.iter().filter(|i| i.group == AttentionGroup::NeedsYou).count(),
                "with_agent": visible.iter().filter(|i| i.group == AttentionGroup::WithAgent).count(),
                "waiting": visible.iter().filter(|i| i.group == AttentionGroup::Waiting).count(),
                "done_today": done_json.len(),
            },
            "items": active_json,
            "done_today": done_json,
        });

        match serde_json::to_string_pretty(&payload) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
                return CliExit::Ok;
            }
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                return CliExit::Error;
            }
        }
    }

    if offline {
        let _ = writeln!(stdout, "Offline. Showing saved PRs.");
    }
    if visible.is_empty() {
        let _ = writeln!(stdout, "No open pull requests.");
        return CliExit::Ok;
    }

    let groups = [
        AttentionGroup::NeedsYou,
        AttentionGroup::WithAgent,
        AttentionGroup::Waiting,
        AttentionGroup::DoneToday,
    ];
    let plain_byline = |item: &BoardItem| -> String {
        match item.role {
            riposte_core::agent::Role::Author => "by you".to_owned(),
            riposte_core::agent::Role::Lander => "by bot".to_owned(),
            riposte_core::agent::Role::Reviewer if item.is_bot => "by bot".to_owned(),
            riposte_core::agent::Role::Reviewer => {
                let clean = clean_single_line(&item.author);
                let mut chars = clean.chars();
                let capitalized = chars.next().map_or_else(String::new, |first| {
                    let mut out = String::with_capacity(clean.len());
                    for ch in first.to_uppercase() {
                        out.push(ch);
                    }
                    out.push_str(chars.as_str());
                    out
                });
                format!("by @{capitalized}")
            }
        }
    };
    let done_merged_label = |item: &BoardItem| -> String {
        let status = clean_single_line(&item.status_sentence);
        if let Some(rest) = status.strip_prefix("Merged at ")
            && let Some(hhmm) = rest.split_whitespace().next()
            && !hhmm.is_empty()
        {
            format!("Merged {hhmm}")
        } else {
            "Merged".to_owned()
        }
    };

    // Align titles and statuses onto a shared column wide enough for every canonical slug and
    // explicit ownership byline with at least two separating spaces (`docs/design.md`).
    let col_start = visible
        .iter()
        .map(|item| {
            let slug_end = 2 + clean_single_line(&item.key.slug()).chars().count() + 2;
            let byline_end = 4 + plain_byline(item).chars().count() + 2;
            slug_end.max(byline_end)
        })
        .max()
        .unwrap_or(20);

    let mut printed_group = false;

    for group in groups {
        let rows: Vec<&BoardItem> = visible
            .iter()
            .copied()
            .filter(|item| item.group == group)
            .collect();
        if rows.is_empty() {
            continue;
        }
        if printed_group {
            let _ = writeln!(stdout);
        }
        printed_group = true;
        let _ = writeln!(stdout, "{} ({})", group.label(), rows.len());
        for item in rows {
            let slug = clean_single_line(&item.key.slug());
            let title = clean_single_line(&item.title);
            let byline = plain_byline(item);
            let slug_pad = " ".repeat(col_start.saturating_sub(2 + slug.chars().count()).max(2));
            if group == AttentionGroup::DoneToday {
                let merged = done_merged_label(item);
                let _ = writeln!(
                    stdout,
                    "  {slug}{slug_pad}{title}  \u{2014}  {byline} \u{00B7} {merged}"
                );
            } else {
                let age = format_age_label(item.working_wait_secs, item.overdue);
                let _ = writeln!(stdout, "  {slug}{slug_pad}{title}  ({age})");
                let mut parts = vec![clean_single_line(&item.row_status.primary.text)];
                if let Some(sec) = &item.row_status.secondary {
                    let text = clean_single_line(&sec.text);
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
                if let Some(act) = &item.row_status.activity {
                    let text = clean_single_line(&act.display_text());
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
                let byline_pad =
                    " ".repeat(col_start.saturating_sub(4 + byline.chars().count()).max(2));
                let status_line = parts.join(" \u{00B7} ");
                let _ = writeln!(stdout, "    {byline}{byline_pad}{status_line}");
            }
        }
    }

    CliExit::Ok
}

fn board_item_to_json(item: &BoardItem) -> serde_json::Value {
    let overview_facts: Vec<serde_json::Value> = item
        .overview_facts
        .iter()
        .map(|f| {
            json!({
                "kind": f.kind,
                "tone": f.tone,
                "text": clean_single_line(&f.text),
            })
        })
        .collect();
    let pending_reviews = json!({
        "reviewers": item.pending_reviews.display_names(),
        "total_count": item.pending_reviews.total_count(),
        "shown_count": item.pending_reviews.shown_count(),
        "completeness": item.pending_reviews.completeness,
    });
    let row_status = json!({
        "primary": clean_single_line(&item.row_status.primary.text),
        "secondary": item
            .row_status
            .secondary
            .as_ref()
            .map(|s| clean_single_line(&s.text)),
        "activity": item
            .row_status
            .activity
            .as_ref()
            .map(|a| clean_single_line(&a.display_text())),
    });
    let thread_summary = json!({
        "total": item.thread_summary.total,
        "resolved": item.thread_summary.resolved,
        "open": item.thread_summary.open,
        "viewer_open": item.thread_summary.viewer_open,
        "viewer_resolved": item.thread_summary.viewer_resolved,
        "complete": item.thread_summary.complete,
        "viewer_attribution_complete": item.thread_summary.viewer_attribution_complete,
    });
    json!({
        "pr": item.key.slug(),
        "url": item.key.github_url(),
        "title": clean_single_line(&item.title),
        "author": clean_single_line(&item.author),
        "is_bot": item.is_bot,
        "team": item.team.as_deref().map(clean_single_line),
        "role": item.role.as_str(),
        "group": item.group.label(),
        "status": clean_single_line(&item.status_sentence),
        "age": format_age_label(item.working_wait_secs, item.overdue),
        "overdue": item.overdue,
        "merge_ready": item.merge_ready,
        "review_progress": item.review_progress.map(|p| json!({
            "resolved": p.resolved,
            "total": p.total,
            "label": p.list_label(),
        })),
        "overview_facts": overview_facts,
        "pending_reviews": pending_reviews,
        "provider": item.session_provider.map(AgentProvider::display_name),
        "unconfirmed_agent": item.unconfirmed_agent.map(AgentProvider::display_name),
        "row_status": row_status,
        "mergeability": item.mergeability.as_str(),
        "thread_summary": thread_summary,
    })
}

async fn run_alert_command(
    kind: AlertKindArg,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    run_alert_with_host(
        kind,
        deps.config_override.as_deref(),
        env,
        &deps.calendar,
        deps.clock.as_ref(),
        deps.host.as_ref(),
        stdout,
        stderr,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_alert_with_host(
    kind: AlertKindArg,
    config_override: Option<&Path>,
    env: &CliEnv,
    calendar: &WorkingCalendar,
    clock: &dyn Clock,
    host: &dyn TerminalHost,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let loaded_cfg = load_optional_config(config_override, env);
    let alerts_cfg = loaded_cfg
        .as_ref()
        .map_or_else(AlertsConfig::default, |c| c.alerts);
    let core_cfg = alerts_cfg.to_core_alert_config();
    let now = clock.now();

    if !core_cfg.notify {
        let _ = writeln!(
            stdout,
            "Alert suppressed: notifications are disabled in [alerts]."
        );
        return CliExit::Ok;
    }

    if let Some(window) = core_cfg.quiet
        && window.is_quiet_at(now, calendar.time_zone())
    {
        let _ = writeln!(
            stdout,
            "Alert suppressed: currently in quiet hours ({window})."
        );
        return CliExit::Ok;
    }

    let event = match kind {
        AlertKindArg::Needed => {
            let Ok(pr_key) = PrKey::new("acme", "web-app", 95) else {
                return CliExit::Error;
            };
            AlertEvent::person_needed(
                pr_key,
                "WEB-311 Mark months held",
                "Claude asks to merge",
                "preview-session",
                AgentProvider::Claude,
                PersonNeededKind::Hold {
                    hold_id: "preview-hold".to_owned(),
                    revision: 1,
                    action_kind: HoldActionKind::Merge,
                },
                now,
            )
        }
        AlertKindArg::New => {
            let Ok(pr_key) = PrKey::new("acme", "api", 121) else {
                return CliExit::Error;
            };
            AlertEvent::new_pr(pr_key, "API-408 Export history", "Review requested", now)
        }
        AlertKindArg::Merged => {
            let Ok(pr_key) = PrKey::new("acme", "web-app", 94) else {
                return CliExit::Error;
            };
            AlertEvent::merged(
                pr_key,
                "WEB-307 Save filters",
                "Merged",
                Some(now),
                "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10",
                now,
            )
        }
    };

    let Some(coalesced) = coalesce_alerts(&[event], false) else {
        return CliExit::Error;
    };

    match host.dispatch_alert(&coalesced, core_cfg).await {
        Ok(channel) => {
            let _ = writeln!(
                stdout,
                "{} ({})",
                clean_single_line(&channel.describe()),
                clean_single_line(&coalesced.reason.label().to_ascii_lowercase())
            );
            CliExit::Ok
        }
        Err(err) => CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    }
}

fn render_palette_items(
    active_items: &[&BoardItem],
    as_json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> CliExit {
    if as_json {
        let rows: Vec<serde_json::Value> = active_items
            .iter()
            .map(|item| {
                json!({
                    "pr": item.key.slug(),
                    "group": item.group.label(),
                    "title": clean_single_line(&item.title),
                    "status": clean_single_line(&item.status_sentence),
                    "overdue": item.overdue,
                    "age": format_age_label(item.working_wait_secs, item.overdue),
                })
            })
            .collect();
        match serde_json::to_string_pretty(&rows) {
            Ok(text) => {
                let _ = writeln!(stdout, "{text}");
                CliExit::Ok
            }
            Err(err) => CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        }
    } else {
        for item in active_items {
            let slug = item.key.slug();
            let group = clean_single_line(item.group.label()).replace('\t', " ");
            let title = clean_single_line(&item.title).replace('\t', " ");
            let status = clean_single_line(&item.status_sentence).replace('\t', " ");
            let _ = writeln!(stdout, "{slug}\t{group}\t{title}\t{status}");
        }
        CliExit::Ok
    }
}

async fn run_palette_command(
    action: PaletteAction,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    match action {
        PaletteAction::List { json, demo } => {
            if demo {
                let backend = DemoBackend::new();
                let snap = backend.current_snapshot();
                let active_items = snap.active_items();
                return render_palette_items(&active_items, json, stdout, stderr);
            }
            let cfg = load_optional_config(deps.config_override.as_deref(), env);
            match load_cached_board_for_cli(&deps.store, cfg.as_ref(), deps).await {
                Ok(data) => {
                    let active_items: Vec<&BoardItem> = data
                        .board
                        .items
                        .iter()
                        .filter(|item| item.group != AttentionGroup::DoneToday)
                        .collect();
                    render_palette_items(&active_items, json, stdout, stderr)
                }
                Err(err) => CommandOutput::err(err).write_to(stdout, stderr),
            }
        }
        PaletteAction::Choose { pr, demo } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            };

            if demo {
                return run_palette_choose_demo(&pr_key, stdout);
            }

            // Live mode: focus active linked session if present, else open PrKey::github_url().
            let has_active_session = match deps.store.load_sessions().await {
                Ok(sessions) => find_active_session_for_pr(&sessions, &pr_key).is_some(),
                Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
            };
            if has_active_session {
                let cfg = load_optional_config(deps.config_override.as_deref(), env);
                return match focus_pr_session(
                    &deps.store,
                    cfg.as_ref(),
                    &pr_key,
                    deps.runner.as_ref(),
                    deps.agent_env.as_ref(),
                )
                .await
                {
                    Ok(outcome) => {
                        finish_attach_outcome(outcome, deps.runner.as_ref(), stdout, stderr).await
                    }
                    Err(err) => CommandOutput::from_agent_error(&err).write_to(stdout, stderr),
                };
            }

            match deps.host.open_pr_url(&pr_key).await {
                Ok(url) => {
                    let _ = writeln!(stdout, "Opened {url}");
                    CliExit::Ok
                }
                Err(err) => CommandOutput::err(err.to_string()).write_to(stdout, stderr),
            }
        }
    }
}

fn run_palette_choose_demo(pr_key: &PrKey, stdout: &mut dyn Write) -> CliExit {
    let backend = DemoBackend::new();
    let snap = backend.current_snapshot();
    if let Some(session_snap) = snap.pr_details.get(pr_key).and_then(|d| d.session.as_ref()) {
        let _ = writeln!(
            stdout,
            "Focused {} on {} (demo).",
            session_snap.session.provider.display_name(),
            pr_key.slug()
        );
        return CliExit::Ok;
    }
    let _ = writeln!(stdout, "Opened {} (demo)", pr_key.github_url());
    CliExit::Ok
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_start_command(
    workflow: WorkflowArg,
    pr_raw: &str,
    auto: bool,
    agent: Option<AgentArg>,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let pr_key = match parse_pr_arg(pr_raw) {
        Ok(key) => key,
        Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
    };
    let config_path = match resolve_config_path_with_env(
        deps.config_override.as_deref(),
        env.xdg_config_home.as_deref(),
        env.home.as_deref(),
    ) {
        Ok(path) => path,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };
    let config = match Config::load_from_path(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
            let _ = writeln!(stderr, "Run `riposte setup` to create or fix config.toml.");
            return CliExit::Error;
        }
    };

    // Fast path: if an active session already exists for this PR, focus/attach directly without
    // spending GitHub GraphQL points.
    match deps.store.load_sessions().await {
        Ok(existing) if find_active_session_for_pr(&existing, &pr_key).is_some() => {
            return match focus_pr_session(
                &deps.store,
                Some(&config),
                &pr_key,
                deps.runner.as_ref(),
                deps.agent_env.as_ref(),
            )
            .await
            {
                Ok(attach) => {
                    finish_attach_outcome(attach, deps.runner.as_ref(), stdout, stderr).await
                }
                Err(err) => CommandOutput::from_agent_error(&err).write_to(stdout, stderr),
            };
        }
        Ok(_) => {}
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    }

    let workflow_kind: WorkflowKind = workflow.into();

    // Fail-closed PR metadata lookup routed through the rolling GraphQL budget ledger.
    let cached_pr = match deps.store.load_snapshot(pr_key.clone()).await {
        Ok(snap) => snap.map(|s| s.pr),
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };
    let pr_meta = match cached_pr {
        Some(pr) => pr,
        None => match fetch_pr_detail_for_workflow(
            deps.reader.as_ref(),
            &deps.store,
            deps.clock.as_ref(),
            &pr_key,
        )
        .await
        {
            Ok(BudgetedPrDetail::Fetched(Some(pr))) => *pr,
            Ok(BudgetedPrDetail::Fetched(None)) => {
                return CommandOutput::err(format!(
                    "Pull request {} was not found.",
                    pr_key.slug()
                ))
                .write_to(stdout, stderr);
            }
            Ok(BudgetedPrDetail::BudgetDeferred) => {
                return CommandOutput::err(format!(
                    "GitHub hourly budget cap reached; cannot verify pull request {} before launching.",
                    pr_key.slug()
                ))
                .write_to(stdout, stderr);
            }
            Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
        },
    };

    // Unconditionally reject closed/merged PRs regardless of viewer lookup.
    if !pr_meta.state.is_active() {
        return CommandOutput::err(format!(
            "Pull request {} is no longer open.",
            pr_meta.key.slug()
        ))
        .write_to(stdout, stderr);
    }

    let team_key = {
        let rules = config.team_rules();
        assign_team(&pr_meta.key, &pr_meta.title, &rules)
    };

    // Ownership-sensitive workflows (`attack` and `defend`) REQUIRE verified viewer identity
    // routed through the rolling GraphQL budget ledger (propagating AuthRequired as exit 3).
    let viewer = match workflow_kind {
        WorkflowKind::Attack | WorkflowKind::Defend => {
            match resolve_viewer_budgeted(
                deps.reader.as_ref(),
                &deps.store,
                deps.clock.as_ref(),
                &deps.viewer,
            )
            .await
            {
                Ok(BudgetedViewerResolve::Resolved(v)) => Some(v),
                Ok(BudgetedViewerResolve::BudgetDeferred) => {
                    return CommandOutput::err(format!(
                        "GitHub hourly budget cap reached; cannot verify viewer identity for {} before launching.",
                        pr_meta.key.slug()
                    ))
                    .write_to(stdout, stderr);
                }
                Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
            }
        }
        WorkflowKind::Fleche => {
            (!clean_single_line(&deps.viewer.login).is_empty()).then(|| deps.viewer.clone())
        }
    };

    let req = StartSessionRequest {
        pr_key,
        workflow: workflow_kind,
        picker_override: agent.map(AgentProvider::from),
        finish_override: auto.then_some(FinishMode::Auto),
        team_key,
        pull_request: Some(pr_meta),
        viewer,
        skills_override: None,
    };

    match start_workflow_session(
        req,
        &config,
        &deps.store,
        deps.runner.as_ref(),
        deps.agent_env.as_ref(),
        deps.clock.as_ref(),
    )
    .await
    {
        Ok(StartSessionOutcome::StartedInRex {
            session,
            rex_session,
            block_id,
        }) => {
            let block_note = block_id
                .as_deref()
                .map_or_default(|b| format!(" (block {})", clean_single_line(b)));
            let _ = writeln!(
                stdout,
                "Started {} ({}, {}) on {} in Rex session {}{block_note} [id: {}].",
                session.provider.display_name(),
                session.role.as_str(),
                session.finish_mode.as_str(),
                session.pr_key.slug(),
                clean_single_line(&rex_session),
                clean_single_line(&session.session_id),
            );
            CliExit::Ok
        }
        Ok(StartSessionOutcome::StartedBackground { session }) => {
            let _ = writeln!(
                stdout,
                "Started {} ({}, {}) on {} in background [id: {}].",
                session.provider.display_name(),
                session.role.as_str(),
                session.finish_mode.as_str(),
                session.pr_key.slug(),
                clean_single_line(&session.session_id),
            );
            CliExit::Ok
        }
        Ok(StartSessionOutcome::FocusedExisting { attach, .. }) => {
            finish_attach_outcome(attach, deps.runner.as_ref(), stdout, stderr).await
        }
        Ok(StartSessionOutcome::InteractiveHandoff { session, spec }) => {
            let _ = writeln!(
                stdout,
                "Launching {} ({}, {}) on {} [id: {}]...",
                session.provider.display_name(),
                session.role.as_str(),
                session.finish_mode.as_str(),
                session.pr_key.slug(),
                clean_single_line(&session.session_id),
            );
            let _ = stdout.flush();
            match deps.runner.run_interactive_handoff(&spec).await {
                Ok(0) => CliExit::Ok,
                Ok(code) => {
                    let _ = writeln!(
                        stderr,
                        "{} exited with status {code}.",
                        session.provider.display_name()
                    );
                    CliExit::Error
                }
                Err(err) => {
                    // Release the SQLite reservation immediately when spawning the interactive
                    // handoff fails so no phantom active session blocks retrying `start`.
                    let _ = deps
                        .store
                        .release_session_reservation(
                            session.session_id.clone(),
                            session.pr_key.clone(),
                        )
                        .await;
                    CommandOutput::err(err.to_string()).write_to(stdout, stderr)
                }
            }
        }
        Err(err) => CommandOutput::from_agent_error(&err).write_to(stdout, stderr),
    }
}

async fn run_go_command(
    pr_raw: &str,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let pr_key = match parse_pr_arg(pr_raw) {
        Ok(key) => key,
        Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
    };
    let cfg = load_optional_config(deps.config_override.as_deref(), env);
    match focus_pr_session(
        &deps.store,
        cfg.as_ref(),
        &pr_key,
        deps.runner.as_ref(),
        deps.agent_env.as_ref(),
    )
    .await
    {
        Ok(outcome) => finish_attach_outcome(outcome, deps.runner.as_ref(), stdout, stderr).await,
        Err(err) => CommandOutput::from_agent_error(&err).write_to(stdout, stderr),
    }
}

async fn finish_attach_outcome(
    outcome: AttachOutcome,
    runner: &dyn ProgramRunner,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    match outcome {
        AttachOutcome::FocusedRex {
            session,
            destination,
        } => {
            let _ = writeln!(
                stdout,
                "Focused {} on {} (Rex {}).",
                session.provider.display_name(),
                session.pr_key.slug(),
                clean_single_line(&destination),
            );
            CliExit::Ok
        }
        AttachOutcome::InteractiveHandoff { session, spec } => {
            let _ = writeln!(
                stdout,
                "Attaching to {} on {}...",
                session.provider.display_name(),
                session.pr_key.slug(),
            );
            let _ = stdout.flush();
            match runner.run_interactive_handoff(&spec).await {
                Ok(0) => CliExit::Ok,
                Ok(code) => {
                    let _ = writeln!(
                        stderr,
                        "{} exited with status {code}.",
                        session.provider.display_name()
                    );
                    CliExit::Error
                }
                Err(err) => CommandOutput::err(err.to_string()).write_to(stdout, stderr),
            }
        }
        AttachOutcome::FallbackHint { hint, .. } => {
            let _ = writeln!(stdout, "{}", clean_single_line(&hint));
            CliExit::Ok
        }
    }
}

async fn run_stop_command(
    pr_raw: &str,
    yes: bool,
    deps: &SkillRuntimeDeps,
    stdin: &mut (dyn BufRead + Send),
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let pr_key = match parse_pr_arg(pr_raw) {
        Ok(key) => key,
        Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
    };
    let (active, target) = match active_session_target_for_pr(&deps.store, &pr_key).await {
        Ok(found) => found,
        Err(err) => return CommandOutput::from_agent_error(&err).write_to(stdout, stderr),
    };

    if !yes {
        let prompt = format!(
            "Stop {} on {}? The PR stays open. [y/N] ",
            active.provider.display_name(),
            active.pr_key.slug()
        );
        match prompt_yes_no(&prompt, stdin, stdout) {
            Ok(true) => {}
            Ok(false) => {
                let _ = writeln!(stdout, "Cancelled. Session left running.");
                return CliExit::Ok;
            }
            Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
        }
    }

    match stop_session_by_id(
        &deps.store,
        &target,
        deps.runner.as_ref(),
        deps.agent_env.as_ref(),
        deps.clock.as_ref(),
    )
    .await
    {
        Ok(outcome) => {
            if outcome.session.stopped {
                let _ = writeln!(
                    stdout,
                    "Stopped {} on {} [id: {}].",
                    outcome.session.provider.display_name(),
                    outcome.session.pr_key.slug(),
                    clean_single_line(&outcome.session.session_id),
                );
            } else {
                let _ = writeln!(
                    stdout,
                    "Cancellation requested for {} on {} [id: {}] (launch still finishing).",
                    outcome.session.provider.display_name(),
                    outcome.session.pr_key.slug(),
                    clean_single_line(&outcome.session.session_id),
                );
            }
            if let Some(note) = outcome.provider_note {
                let _ = writeln!(stderr, "Note: {}", clean_single_line(&note));
            }
            CliExit::Ok
        }
        Err(err) => CommandOutput::from_agent_error(&err).write_to(stdout, stderr),
    }
}

fn load_skill_assets(from: Option<&Path>) -> Result<Vec<SkillAsset>, String> {
    from.map_or_else(
        || Ok(load_embedded_skills()),
        |dir| load_skills_from_dir(dir).map_err(|err| err.to_string()),
    )
}

fn run_skills_command(
    action: &SkillsAction,
    env: &CliEnv,
    clock: &dyn Clock,
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> CliExit {
    let skill_env = env.skill_env();
    match action {
        SkillsAction::Status { agent, from } => {
            let providers: Vec<AgentProvider> = agent.map_or_else(
                || AgentProvider::ALL.to_vec(),
                |a| vec![AgentProvider::from(a)],
            );
            let assets = match load_skill_assets(from.as_deref()) {
                Ok(a) => a,
                Err(err) => return CommandOutput::err(err).write_to(stdout, stderr),
            };
            match inspect_skills(&skill_env, &providers, &assets) {
                Ok(statuses) => {
                    let _ = write!(stdout, "{}", format_skills_status(&statuses));
                    CliExit::Ok
                }
                Err(err) => CommandOutput::err(err.to_string()).write_to(stdout, stderr),
            }
        }
        SkillsAction::Install { agent, from, yes } => {
            let providers: Vec<AgentProvider> = agent.map_or_else(
                || AgentProvider::ALL.to_vec(),
                |a| vec![AgentProvider::from(a)],
            );
            let assets = match load_skill_assets(from.as_deref()) {
                Ok(a) => a,
                Err(err) => return CommandOutput::err(err).write_to(stdout, stderr),
            };
            let result = install_skills(
                &skill_env,
                &providers,
                &assets,
                clock,
                *yes,
                |status, diff| {
                    let clean_path = clean_single_line(&status.target_path.to_string_lossy());
                    writeln!(stdout, "\nHand-edited skill detected at {clean_path}:")?;
                    write!(stdout, "{diff}")?;
                    prompt_yes_no(
                        &format!(
                            "Overwrite {clean_path} (a timestamped .bak backup will be saved)? [y/N] "
                        ),
                        stdin,
                        stdout,
                    )
                },
            );
            match result {
                Ok(report) => {
                    let _ = write!(stdout, "{}", format_skills_install_report(&report));
                    CliExit::Ok
                }
                Err(err) => CommandOutput::err(err.to_string()).write_to(stdout, stderr),
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn run_setup_command(
    yes: bool,
    scan_dirs: Vec<PathBuf>,
    skip_skills: bool,
    config_override: Option<&Path>,
    env: &CliEnv,
    store: &StoreHandle,
    reader: &dyn GitHubReader,
    runner: &dyn ProgramRunner,
    agent_env: &dyn AgentEnvProbe,
    clock: &dyn Clock,
    stdin: &mut (dyn BufRead + Send),
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let config_path = match resolve_config_path_with_env(
        config_override,
        env.xdg_config_home.as_deref(),
        env.home.as_deref(),
    ) {
        Ok(path) => path,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };

    let existing_repos = if config_path.is_file() {
        Config::load_from_path(&config_path).map_or_default(|cfg| cfg.repos)
    } else {
        Vec::new()
    };

    let _ = writeln!(stderr, "Preparing Riposte setup...");
    let _ = stderr.flush();

    let discovery = match discover_setup_with_progress(
        reader,
        store,
        runner,
        agent_env,
        clock,
        &SetupDiscoveryRequest {
            scan_dirs,
            existing_repos,
        },
        |step| {
            let _ = writeln!(stderr, "  {}", clean_single_line(step));
            let _ = stderr.flush();
        },
    )
    .await
    {
        Ok(found) => found,
        Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
    };

    let plan = match build_setup_plan(&config_path, discovery) {
        Ok(p) => p,
        Err(err) => return CommandOutput::from_flow_error(&err).write_to(stdout, stderr),
    };

    let _ = write!(stdout, "{}", format_setup_preview(&plan));

    if plan.has_changes {
        let save = if yes {
            true
        } else {
            let prompt = format!(
                "Save configuration to {}? [y/N] ",
                clean_single_line(&plan.config_path.to_string_lossy())
            );
            match prompt_yes_no(&prompt, stdin, stdout) {
                Ok(choice) => choice,
                Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
            }
        };
        if !save {
            let _ = writeln!(stdout, "Cancelled. No changes written.");
            return CliExit::Ok;
        }
        if let Err(err) = apply_setup_plan(&plan) {
            return CommandOutput::from_flow_error(&err).write_to(stdout, stderr);
        }
        let _ = writeln!(
            stdout,
            "Saved configuration to {}.",
            clean_single_line(&plan.config_path.to_string_lossy())
        );
    }

    if !skip_skills {
        let target_providers = if plan.discovery.installed_agents.is_empty() {
            vec![plan.discovery.proposed_default_agent]
        } else {
            plan.discovery.installed_agents
        };
        let skill_env = agent_env.skill_env();
        let assets = load_embedded_skills();
        if let Ok(statuses) = inspect_skills(&skill_env, &target_providers, &assets) {
            let needs_install = statuses
                .iter()
                .any(|s| !matches!(s.state, SkillInstallState::UpToDate { .. }));
            if needs_install {
                let agent_names: Vec<&str> =
                    target_providers.iter().map(|p| p.display_name()).collect();
                let should_install = if yes {
                    true
                } else {
                    match prompt_yes_no(
                        &format!(
                            "Install embedded Riposte skills for {}? [y/N] ",
                            agent_names.join(", ")
                        ),
                        stdin,
                        stdout,
                    ) {
                        Ok(choice) => choice,
                        Err(err) => {
                            return CommandOutput::err(err.to_string()).write_to(stdout, stderr);
                        }
                    }
                };
                if should_install {
                    let install_res = install_skills(
                        &skill_env,
                        &target_providers,
                        &assets,
                        clock,
                        yes,
                        |status, diff| {
                            let clean_path =
                                clean_single_line(&status.target_path.to_string_lossy());
                            writeln!(stdout, "\nHand-edited skill detected at {clean_path}:")?;
                            write!(stdout, "{diff}")?;
                            prompt_yes_no(
                                &format!(
                                    "Overwrite {clean_path} (a timestamped .bak backup will be saved)? [y/N] "
                                ),
                                stdin,
                                stdout,
                            )
                        },
                    );
                    match install_res {
                        Ok(report) => {
                            let _ = write!(stdout, "{}", format_skills_install_report(&report));
                        }
                        Err(err) => {
                            return CommandOutput::err(err.to_string()).write_to(stdout, stderr);
                        }
                    }
                }
            }
        }
    }

    CliExit::Ok
}

async fn run_doctor_command(
    config_override: Option<&Path>,
    env: &CliEnv,
    runner: &dyn ProgramRunner,
    agent_env: &dyn AgentEnvProbe,
    stdout: &mut (dyn Write + Send),
    stderr: &mut (dyn Write + Send),
) -> CliExit {
    let config_path = match resolve_config_path_with_env(
        config_override,
        env.xdg_config_home.as_deref(),
        env.home.as_deref(),
    ) {
        Ok(path) => path,
        Err(err) => return CommandOutput::err(err.to_string()).write_to(stdout, stderr),
    };

    let report = run_doctor(&config_path, runner, agent_env).await;
    let _ = write!(stdout, "{}", format_doctor_report(&report));
    CliExit::from_exit_u8(report.exit_code())
}

fn run_config_command(
    action: ConfigAction,
    config_override: Option<&Path>,
    env: &CliEnv,
    probe: &dyn ConfigEnvProbe,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> CliExit {
    match action {
        ConfigAction::Docs => {
            let _ = write!(stdout, "{CONFIG_DOCS}");
            CliExit::Ok
        }
        ConfigAction::Path => match resolve_config_path_with_env(
            config_override,
            env.xdg_config_home.as_deref(),
            env.home.as_deref(),
        ) {
            Ok(path) => {
                let _ = writeln!(stdout, "{}", clean_single_line(&path.display().to_string()));
                CliExit::Ok
            }
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                CliExit::Error
            }
        },
        ConfigAction::Check => {
            let path = match resolve_config_path_with_env(
                config_override,
                env.xdg_config_home.as_deref(),
                env.home.as_deref(),
            ) {
                Ok(path) => path,
                Err(err) => {
                    let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                    return CliExit::Error;
                }
            };

            match check_config_environment(&path, probe) {
                Ok(report) => {
                    if !report.auto_teams.is_empty() {
                        let clean_teams: Vec<String> = report
                            .auto_teams
                            .iter()
                            .map(|team| clean_single_line(team))
                            .collect();
                        let _ = writeln!(
                            stdout,
                            "Notice: finish = \"auto\" is enabled for team(s): {} (agents can approve or merge without asking).",
                            clean_teams.join(", ")
                        );
                    }
                    if report.is_healthy() {
                        let _ = writeln!(
                            stdout,
                            "OK: {}",
                            clean_single_line(&report.path.to_string_lossy())
                        );
                        CliExit::Ok
                    } else {
                        for (repo, folder) in &report.missing_repo_folders {
                            let _ = writeln!(
                                stderr,
                                "No folder for {}: {} does not exist.",
                                clean_single_line(repo),
                                clean_single_line(&folder.to_string_lossy())
                            );
                        }
                        for provider in &report.missing_agent_binaries {
                            let _ = writeln!(
                                stderr,
                                "{} needs {} on PATH. Install it or pick another agent.",
                                provider.display_name(),
                                provider.binary_name()
                            );
                        }
                        CliExit::Error
                    }
                }
                Err(err) => {
                    let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
                    CliExit::Error
                }
            }
        }
    }
}

#[cfg(test)]
async fn run_cli_async_with_input(
    args: &[&str],
    env: &CliEnv,
    deps: &SkillRuntimeDeps,
    input: &[u8],
) -> CommandOutput {
    let cli = match Cli::try_parse_from(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            if err.use_stderr() {
                return CommandOutput {
                    exit: CliExit::Usage,
                    stdout: String::new(),
                    stderr: err.to_string(),
                };
            }
            return CommandOutput::ok(err.to_string());
        }
    };

    let mut stdin = io::Cursor::new(input);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let config_override = cli.config.as_deref().or(deps.config_override.as_deref());

    let exit = match cli.command {
        None => {
            let _ = writeln!(stdout, "riposte {}", env!("CARGO_PKG_VERSION"));
            CliExit::Ok
        }
        Some(Command::Config { .. }) => CliExit::Error,
        Some(Command::Skills { action }) => run_skills_command(
            &action,
            env,
            deps.clock.as_ref(),
            &mut stdin,
            &mut stdout,
            &mut stderr,
        ),
        Some(Command::Setup {
            yes,
            scan_dirs,
            skip_skills,
        }) => {
            run_setup_command(
                yes,
                scan_dirs,
                skip_skills,
                config_override,
                env,
                &deps.store,
                deps.reader.as_ref(),
                deps.runner.as_ref(),
                deps.agent_env.as_ref(),
                deps.clock.as_ref(),
                &mut stdin,
                &mut stdout,
                &mut stderr,
            )
            .await
        }
        Some(Command::Doctor) => {
            run_doctor_command(
                config_override,
                env,
                deps.runner.as_ref(),
                deps.agent_env.as_ref(),
                &mut stdout,
                &mut stderr,
            )
            .await
        }
        Some(other) => {
            execute_skill_command(other, deps, env, &mut stdin, &mut stdout, &mut stderr).await
        }
    };

    CommandOutput {
        exit,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

#[cfg(test)]
async fn run_cli_async(args: &[&str], env: &CliEnv, deps: &SkillRuntimeDeps) -> CommandOutput {
    run_cli_async_with_input(args, env, deps, b"").await
}

fn spawn_signal_watcher(cancel: CancellationToken) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            if let Ok(mut sigterm) = signal(SignalKind::terminate()) {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        cancel.cancel();
                    }
                    _ = sigterm.recv() => {
                        cancel.cancel();
                    }
                }
            } else {
                let _ = tokio::signal::ctrl_c().await;
                cancel.cancel();
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
            cancel.cancel();
        }
    });
}

#[allow(clippy::too_many_lines)]
fn run_dashboard_command(
    demo: bool,
    config_override: Option<&Path>,
    env: &CliEnv,
    stderr: &mut dyn Write,
) -> CliExit {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "failed to start async runtime: {}",
                clean_single_line(&err.to_string())
            );
            return CliExit::Error;
        }
    };

    runtime.block_on(async {
        let cancel = CancellationToken::new();
        spawn_signal_watcher(cancel.clone());
        let runner: Arc<dyn ProgramRunner> = Arc::new(SystemProgramRunner);
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let probe = TtyProbe::system().probe();
        let capabilities = probe.capabilities;
        let pending_osc = probe.pending_osc;
        let host: Arc<dyn TerminalHost> = Arc::new(SystemTerminalHost::stdout(
            capabilities.clone(),
            runner.clone(),
            clock.clone(),
        ));

        if demo {
            let backend: Arc<dyn UiBackend> = Arc::new(DemoBackend::new());
            return match run_tui_with_reply_guard(
                backend,
                host,
                runner,
                capabilities,
                TimeZone::UTC,
                pending_osc,
                cancel,
            )
            .await
            {
                Ok(()) => CliExit::Ok,
                Err(err) => {
                    let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
                    CliExit::Error
                }
            };
        }

        let config_path = match resolve_config_path_with_env(
            config_override,
            env.xdg_config_home.as_deref(),
            env.home.as_deref(),
        ) {
            Ok(path) => path,
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                return CliExit::Error;
            }
        };
        let reloader = match ConfigReloader::load(&config_path) {
            Ok(r) => r,
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
                let _ = writeln!(stderr, "Run `riposte setup` to create or fix config.toml.");
                return CliExit::Error;
            }
        };
        let store = match SqliteStore::open_with_env(
            None,
            env.xdg_data_home.as_deref(),
            env.home.as_deref(),
        )
        .await
        {
            Ok(store) => store,
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                return CliExit::Error;
            }
        };
        let refresh_meta = store.load_refresh_metadata().await.unwrap_or_default();
        let initial_viewer =
            restore_viewer_from_metadata(&build_initial_viewer(env), &refresh_meta);
        let reader: Arc<dyn GitHubReader> = Arc::new(GhCliReader::new(runner.clone()));
        let agent_env: Arc<dyn AgentEnvProbe> = Arc::new(SystemAgentEnvProbe);
        let tz = TimeZone::system();
        let mut options = LiveBackendOptions::new(
            store,
            reloader,
            reader,
            runner.clone(),
            agent_env,
            host.clone(),
            clock,
            tz.clone(),
        );
        options.initial_viewer = initial_viewer;
        let backend: Arc<dyn UiBackend> = match LiveBackend::start(options).await {
            Ok(live) => Arc::new(live),
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
                return CliExit::Error;
            }
        };

        match run_tui_with_reply_guard(backend, host, runner, capabilities, tz, pending_osc, cancel)
            .await
        {
            Ok(()) => CliExit::Ok,
            Err(err) => {
                let _ = writeln!(stderr, "{}", clean_multiline(&err.to_string()));
                CliExit::Error
            }
        }
    })
}

#[allow(clippy::too_many_lines)]
fn main() -> ExitCode {
    let env = CliEnv::from_process();
    let probe = SystemConfigEnvProbe;
    let mut stdin = io::BufReader::new(io::stdin());
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();

    let cli = match Cli::try_parse_from(std::env::args_os()) {
        Ok(parsed) => parsed,
        Err(err) => {
            if err.use_stderr() {
                let _ = write!(stderr, "{err}");
                return CliExit::Usage.into();
            }
            let _ = write!(stdout, "{err}");
            return CliExit::Ok.into();
        }
    };

    let code = match cli.command {
        None => run_dashboard_command(cli.demo, cli.config.as_deref(), &env, &mut stderr),
        Some(Command::Config { action }) => run_config_command(
            action,
            cli.config.as_deref(),
            &env,
            &probe,
            &mut stdout,
            &mut stderr,
        ),
        Some(Command::Skills { action }) => {
            let clock = SystemClock;
            run_skills_command(&action, &env, &clock, &mut stdin, &mut stdout, &mut stderr)
        }
        Some(Command::Setup {
            yes,
            scan_dirs,
            skip_skills,
        }) => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "failed to start async runtime: {}",
                        clean_single_line(&err.to_string())
                    );
                    return CliExit::Error.into();
                }
            };
            runtime.block_on(async {
                let store = match SqliteStore::open_with_env(
                    None,
                    env.xdg_data_home.as_deref(),
                    env.home.as_deref(),
                )
                .await
                {
                    Ok(store) => store,
                    Err(err) => {
                        let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                        return CliExit::Error;
                    }
                };
                let runner = Arc::new(SystemProgramRunner);
                let reader = GhCliReader::new(runner.clone());
                let agent_env = SystemAgentEnvProbe;
                let clock = SystemClock;
                run_setup_command(
                    yes,
                    scan_dirs,
                    skip_skills,
                    cli.config.as_deref(),
                    &env,
                    &store,
                    &reader,
                    runner.as_ref(),
                    &agent_env,
                    &clock,
                    &mut stdin,
                    &mut stdout,
                    &mut stderr,
                )
                .await
            })
        }
        Some(Command::Doctor) => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "failed to start async runtime: {}",
                        clean_single_line(&err.to_string())
                    );
                    return CliExit::Error.into();
                }
            };
            let runner = SystemProgramRunner;
            let agent_env = SystemAgentEnvProbe;
            runtime.block_on(run_doctor_command(
                cli.config.as_deref(),
                &env,
                &runner,
                &agent_env,
                &mut stdout,
                &mut stderr,
            ))
        }
        Some(Command::List {
            json,
            team,
            demo: true,
            ..
        }) => {
            let backend = DemoBackend::new();
            let snap = backend.current_snapshot();
            render_list_snapshot(&snap, json, team.as_deref(), &mut stdout, &mut stderr)
        }
        Some(Command::Week {
            iso_week,
            report,
            json,
            demo: true,
        }) => {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "failed to start async runtime: {}",
                        clean_single_line(&err.to_string())
                    );
                    return CliExit::Error.into();
                }
            };
            let cli_env = CliEnv::from_process();
            runtime.block_on(run_week_demo_command(
                iso_week.as_deref(),
                report,
                json,
                &cli_env,
                &mut stdout,
                &mut stderr,
            ))
        }
        Some(Command::Palette {
            action: PaletteAction::List { json, demo: true },
        }) => {
            let backend = DemoBackend::new();
            let snap = backend.current_snapshot();
            let active_items = snap.active_items();
            render_palette_items(&active_items, json, &mut stdout, &mut stderr)
        }
        Some(Command::Palette {
            action: PaletteAction::Choose { pr, demo: true },
        }) => match parse_pr_arg(&pr) {
            Ok(pr_key) => run_palette_choose_demo(&pr_key, &mut stdout),
            Err(err) => CommandOutput::from_flow_error(&err).write_to(&mut stdout, &mut stderr),
        },
        Some(Command::Alert { kind }) => {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "failed to start async runtime: {}",
                        clean_single_line(&err.to_string())
                    );
                    return CliExit::Error.into();
                }
            };
            runtime.block_on(async {
                let loaded_cfg = load_optional_config(cli.config.as_deref(), &env);
                let schedule = loaded_cfg
                    .as_ref()
                    .map_or_else(WorkingSchedule::default, |c| c.me.working_schedule());
                let calendar = WorkingCalendar::new(schedule, TimeZone::system());
                let runner: Arc<dyn ProgramRunner> = Arc::new(SystemProgramRunner);
                let clock: Arc<dyn Clock> = Arc::new(SystemClock);
                let host_caps = TtyProbe::system().probe().capabilities;
                let host = SystemTerminalHost::stdout(host_caps, runner, clock.clone());
                run_alert_with_host(
                    kind.unwrap_or_default(),
                    cli.config.as_deref(),
                    &env,
                    &calendar,
                    clock.as_ref(),
                    &host,
                    &mut stdout,
                    &mut stderr,
                )
                .await
            })
        }
        Some(store_cmd) => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = writeln!(
                        stderr,
                        "failed to start async runtime: {}",
                        clean_single_line(&err.to_string())
                    );
                    return CliExit::Error.into();
                }
            };

            runtime.block_on(async {
                let store = match SqliteStore::open_with_env(
                    None,
                    env.xdg_data_home.as_deref(),
                    env.home.as_deref(),
                )
                .await
                {
                    Ok(store) => store,
                    Err(err) => {
                        let _ = writeln!(stderr, "{}", clean_single_line(&err.to_string()));
                        return CliExit::Error;
                    }
                };

                let loaded_cfg = load_optional_config(cli.config.as_deref(), &env);
                let schedule = loaded_cfg
                    .as_ref()
                    .map_or_else(WorkingSchedule::default, |c| c.me.working_schedule());
                let calendar = WorkingCalendar::new(schedule, TimeZone::system());
                let viewer = build_initial_viewer(&env);
                let cancel = CancellationToken::new();
                spawn_signal_watcher(cancel.clone());
                let runner: Arc<dyn ProgramRunner> = Arc::new(SystemProgramRunner);
                let clock: Arc<dyn Clock> = Arc::new(SystemClock);
                let host: Arc<dyn TerminalHost> = if matches!(
                    store_cmd,
                    Command::List { .. }
                        | Command::Palette {
                            action: PaletteAction::List { .. }
                        }
                ) {
                    Arc::new(NoopHost::default())
                } else {
                    let host_caps = TtyProbe::system().probe().capabilities;
                    Arc::new(SystemTerminalHost::stdout(
                        host_caps,
                        runner.clone(),
                        clock.clone(),
                    ))
                };

                let deps = SkillRuntimeDeps {
                    store,
                    reader: Arc::new(GhCliReader::new(runner.clone())),
                    runner,
                    agent_env: Arc::new(SystemAgentEnvProbe),
                    host,
                    clock,
                    cancel,
                    calendar,
                    viewer,
                    config_override: cli.config.clone(),
                    default_provider: loaded_cfg.as_ref().map(|c| c.agent.default),
                    default_finish: None,
                };

                execute_skill_command(store_cmd, &deps, &env, &mut stdin, &mut stdout, &mut stderr)
                    .await
            })
        }
    };

    code.into()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::sync::Mutex;

    use jiff::Timestamp;
    use riposte_app::github::{FixtureReader, RecentPrSummary};
    use riposte_app::host::{HostCapabilities, HostPlatform, RecordingHost};
    use riposte_app::program::{
        BoxFuture, FakeClock, ProgramError, ProgramOutput, ProgramSpec, ProgramStream,
    };
    use riposte_app::store::{HoldDecision, HoldDecisionRequest};
    use riposte_core::pull::{
        CheckConclusion, CheckStatus, Mergeability, PrEvent, PrEventKind, PrKey, PrLifecycleState,
        PullRequest, Review, ReviewVerdict,
    };

    use super::*;

    #[derive(Debug)]
    struct StubProbe {
        home: Option<PathBuf>,
        existing_dirs: BTreeSet<PathBuf>,
        binaries: BTreeSet<String>,
    }

    impl ConfigEnvProbe for StubProbe {
        fn home_dir(&self) -> Option<PathBuf> {
            self.home.clone()
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.existing_dirs.contains(path)
        }

        fn has_binary_on_path(&self, binary: &str) -> bool {
            self.binaries.contains(binary)
        }
    }

    #[derive(Debug, Default)]
    struct StubAgentEnv {
        home: Option<PathBuf>,
        codex_home: Option<PathBuf>,
        xdg_data_home: Option<PathBuf>,
        dirs: BTreeSet<PathBuf>,
        executables: BTreeSet<PathBuf>,
        binaries: BTreeSet<String>,
        vars: BTreeMap<String, String>,
    }

    impl AgentEnvProbe for StubAgentEnv {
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
    struct StubRunner {
        responses: Mutex<BTreeMap<(String, Vec<String>), ProgramOutput>>,
        prefix_responses: Mutex<Vec<(String, Vec<String>, ProgramOutput)>>,
        handoffs: Mutex<Vec<ProgramSpec>>,
        handoff_error: Mutex<Option<String>>,
    }

    impl StubRunner {
        fn set_handoff_error(&self, program: Option<&str>) {
            if let Ok(mut guard) = self.handoff_error.lock() {
                *guard = program.map(str::to_owned);
            }
        }

        fn set(&self, program: &str, args: &[&str], status: i32, stdout: &str, stderr: &str) {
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

        fn set_prefix(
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

        fn handoffs(&self) -> Vec<ProgramSpec> {
            self.handoffs
                .lock()
                .map_or_else(|_| Vec::new(), |g| g.clone())
        }
    }

    impl ProgramRunner for StubRunner {
        fn run<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async move {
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
                if let Ok(mut list) = self.handoffs.lock() {
                    list.push(spec.clone());
                }
                if let Ok(guard) = self.handoff_error.lock()
                    && let Some(prog) = guard.as_ref()
                {
                    return Err(ProgramError::BinaryNotFound {
                        program: prog.clone(),
                    });
                }
                Ok(0)
            })
        }
    }

    fn run_sync_cli<I, T>(
        args: I,
        env: &CliEnv,
        probe: &dyn ConfigEnvProbe,
        stdout: &mut dyn Write,
        stderr: &mut dyn Write,
    ) -> CliExit
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let cli = match Cli::try_parse_from(args) {
            Ok(parsed) => parsed,
            Err(err) => {
                if err.use_stderr() {
                    let _ = write!(stderr, "{err}");
                    return CliExit::Usage;
                }
                let _ = write!(stdout, "{err}");
                return CliExit::Ok;
            }
        };
        match cli.command {
            None => {
                let _ = writeln!(stdout, "riposte {}", env!("CARGO_PKG_VERSION"));
                CliExit::Ok
            }
            Some(Command::Config { action }) => {
                run_config_command(action, cli.config.as_deref(), env, probe, stdout, stderr)
            }
            Some(_) => CliExit::Error,
        }
    }

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).expect("valid timestamp")
    }

    fn sha(ch: char) -> String {
        std::iter::repeat_n(ch, 40).collect()
    }

    fn sample_ready_pr(slug: &str, head_sha: &str, now: Timestamp) -> PullRequest {
        PullRequest {
            key: PrKey::parse(slug).expect("valid key"),
            title: "WEB-311 Mark \x1b[31mmonths\x1b[0m held".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: PrLifecycleState::Open,
            created_at: ts(now.as_second() - 3_600),
            updated_at: now,
            ready_at: Some(ts(now.as_second() - 3_600)),
            merged_at: None,
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: head_sha.to_owned(),
            head_pushed_at: Some(ts(now.as_second() - 1_200)),
            checks: Some(vec![CheckStatus::required("ci", CheckConclusion::Passing)]),
            mergeability: Mergeability::Mergeable,
            review_decision: None,
            required_approvals: 1,
            reviews: vec![Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(now.as_second() - 600),
                is_bot: false,
                commit_sha: Some(head_sha.to_owned()),
            }],
            review_requests: Vec::new(),
            review_requests_total: None,
            review_requests_truncated: false,
            resolved_threads: 2,
            total_threads: 2,
            review_threads: Vec::new(),
            threads_truncated: false,
            reviews_truncated: false,
            repo_merge_methods: None,
            merge_queue_enabled: false,
            in_merge_queue: false,
            viewer_permission: None,
            author_association: None,
            is_cross_repository: false,
            timeline: vec![
                PrEvent {
                    id: "ev-1".to_owned(),
                    at: ts(now.as_second() - 1_800),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "Mina".to_owned(),
                        verdict: ReviewVerdict::ChangesRequested,
                        is_bot: false,
                        points_raised: 2,
                    },
                },
                PrEvent {
                    id: "ev-2".to_owned(),
                    at: ts(now.as_second() - 1_200),
                    kind: PrEventKind::CommitPushed {
                        sha: head_sha.to_owned(),
                        author: "jonas".to_owned(),
                    },
                },
                PrEvent {
                    id: "ev-3".to_owned(),
                    at: ts(now.as_second() - 600),
                    kind: PrEventKind::ReviewSubmitted {
                        author: "Mina".to_owned(),
                        verdict: ReviewVerdict::Approved,
                        is_bot: false,
                        points_raised: 0,
                    },
                },
            ],
        }
    }

    async fn test_deps(dir: &Path, now: Timestamp) -> (SkillRuntimeDeps, FixtureReader) {
        let store = SqliteStore::open(dir.join("riposte.db"))
            .await
            .expect("open store");
        let reader = FixtureReader::new(Viewer::new("jonas"));
        let deps = SkillRuntimeDeps {
            store,
            reader: Arc::new(reader.clone()),
            runner: Arc::new(StubRunner::default()),
            agent_env: Arc::new(StubAgentEnv::default()),
            host: Arc::new(RecordingHost::new(HostCapabilities {
                platform: HostPlatform::MacOs,
                ..HostCapabilities::default()
            })),
            clock: Arc::new(FakeClock::new(now)),
            cancel: CancellationToken::new(),
            calendar: WorkingCalendar::default_in(TimeZone::UTC),
            viewer: Viewer::new("jonas"),
            config_override: None,
            default_provider: Some(AgentProvider::Claude),
            default_finish: None,
        };
        (deps, reader)
    }

    #[test]
    fn config_docs_prints_embedded_configuration_guide() {
        let env = CliEnv::default();
        let probe = StubProbe {
            home: None,
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_sync_cli(
            ["riposte", "config", "docs"],
            &env,
            &probe,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExit::Ok);
        assert_eq!(err, Vec::<u8>::new());
        let text = String::from_utf8(out).expect("utf8 stdout");
        assert!(text.contains("# Configuration"));
        assert!(text.contains("owners = [\"acme\"]"));
    }

    #[test]
    fn config_path_respects_xdg_and_explicit_override() {
        let env = CliEnv {
            xdg_config_home: Some(OsString::from("/tmp/xdg-riposte")),
            xdg_data_home: None,
            home: Some(OsString::from("/home/mina")),
            codex_home: None,
            vars: BTreeMap::new(),
        };
        let probe = StubProbe {
            home: Some(PathBuf::from("/home/mina")),
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_sync_cli(
            ["riposte", "config", "path"],
            &env,
            &probe,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExit::Ok);
        assert_eq!(
            String::from_utf8(out).expect("utf8").trim(),
            "/tmp/xdg-riposte/riposte/config.toml"
        );

        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let code2 = run_sync_cli(
            [
                "riposte",
                "--config",
                "/custom/config.toml",
                "config",
                "path",
            ],
            &env,
            &probe,
            &mut out2,
            &mut err2,
        );
        assert_eq!(code2, CliExit::Ok);
        assert_eq!(
            String::from_utf8(out2).expect("utf8").trim(),
            "/custom/config.toml"
        );
    }

    #[test]
    fn config_check_highlights_auto_teams_and_reports_errors_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            r#"
owners = ["acme"]

[agent]
default = "claude"

[[team]]
key = "API"
repos = ["acme/api"]
finish = "auto"
agent = "codex"

[[repo]]
name = "acme/api"
folder = "~/code/api"
"#,
        )
        .expect("write valid config");

        let env = CliEnv::default();
        let healthy_probe = StubProbe {
            home: Some(PathBuf::from("/home/mina")),
            existing_dirs: BTreeSet::from([PathBuf::from("/home/mina/code/api")]),
            binaries: BTreeSet::from(["claude".to_owned(), "codex".to_owned()]),
        };

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_sync_cli(
            [
                "riposte",
                "--config",
                cfg_path.to_str().expect("utf8 path"),
                "config",
                "check",
            ],
            &env,
            &healthy_probe,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExit::Ok);
        assert_eq!(err, Vec::<u8>::new());
        let stdout_s = String::from_utf8(out).expect("utf8");
        assert!(stdout_s.contains("finish = \"auto\""));
        assert!(stdout_s.contains("API"));
        assert!(stdout_s.contains("OK:"));

        let unhealthy_probe = StubProbe {
            home: Some(PathBuf::from("/home/mina")),
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::from(["claude".to_owned()]),
        };
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let code2 = run_sync_cli(
            [
                "riposte",
                "--config",
                cfg_path.to_str().expect("utf8 path"),
                "config",
                "check",
            ],
            &env,
            &unhealthy_probe,
            &mut out2,
            &mut err2,
        );
        assert_eq!(code2, CliExit::Error);
        let stderr_s = String::from_utf8(err2).expect("utf8");
        assert!(stderr_s.contains("No folder for acme/api"));
        assert!(stderr_s.contains("Codex needs codex on PATH"));

        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[me]\nrespond_witin = \"8h\"\n",
        )
        .expect("write typo config");
        let mut out3 = Vec::new();
        let mut err3 = Vec::new();
        let code3 = run_sync_cli(
            [
                "riposte",
                "--config",
                cfg_path.to_str().expect("utf8 path"),
                "config",
                "check",
            ],
            &env,
            &healthy_probe,
            &mut out3,
            &mut err3,
        );
        assert_eq!(code3, CliExit::Error);
        let stderr3 = String::from_utf8(err3).expect("utf8");
        assert!(stderr3.contains("line 3"));
        assert!(stderr3.contains("Did you mean \"respond_within\"?"));
    }

    #[test]
    fn invalid_cli_usage_returns_exit_code_2() {
        let env = CliEnv::default();
        let probe = StubProbe {
            home: None,
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_sync_cli(
            ["riposte", "config", "unknown-subcommand"],
            &env,
            &probe,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExit::Usage);
        assert_ne!(err, Vec::<u8>::new());
    }

    #[test]
    fn config_check_never_emits_terminal_escape_sequences() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        fs::write(&cfg_path, "owners = [\"acme\\u001b[31m\"]\n").expect("write hostile owner");

        let env = CliEnv::default();
        let probe = StubProbe {
            home: Some(PathBuf::from("/home/mina")),
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::from(["claude".to_owned()]),
        };

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_sync_cli(
            [
                "riposte",
                "--config",
                cfg_path.to_str().expect("utf8 path"),
                "config",
                "check",
            ],
            &env,
            &probe,
            &mut out,
            &mut err,
        );
        assert_eq!(code, CliExit::Error);
        assert!(!out.contains(&0x1b));
        assert!(!err.contains(&0x1b));

        let mut out3 = Vec::new();
        let mut err3 = Vec::new();
        let code3 = run_sync_cli(
            [
                "riposte",
                "--config",
                "/tmp/hostile\u{001b}[31m/config.toml",
                "config",
                "path",
            ],
            &env,
            &probe,
            &mut out3,
            &mut err3,
        );
        assert_eq!(code3, CliExit::Ok);
        assert!(!out3.contains(&0x1b));
        assert_eq!(
            String::from_utf8(out3).expect("utf8 stdout").trim(),
            "/tmp/hostile/config.toml"
        );
    }

    #[tokio::test]
    async fn cli_state_and_history_sanitize_output_and_compute_observed_counts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('a');
        let (deps, reader) = test_deps(dir.path(), now).await;
        reader.set_detail(sample_ready_pr("acme/web-app#95", &head, now));

        let mut env = CliEnv::default();
        env.vars
            .insert("CODEX_THREAD_ID".to_owned(), "thread-42".to_owned());

        let state_res = run_cli_async(
            &[
                "riposte",
                "state",
                "https://github.com/acme/web-app/pull/95",
                "--role",
                "author",
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(state_res.exit, CliExit::Ok);
        assert!(!state_res.stdout.as_bytes().contains(&0x1b));
        assert!(state_res.stdout.contains("WEB-311 Mark months held"));
        assert!(state_res.stdout.contains("Ready to merge"));

        let hist_res = run_cli_async(&["riposte", "history", "acme/web-app#95"], &env, &deps).await;
        assert_eq!(hist_res.exit, CliExit::Ok);
        assert!(hist_res.stdout.contains("Rounds: 1"));
        assert!(hist_res.stdout.contains("Approvals: 1"));
    }

    #[tokio::test]
    async fn cli_ask_settled_and_done_manage_questions_and_cleanup() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('a');
        let (deps, reader) = test_deps(dir.path(), now).await;
        reader.set_detail(sample_ready_pr("acme/web-app#95", &head, now));

        let mut env = CliEnv::default();
        env.vars
            .insert("CODEX_THREAD_ID".to_owned(), "thread-42".to_owned());

        let _ = run_cli_async(
            &["riposte", "state", "acme/web-app#95", "--role", "author"],
            &env,
            &deps,
        )
        .await;

        let q_file = dir.path().join("question.toml");
        fs::write(
            &q_file,
            "prompt = \"Include archives?\"\n[[option]]\nid = \"leave-out\"\nlabel = \"Leave them out\"\nrecommended = true\n[[option]]\nid = \"include\"\nlabel = \"Include them\"\n",
        )
        .expect("write question");

        let ask_res = run_cli_async(
            &[
                "riposte",
                "ask",
                "acme/web-app#95",
                "--role",
                "author",
                "--text-file",
                q_file.to_str().expect("utf8 path"),
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(ask_res.exit, CliExit::Ok);
        let q_id = ask_res.stdout.trim().to_owned();
        assert!(q_id.starts_with("q-"));

        assert_eq!(
            run_cli_async(
                &["riposte", "ask", "acme/api#121", "--settled", &q_id],
                &env,
                &deps
            )
            .await
            .exit,
            CliExit::Error
        );
        assert_eq!(
            run_cli_async(
                &["riposte", "ask", "acme/web-app#95", "--settled", &q_id],
                &env,
                &deps
            )
            .await
            .exit,
            CliExit::Ok
        );
        assert_eq!(
            run_cli_async(&["riposte", "done", "acme/web-app#95"], &env, &deps)
                .await
                .exit,
            CliExit::Ok
        );
        assert!(
            deps.store
                .load_seen(PrKey::parse("acme/web-app#95").expect("key"), Role::Author)
                .await
                .expect("seen")
                .is_none()
        );
    }

    #[tokio::test]
    async fn cli_exit_codes_auth_3_usage_2_and_interrupted_130() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let (deps, reader) = test_deps(dir.path(), now).await;
        let env = CliEnv::default();

        reader.set_auth_error(true);
        assert_eq!(
            run_cli_async(
                &["riposte", "state", "acme/web-app#95", "--role", "author"],
                &env,
                &deps,
            )
            .await
            .exit,
            CliExit::AuthRequired
        );
        reader.set_auth_error(false);

        assert_eq!(
            run_cli_async(
                &["riposte", "state", "not-a-pr", "--role", "author"],
                &env,
                &deps,
            )
            .await
            .exit,
            CliExit::Usage
        );

        let plan_file = dir.path().join("hostile-hold.toml");
        fs::write(
            &plan_file,
            "action = \"approve\"\nreview = \"LGTM \\u001b[31mspoof\\u001b[0m\"\n",
        )
        .expect("write hostile plan");
        assert_eq!(
            run_cli_async(
                &[
                    "riposte",
                    "hold",
                    "acme/web-app#95",
                    "--role",
                    "reviewer",
                    "--head",
                    &sha('c'),
                    "--text-file",
                    plan_file.to_str().expect("utf8 path"),
                ],
                &env,
                &deps,
            )
            .await
            .exit,
            CliExit::Usage
        );

        deps.cancel.cancel();
        assert_eq!(
            run_cli_async(
                &["riposte", "watch", "acme/web-app#95", "--role", "author"],
                &env,
                &deps,
            )
            .await
            .exit,
            CliExit::Interrupted
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cli_hold_approves_and_prints_go_full_sha() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('d');
        let (deps, reader) = test_deps(dir.path(), now).await;
        reader.set_detail(sample_ready_pr("acme/web-app#95", &head, now));

        let plan_file = dir.path().join("merge-hold.toml");
        fs::write(
            &plan_file,
            r#"
impact = "Deploys web-app after merge"

[merge]
method = "squash"
base_branch = "main"
summary = "Squash WEB-311 into main."
"#,
        )
        .expect("write merge plan");

        let env = CliEnv::default();
        let store_for_user = deps.store.clone();
        let head_for_user = head.clone();
        let plan_arg = plan_file.to_str().expect("utf8 path").to_owned();

        let hold_args = [
            "riposte",
            "hold",
            "acme/web-app#95",
            "--role",
            "author",
            "--head",
            &head,
            "--text-file",
            &plan_arg,
        ];
        let hold_fut = run_cli_async(&hold_args, &env, &deps);

        let user_fut = async move {
            let hold = loop {
                let holds = store_for_user
                    .load_open_holds()
                    .await
                    .expect("load open holds");
                if let Some(found) = holds.into_iter().find(|h| h.verification.can_confirm()) {
                    break found;
                }
                tokio::task::yield_now().await;
            };
            let res = store_for_user
                .decide_hold(
                    HoldDecisionRequest {
                        hold_id: hold.id,
                        revision: hold.revision,
                        session_id: hold.session_id,
                        pr_key: hold.pr_key,
                        head_sha: head_for_user,
                        decision: HoldDecision::Go,
                    },
                    ts(now.as_second() + 1),
                )
                .await
                .expect("decide hold");
            assert!(matches!(
                res,
                riposte_app::store::HoldDecisionOutcome::Accepted(_)
            ));
            tokio::time::advance(std::time::Duration::from_secs(2)).await;
        };

        let (res, ()) = tokio::join!(hold_fut, user_fut);
        assert_eq!(res.exit, CliExit::Ok);
        assert_eq!(res.stderr, "");
        assert_eq!(res.stdout.trim(), format!("GO {head}"));
    }

    #[tokio::test]
    async fn cli_state_resolves_viewer_via_reader_when_env_unset_and_exits_3_on_auth_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('e');
        let (mut deps, reader) = test_deps(dir.path(), now).await;

        let env = CliEnv::default();
        deps.viewer = build_initial_viewer(&env);
        assert_eq!(deps.viewer.login, "");

        reader.set_viewer(Viewer::with_teams("aiko", vec!["platform".to_owned()]));
        let mut pr = sample_ready_pr("acme/web-app#95", &head, now);
        pr.author = "Mina".to_owned();
        pr.reviews.clear();
        pr.review_requests = vec![riposte_core::pull::ReviewRequest::Team {
            team_slug: "platform".to_owned(),
            requested_at: Some(now),
        }];
        reader.set_detail(pr);

        let res = run_cli_async(
            &["riposte", "state", "acme/web-app#95", "--role", "reviewer"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(res.exit, CliExit::Ok);
        assert!(res.stdout.contains("Your team was asked to review"));
        assert_eq!(reader.viewer_calls(), 1);

        reader.set_auth_error(true);
        let auth_res = run_cli_async(
            &["riposte", "state", "acme/web-app#95", "--role", "reviewer"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(auth_res.exit, CliExit::AuthRequired);
    }

    #[tokio::test]
    async fn cli_watch_rejects_overflowing_max_hours_with_exit_2_and_viewer_ignores_issue_prefixes()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let (deps, _reader) = test_deps(dir.path(), now).await;

        let env = CliEnv::default();
        let initial_viewer = build_initial_viewer(&env);
        assert_eq!(initial_viewer.teams, Vec::<String>::new());

        let res = run_cli_async(
            &[
                "riposte",
                "watch",
                "acme/web-app#95",
                "--role",
                "reviewer",
                "--max-hours",
                "18446744073709551615",
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(res.exit, CliExit::Usage);
        assert!(res.stderr.contains("--max-hours"));
    }

    #[tokio::test]
    async fn cli_skills_install_status_hand_edit_and_state_mismatch_hint() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let (deps, reader) = test_deps(dir.path(), now).await;
        reader.set_detail(sample_ready_pr("acme/web-app#95", &sha('a'), now));

        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.into_os_string()),
            ..CliEnv::default()
        };

        // 1. Fresh install for Claude.
        let inst = run_cli_async(
            &["riposte", "skills", "install", "--agent", "claude"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(inst.exit, CliExit::Ok);
        assert!(inst.stdout.contains("4 installed"));

        // 2. Status shows up to date.
        let status = run_cli_async(
            &["riposte", "skills", "status", "--agent", "claude"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(status.exit, CliExit::Ok);
        assert!(status.stdout.contains("up to date"));

        // 3. Hand-edit /attack with older version -> state emits non-fatal stderr hint while
        // preserving clean stdout and exit 0!
        let attack_file = home.join(".claude/skills/attack/SKILL.md");
        fs::write(
            &attack_file,
            "---\nname: attack\nmetadata:\n  riposte-version: \"0.0.9\"\n---\n\n# Custom\n",
        )
        .expect("write hand edit");

        let state_res = run_cli_async(
            &[
                "riposte",
                "state",
                "acme/web-app#95",
                "--role",
                "author",
                "--agent",
                "claude",
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(state_res.exit, CliExit::Ok);
        assert!(state_res.stdout.contains("WEB-311"));
        assert!(state_res.stderr.contains("Hint:"));
        assert!(state_res.stderr.contains("0.0.9"));

        // 4. Declining hand-edit overwrite shows diff and leaves file untouched.
        let declined = run_cli_async_with_input(
            &["riposte", "skills", "install", "--agent", "claude"],
            &env,
            &deps,
            b"n\n",
        )
        .await;
        assert_eq!(declined.exit, CliExit::Ok);
        assert!(declined.stdout.contains("Hand-edited skill detected"));
        assert!(declined.stdout.contains("-# Custom"));
        assert!(declined.stdout.contains("1 skipped"));

        // 5. Confirming overwrite saves a timestamped .bak backup.
        let accepted = run_cli_async_with_input(
            &["riposte", "skills", "install", "--agent", "claude"],
            &env,
            &deps,
            b"y\n",
        )
        .await;
        assert_eq!(accepted.exit, CliExit::Ok);
        assert!(accepted.stdout.contains("1 replaced with backup"));
    }

    #[tokio::test]
    async fn cli_start_sessions_go_and_stop_with_confirmation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/web-app");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n",
        )
        .expect("write config");

        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let runner = Arc::new(StubRunner::default());
        runner.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set_prefix("claude", &["--bg"], 0, "bg-sess-95\n", "");
        runner.set("claude", &["stop", "bg-sess-95"], 0, "", "");

        let agent_env = Arc::new(StubAgentEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned()]),
            ..StubAgentEnv::default()
        });

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.runner = runner.clone();
        deps.agent_env = agent_env;
        deps.config_override = Some(cfg_path);
        reader.set_detail(sample_ready_pr("acme/web-app#95", &sha('b'), now));

        // Install embedded skills so Claude passes pre-launch readiness.
        let inst = run_cli_async(
            &["riposte", "skills", "install", "--agent", "claude", "--yes"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(inst.exit, CliExit::Ok);

        // Start defend (background Claude) -> succeeds.
        let started = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95", "--auto"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(started.exit, CliExit::Ok);
        assert!(started.stdout.contains("Started Claude"));
        assert!(started.stdout.contains("auto"));

        // Sessions lists the active session.
        let list = run_cli_async(&["riposte", "sessions"], &env, &deps).await;
        assert_eq!(list.exit, CliExit::Ok);
        assert!(list.stdout.contains("acme/web-app#95"));
        assert!(list.stdout.contains("Claude"));

        // Go runs interactive handoff (`claude attach bg-sess-95`).
        let go = run_cli_async(&["riposte", "go", "acme/web-app#95"], &env, &deps).await;
        assert_eq!(go.exit, CliExit::Ok);
        let handoffs = runner.handoffs();
        assert_eq!(handoffs.len(), 1);
        assert_eq!(handoffs[0].program, "claude");
        assert_eq!(handoffs[0].args, vec!["attach", "bg-sess-95"]);

        // Stop without --yes when declined leaves session active!
        let stop_declined =
            run_cli_async_with_input(&["riposte", "stop", "acme/web-app#95"], &env, &deps, b"n\n")
                .await;
        assert_eq!(stop_declined.exit, CliExit::Ok);
        assert!(stop_declined.stdout.contains("Cancelled"));
        assert_eq!(
            deps.store
                .load_sessions()
                .await
                .expect("sessions")
                .iter()
                .filter(|s| !s.stopped)
                .count(),
            1
        );

        // Stop with --yes stops the session cleanly.
        let stopped = run_cli_async(
            &["riposte", "stop", "acme/web-app#95", "--yes"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(stopped.exit, CliExit::Ok);
        assert!(stopped.stdout.contains("Stopped Claude"));
        assert_eq!(
            deps.store
                .load_sessions()
                .await
                .expect("sessions")
                .iter()
                .filter(|s| !s.stopped)
                .count(),
            0
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cli_setup_and_doctor_end_to_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let scan_root = home.join("code");
        let repo_dir = scan_root.join("web-app");
        fs::create_dir_all(repo_dir.join(".git")).expect("mkdir .git");
        fs::write(
            repo_dir.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/web-app.git\n",
        )
        .expect("write git config");

        let cfg_path = dir.path().join("xdg/riposte/config.toml");
        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let runner = Arc::new(StubRunner::default());
        runner.set("gh", &["auth", "status"], 0, "Logged in", "");
        runner.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set(
            "git",
            &[
                "-C",
                &repo_dir.to_string_lossy(),
                "rev-parse",
                "--show-toplevel",
            ],
            0,
            &format!("{}\n", repo_dir.to_string_lossy()),
            "",
        );

        let agent_env = Arc::new(StubAgentEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["gh".to_owned(), "git".to_owned(), "claude".to_owned()]),
            ..StubAgentEnv::default()
        });

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.runner = runner.clone();
        deps.agent_env = agent_env;
        deps.config_override = Some(cfg_path.clone());
        reader.set_recent_prs(vec![RecentPrSummary {
            key: PrKey::parse("acme/web-app#95").expect("key"),
            title: "WEB-311 Mark months held".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
        }]);

        // 1. Declining setup writes nothing.
        let declined = run_cli_async_with_input(
            &[
                "riposte",
                "setup",
                "--scan-dir",
                scan_root.to_str().expect("utf8"),
                "--skip-skills",
            ],
            &env,
            &deps,
            b"n\n",
        )
        .await;
        assert_eq!(declined.exit, CliExit::Ok);
        assert!(declined.stdout.contains("Cancelled"));
        assert!(!cfg_path.exists());

        // 2. Running setup --yes writes config.toml and installs skills.
        let applied = run_cli_async(
            &[
                "riposte",
                "setup",
                "--yes",
                "--scan-dir",
                scan_root.to_str().expect("utf8"),
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(applied.exit, CliExit::Ok);
        assert!(cfg_path.is_file());
        assert!(applied.stdout.contains("Saved configuration"));
        assert!(
            !applied.stdout.contains("Preparing Riposte setup..."),
            "setup progress must stay on stderr so stdout remains clean"
        );
        assert!(applied.stderr.contains("Preparing Riposte setup..."));
        assert!(
            applied
                .stderr
                .contains("Checking GitHub pull requests from the last 90 days...")
        );
        assert!(
            applied
                .stderr
                .contains("Scanning local Git repositories...")
        );

        // 3. Doctor reports healthy (exit 0) right after setup!
        let doc_ok = run_cli_async(&["riposte", "doctor"], &env, &deps).await;
        assert_eq!(doc_ok.exit, CliExit::Ok);
        assert!(doc_ok.stdout.contains("Status: Healthy."));

        // 4. Signed-out gh makes doctor exit 3!
        runner.set("gh", &["auth", "status"], 1, "", "not logged in");
        let doc_auth = run_cli_async(&["riposte", "doctor"], &env, &deps).await;
        assert_eq!(doc_auth.exit, CliExit::AuthRequired);
        assert!(doc_auth.stdout.contains("gh auth login"));
    }

    #[tokio::test]
    async fn cli_start_rejects_attack_on_own_pr_and_skills_supports_from_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/web-app");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n",
        )
        .expect("write config");

        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path);
        deps.agent_env = Arc::new(StubAgentEnv {
            home: Some(home.clone()),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned()]),
            ..StubAgentEnv::default()
        });
        // PR authored by viewer `jonas`: `attack` MUST be rejected!
        reader.set_detail(sample_ready_pr("acme/web-app#95", &sha('f'), now));

        let bad_attack = run_cli_async(
            &["riposte", "start", "attack", "acme/web-app#95"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(bad_attack.exit, CliExit::Error);
        assert!(bad_attack.stderr.contains("Attack is for teammate"));

        // Local `--from <dir>` override installs custom dev skills cleanly.
        let dev_skills = dir.path().join("dev-skills");
        for name in ["attack", "defend", "fleche", "riposte"] {
            let sub = dev_skills.join(name);
            fs::create_dir_all(&sub).expect("mkdir dev skill");
            fs::write(
                sub.join("SKILL.md"),
                format!("---\nname: {name}\nmetadata:\n  riposte-version: \"0.9.0-dev\"\n---\n\n# Dev {name}\n"),
            )
            .expect("write dev skill");
        }
        let custom_inst = run_cli_async(
            &[
                "riposte",
                "skills",
                "install",
                "--agent",
                "claude",
                "--from",
                dev_skills.to_str().expect("utf8"),
                "--yes",
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(custom_inst.exit, CliExit::Ok);
        assert!(custom_inst.stdout.contains("4 installed"));
        let installed_content =
            fs::read_to_string(home.join(".claude/skills/attack/SKILL.md")).expect("read");
        assert!(installed_content.contains("0.9.0-dev"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cli_state_and_watch_preserve_auto_finish_and_reject_stopped_session_resurrection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('a');
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/web-app");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n",
        )
        .expect("write config");

        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let runner = Arc::new(StubRunner::default());
        runner.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set_prefix("claude", &["--bg"], 0, "bg-auto-95\n", "");
        runner.set("claude", &["stop", "bg-auto-95"], 0, "", "");

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.runner = runner;
        deps.agent_env = Arc::new(StubAgentEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned()]),
            ..StubAgentEnv::default()
        });
        deps.config_override = Some(cfg_path);
        reader.set_detail(sample_ready_pr("acme/web-app#95", &head, now));

        let _ = run_cli_async(
            &["riposte", "skills", "install", "--agent", "claude", "--yes"],
            &env,
            &deps,
        )
        .await;

        // 1. Start session with `--auto`.
        let started = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95", "--auto"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(started.exit, CliExit::Ok);
        let sess = deps
            .store
            .load_sessions()
            .await
            .expect("sessions")
            .into_iter()
            .next()
            .expect("started session");
        assert_eq!(sess.finish_mode, FinishMode::Auto);

        // 2. Running `state` and `watch` MUST preserve `FinishMode::Auto` (never downgrade to Hold!).
        let st = run_cli_async(
            &[
                "riposte",
                "state",
                "acme/web-app#95",
                "--role",
                "author",
                "--session-id",
                &sess.session_id,
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(st.exit, CliExit::Ok);
        let after_state = deps
            .store
            .load_session(sess.session_id.clone())
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(
            after_state.finish_mode,
            FinishMode::Auto,
            "state must preserve FinishMode::Auto"
        );

        // Make PR merged so `watch` wakes immediately and persists session update.
        let mut merged_pr = sample_ready_pr("acme/web-app#95", &head, ts(now.as_second() + 10));
        merged_pr.state = PrLifecycleState::Merged;
        merged_pr.merged_at = Some(ts(now.as_second() + 10));
        reader.set_detail(merged_pr);

        let wt = run_cli_async(
            &[
                "riposte",
                "watch",
                "acme/web-app#95",
                "--role",
                "author",
                "--session-id",
                &sess.session_id,
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(wt.exit, CliExit::Ok);
        let after_watch = deps
            .store
            .load_session(sess.session_id.clone())
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(
            after_watch.finish_mode,
            FinishMode::Auto,
            "watch must preserve FinishMode::Auto"
        );

        // 3. Stop the session; delayed `state`, `hold`, and `watch` targeting its session_id MUST
        //    fail cleanly and NEVER resurrect the stopped session!
        let stopped = run_cli_async(
            &["riposte", "stop", "acme/web-app#95", "--yes"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(stopped.exit, CliExit::Ok);

        let plan_file = dir.path().join("delayed-hold.toml");
        fs::write(
            &plan_file,
            "action = \"merge\"\nimpact = \"Merge\"\n[merge]\nmethod = \"squash\"\nbase_branch = \"main\"\nsummary = \"Squash into main.\"\n",
        )
        .expect("write plan");

        let delayed_state = run_cli_async(
            &[
                "riposte",
                "state",
                "acme/web-app#95",
                "--role",
                "author",
                "--session-id",
                &sess.session_id,
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(delayed_state.exit, CliExit::Error);

        let delayed_watch = run_cli_async(
            &[
                "riposte",
                "watch",
                "acme/web-app#95",
                "--role",
                "author",
                "--session-id",
                &sess.session_id,
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(delayed_watch.exit, CliExit::Error);

        let delayed_hold = run_cli_async(
            &[
                "riposte",
                "hold",
                "acme/web-app#95",
                "--role",
                "author",
                "--head",
                &head,
                "--text-file",
                plan_file.to_str().expect("utf8"),
                "--session-id",
                &sess.session_id,
            ],
            &env,
            &deps,
        )
        .await;
        assert_eq!(delayed_hold.exit, CliExit::Error);

        let final_sess = deps
            .store
            .load_session(sess.session_id)
            .await
            .expect("load")
            .expect("exists");
        assert!(
            final_sess.stopped,
            "delayed skill commands must never resurrect a stopped session"
        );
    }

    #[tokio::test]
    async fn cli_start_fails_closed_on_merged_pr_and_auth_required_viewer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('a');
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/web-app");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n",
        )
        .expect("write config");

        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.viewer = Viewer::new("");
        deps.config_override = Some(cfg_path);
        deps.agent_env = Arc::new(StubAgentEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned()]),
            ..StubAgentEnv::default()
        });

        // 1. Merged PR cached in SQLite MUST be rejected even when viewer lookup would fail!
        let mut merged_pr = sample_ready_pr("acme/web-app#95", &head, now);
        merged_pr.state = PrLifecycleState::Merged;
        deps.store
            .upsert_snapshot(riposte_app::store::StoredSnapshot {
                pr: merged_pr,
                overview_fingerprint: "fp-merged".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("cache merged pr");
        reader.set_auth_error(true);

        let merged_res = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(merged_res.exit, CliExit::Error);
        assert!(merged_res.stderr.contains("no longer open"));

        // 2. Open PR with AuthRequired viewer lookup MUST exit 3 for both defend and attack!
        let open_pr = sample_ready_pr("acme/web-app#96", &head, now);
        deps.store
            .upsert_snapshot(riposte_app::store::StoredSnapshot {
                pr: open_pr,
                overview_fingerprint: "fp-open".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("cache open pr");

        let defend_auth = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#96"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(defend_auth.exit, CliExit::AuthRequired);

        let attack_auth = run_cli_async(
            &["riposte", "start", "attack", "acme/web-app#96"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(attack_auth.exit, CliExit::AuthRequired);

        // 3. Uncached fleche with AuthRequired MUST also exit 3 (fail closed)!
        let fleche_auth = run_cli_async(
            &["riposte", "start", "fleche", "acme/web-app#97"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(fleche_auth.exit, CliExit::AuthRequired);
        assert_eq!(deps.store.load_sessions().await.expect("sessions").len(), 0);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cli_start_and_setup_respect_rolling_graphql_budget_and_record_consumed_points() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('b');
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let scan_root = home.join("code");
        let repo_dir = scan_root.join("web-app");
        fs::create_dir_all(repo_dir.join(".git")).expect("mkdir .git");
        fs::write(
            repo_dir.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/web-app.git\n",
        )
        .expect("write git config");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"claude\"\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n",
        )
        .expect("write cfg");

        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let runner = Arc::new(StubRunner::default());
        runner.set("claude", &["auth", "status"], 0, "{\"loggedIn\":true}", "");
        runner.set_prefix("claude", &["--bg"], 0, "bg-budget-95\n", "");

        let agent_env = Arc::new(StubAgentEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["claude".to_owned()]),
            ..StubAgentEnv::default()
        });

        // 1. Exhausted rolling budget (500/500): neither setup nor start invokes GitHub!
        let (mut deps_full, reader_full) = test_deps(&dir.path().join("full"), now).await;
        deps_full.viewer = Viewer::new("");
        deps_full.runner = runner.clone();
        deps_full.agent_env = agent_env.clone();
        deps_full.config_override = Some(cfg_path.clone());
        reader_full.set_detail(sample_ready_pr("acme/web-app#95", &head, now));
        let _ = deps_full
            .store
            .reserve_graphql_points(now, 500, false, false)
            .await
            .expect("exhaust budget");

        let setup_deferred = run_cli_async(
            &[
                "riposte",
                "setup",
                "--yes",
                "--skip-skills",
                "--scan-dir",
                scan_root.to_str().expect("utf8"),
            ],
            &env,
            &deps_full,
        )
        .await;
        assert_eq!(setup_deferred.exit, CliExit::Ok);
        assert_eq!(reader_full.recent_prs_calls(), 0);

        let start_deferred = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95"],
            &env,
            &deps_full,
        )
        .await;
        assert_eq!(start_deferred.exit, CliExit::Error);
        assert_eq!(reader_full.recorded_detail_batches().len(), 0);
        assert_eq!(reader_full.viewer_calls(), 0);

        // 2. Fresh store: start records detail (1 pt) + viewer/teams (2 pts) = 3 pts, and setup records its cost.
        let (mut deps_ok, reader_ok) = test_deps(&dir.path().join("ok"), now).await;
        deps_ok.viewer = Viewer::new("");
        deps_ok.runner = runner;
        deps_ok.agent_env = agent_env;
        deps_ok.config_override = Some(cfg_path);
        reader_ok.set_viewer(Viewer::with_teams("jonas", vec!["web".to_owned()]));
        reader_ok.set_viewer_cost(2);
        reader_ok.set_recent_prs_cost(2);
        reader_ok.set_detail(sample_ready_pr("acme/web-app#95", &head, now));

        let _ = run_cli_async(
            &["riposte", "skills", "install", "--agent", "claude", "--yes"],
            &env,
            &deps_ok,
        )
        .await;

        let started = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95"],
            &env,
            &deps_ok,
        )
        .await;
        assert_eq!(started.exit, CliExit::Ok);
        assert_eq!(
            deps_ok
                .store
                .graphql_budget_used(now)
                .await
                .expect("budget after start"),
            3,
            "start must record 1 detail pt + 2 viewer/teams pts"
        );

        let setup_ok = run_cli_async(
            &[
                "riposte",
                "setup",
                "--yes",
                "--skip-skills",
                "--scan-dir",
                scan_root.to_str().expect("utf8"),
            ],
            &env,
            &deps_ok,
        )
        .await;
        assert_eq!(setup_ok.exit, CliExit::Ok);
        assert_eq!(reader_ok.recent_prs_calls(), 1);
        assert_eq!(
            deps_ok
                .store
                .graphql_budget_used(now)
                .await
                .expect("budget after setup"),
            5,
            "setup must record 2 recent-PR discovery pts on top of start's 3 pts"
        );
    }

    #[tokio::test]
    async fn cli_start_releases_reservation_when_interactive_handoff_spawn_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_766_320_000);
        let head = sha('c');
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let repo_dir = home.join("code/web-app");
        fs::create_dir_all(&repo_dir).expect("mkdir repo");

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\ndefault = \"codex\"\n[[repo]]\nname = \"acme/web-app\"\nfolder = \"~/code/web-app\"\n",
        )
        .expect("write config");

        let env = CliEnv {
            home: Some(home.clone().into_os_string()),
            xdg_data_home: Some(data.clone().into_os_string()),
            ..CliEnv::default()
        };

        let runner = Arc::new(StubRunner::default());
        runner.set("codex", &["login", "status"], 0, "Logged in", "");
        runner.set_handoff_error(Some("codex"));

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.runner = runner.clone();
        deps.agent_env = Arc::new(StubAgentEnv {
            home: Some(home),
            xdg_data_home: Some(data),
            dirs: BTreeSet::from([repo_dir]),
            binaries: BTreeSet::from(["codex".to_owned()]),
            ..StubAgentEnv::default()
        });
        deps.config_override = Some(cfg_path);
        reader.set_detail(sample_ready_pr("acme/web-app#95", &head, now));

        let _ = run_cli_async(
            &["riposte", "skills", "install", "--agent", "codex", "--yes"],
            &env,
            &deps,
        )
        .await;

        // 1. Interactive handoff spawn failure MUST release the SQLite reservation!
        let failed = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(failed.exit, CliExit::Error);
        assert_eq!(
            deps.store.load_sessions().await.expect("sessions").len(),
            0,
            "no phantom active session may remain after interactive spawn failure"
        );

        // 2. Subsequent retry launches cleanly without hitting a phantom session!
        runner.set_handoff_error(None);
        let retried = run_cli_async(
            &["riposte", "start", "defend", "acme/web-app#95"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(retried.exit, CliExit::Ok);
        assert!(retried.stdout.contains("Launching Codex"));
        assert_eq!(deps.store.load_sessions().await.expect("sessions").len(), 1);
    }

    #[tokio::test]
    async fn cli_list_demo_plain_json_team_filter_and_unknown_team_exit_2() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let (deps, reader) = test_deps(dir.path(), now).await;
        let env = CliEnv::default();

        // 1. Plain demo output follows exact dashboard group order.
        let plain = run_cli_async(&["riposte", "list", "--demo"], &env, &deps).await;
        assert_eq!(plain.exit, CliExit::Ok);
        assert_eq!(
            reader.overview_calls(),
            0,
            "--demo must make zero GitHub calls"
        );
        let pos_needs = plain
            .stdout
            .find("Needs you (3)")
            .expect("Needs you heading");
        let pos_agent = plain
            .stdout
            .find("Delegated (2)")
            .expect("Delegated heading");
        let pos_wait = plain.stdout.find("Waiting (2)").expect("Waiting heading");
        let pos_done = plain
            .stdout
            .find("Done today (6)")
            .expect("Done today heading");
        assert!(pos_needs < pos_agent && pos_agent < pos_wait && pos_wait < pos_done);
        assert!(plain.stdout.contains("acme/web-app#95"));
        assert!(plain.stdout.contains("Overdue"));
        assert!(plain.stdout.contains("by you"));
        assert!(plain.stdout.contains("by @Mina"));
        assert!(plain.stdout.contains("by bot"));
        assert!(
            plain
                .stdout
                .contains("Waiting for Mina \u{00B7} 2 threads resolved \u{00B7} Grok")
        );
        assert!(plain.stdout.contains("by @Aiko \u{00B7} Merged "));
        assert!(
            !plain.stdout.contains("Grok is watching"),
            "plain list should use concise provider activity under Delegated:\n{}",
            plain.stdout
        );

        // 2. JSON demo output is valid structured JSON with teams, items, done_today, demo=true,
        //    preserving existing fields while adding `row_status`, `mergeability`, `thread_summary`.
        let json_out = run_cli_async(&["riposte", "list", "--demo", "--json"], &env, &deps).await;
        assert_eq!(json_out.exit, CliExit::Ok);
        let parsed: serde_json::Value = serde_json::from_str(&json_out.stdout).expect("valid JSON");
        assert_eq!(parsed["demo"], json!(true));
        assert_eq!(parsed["offline"], json!(false));
        assert_eq!(parsed["teams"].as_array().expect("teams").len(), 3);
        let items = parsed["items"].as_array().expect("items");
        assert_eq!(items.len(), 7);
        assert_eq!(
            parsed["done_today"].as_array().expect("done_today").len(),
            6
        );
        let web98 = items
            .iter()
            .find(|i| i["pr"] == json!("acme/web-app#98"))
            .expect("web-app#98 in json");
        assert_eq!(web98["mergeability"], json!("blocked"));
        assert_eq!(web98["row_status"]["primary"], json!("Waiting for Mina"));
        assert_eq!(
            web98["row_status"]["secondary"],
            json!("2 threads resolved")
        );
        assert_eq!(web98["row_status"]["activity"], json!("Grok"));
        assert_eq!(web98["thread_summary"]["total"], json!(2));
        assert_eq!(web98["thread_summary"]["resolved"], json!(2));
        assert_eq!(web98["thread_summary"]["complete"], json!(true));
        assert!(web98["overview_facts"].is_array());

        // 3. Case-insensitive --team filter keeps only matching team PRs.
        let web_only = run_cli_async(
            &["riposte", "list", "--demo", "--team", "web", "--json"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(web_only.exit, CliExit::Ok);
        let web_json: serde_json::Value =
            serde_json::from_str(&web_only.stdout).expect("valid JSON");
        for item in web_json["items"].as_array().expect("web items") {
            assert_eq!(item["team"], json!("WEB"));
        }

        // 4. Unknown --team returns exit code 2.
        let bad_team = run_cli_async(
            &["riposte", "list", "--demo", "--team", "UNKNOWN"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(bad_team.exit, CliExit::Usage);
        assert!(bad_team.stderr.contains("Unknown team"));
    }

    #[tokio::test]
    async fn cli_list_known_uses_cache_only_and_sanitizes_hostile_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let head = sha('d');
        let (deps, reader) = test_deps(dir.path(), now).await;
        let env = CliEnv::default();

        let mut hostile_pr = sample_ready_pr("acme/web-app#95", &head, now);
        hostile_pr.title = "\x1b[31mWEB-311\x1b[0m \u{202E}Spoofed\ttitle".to_owned();
        deps.store
            .upsert_snapshot(riposte_app::store::StoredSnapshot {
                pr: hostile_pr,
                overview_fingerprint: "fp-hostile".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed cache");

        let out = run_cli_async(&["riposte", "list", "--known"], &env, &deps).await;
        assert_eq!(out.exit, CliExit::Ok);
        assert_eq!(
            reader.overview_calls(),
            0,
            "--known MUST make zero GitHub calls"
        );
        assert!(out.stdout.contains("WEB-311 Spoofed title"));
        assert!(!out.stdout.contains('\x1b'));
        assert!(!out.stdout.contains('\u{202E}'));
    }

    #[tokio::test]
    async fn cli_list_live_propagates_auth_required_exit_3() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let cfg_path = dir.path().join("config.toml");
        fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write cfg");

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path);
        reader.set_auth_error(true);

        let out = run_cli_async(&["riposte", "list"], &CliEnv::default(), &deps).await;
        assert_eq!(out.exit, CliExit::AuthRequired);
        assert!(out.stderr.contains("gh auth login"));
    }

    #[tokio::test]
    async fn cli_alert_dispatches_single_channel_and_respects_quiet_and_notify_false() {
        let dir = tempfile::tempdir().expect("tempdir");
        // 14:30 UTC (outside 18:00-08:30 quiet hours).
        let day_time = ts(1_773_844_200);
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[alerts]\nnotify = true\nsound = true\nquiet = \"18:00-08:30\"\n",
        )
        .expect("write cfg");

        let recording_host = Arc::new(RecordingHost::new(HostCapabilities {
            osc7501_supported: true,
            platform: HostPlatform::MacOs,
            ..HostCapabilities::default()
        }));
        let (mut deps, _) = test_deps(dir.path(), day_time).await;
        deps.config_override = Some(cfg_path.clone());
        deps.host = recording_host.clone();

        let env = CliEnv::default();
        // Default (no arg) -> needed.
        let out_default = run_cli_async(&["riposte", "alert"], &env, &deps).await;
        assert_eq!(out_default.exit, CliExit::Ok);
        assert!(out_default.stdout.contains("OSC 7501"));
        assert_eq!(recording_host.recorded_alerts().len(), 1);
        assert_eq!(
            recording_host.recorded_alerts()[0].alert.reason,
            riposte_core::alert::AlertReason::PersonNeeded
        );

        let out_merged = run_cli_async(&["riposte", "alert", "merged"], &env, &deps).await;
        assert_eq!(out_merged.exit, CliExit::Ok);
        assert_eq!(recording_host.recorded_alerts().len(), 2);
        assert_eq!(
            recording_host.recorded_alerts()[1].alert.reason,
            riposte_core::alert::AlertReason::Merged
        );

        // During quiet hours (22:00 UTC) -> suppressed cleanly with exit 0!
        deps.clock = Arc::new(FakeClock::new(
            "2026-03-18T22:00:00Z".parse::<Timestamp>().expect("ts"),
        ));
        let out_quiet = run_cli_async(&["riposte", "alert", "new"], &env, &deps).await;
        assert_eq!(out_quiet.exit, CliExit::Ok);
        assert!(out_quiet.stdout.contains("quiet hours"));
        assert_eq!(recording_host.recorded_alerts().len(), 2);

        // notify = false -> suppressed cleanly with exit 0!
        fs::write(&cfg_path, "owners = [\"acme\"]\n[alerts]\nnotify = false\n")
            .expect("write muted cfg");
        deps.clock = Arc::new(FakeClock::new(day_time));
        let out_muted = run_cli_async(&["riposte", "alert", "needed"], &env, &deps).await;
        assert_eq!(out_muted.exit, CliExit::Ok);
        assert!(out_muted.stdout.contains("disabled"));
        assert_eq!(recording_host.recorded_alerts().len(), 2);
    }

    #[tokio::test]
    async fn cli_palette_list_and_choose_sanitize_validate_and_route_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let head = sha('e');
        let recording_host = Arc::new(RecordingHost::new(HostCapabilities {
            platform: HostPlatform::MacOs,
            ..HostCapabilities::default()
        }));
        let (mut deps, _) = test_deps(dir.path(), now).await;
        deps.host = recording_host.clone();
        let env = CliEnv::default();

        // 1. palette list --demo prints tab-delimited active PRs only (7 active, no Done today).
        let demo_list = run_cli_async(&["riposte", "palette", "list", "--demo"], &env, &deps).await;
        assert_eq!(demo_list.exit, CliExit::Ok);
        let lines: Vec<&str> = demo_list.stdout.lines().collect();
        assert_eq!(lines.len(), 7);
        for line in &lines {
            assert_eq!(
                line.split('\t').count(),
                4,
                "exact 4 tab-separated columns: {line}"
            );
        }

        // 2. palette list strips embedded tabs & escapes from cached PR titles.
        let mut pr = sample_ready_pr("acme/api#121", &head, now);
        pr.title = "API-408\tTab\x1b[31mInjection\x1b[0m".to_owned();
        deps.store
            .upsert_snapshot(riposte_app::store::StoredSnapshot {
                pr,
                overview_fingerprint: "fp-pal".to_owned(),
                updated_at: now,
                detail_refreshed_at: Some(now),
            })
            .await
            .expect("seed");
        let live_list = run_cli_async(&["riposte", "palette", "list"], &env, &deps).await;
        assert_eq!(live_list.exit, CliExit::Ok);
        let first_line = live_list.stdout.lines().next().expect("row");
        assert_eq!(first_line.split('\t').count(), 4);
        assert!(!first_line.contains('\x1b'));
        assert!(first_line.contains("API-408 TabInjection"));

        // 3. palette choose rejects invalid PR argument with exit 2.
        let bad = run_cli_async(&["riposte", "palette", "choose", "not-a-pr"], &env, &deps).await;
        assert_eq!(bad.exit, CliExit::Usage);

        // 4. palette choose opens validated GitHub URL when no active session exists.
        let open_browser = run_cli_async(
            &["riposte", "palette", "choose", "acme/api#121"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(open_browser.exit, CliExit::Ok);
        assert!(
            open_browser
                .stdout
                .contains("https://github.com/acme/api/pull/121")
        );
        assert_eq!(
            recording_host.recorded_opened_prs(),
            vec![PrKey::parse("acme/api#121").expect("key")]
        );

        // 5. palette choose focuses active linked session when one exists instead of opening browser.
        deps.store
            .upsert_session(riposte_app::store::StoredSession {
                session_id: "sess-pal-121".to_owned(),
                pr_key: PrKey::parse("acme/api#121").expect("key"),
                provider: AgentProvider::Codex,
                role: Role::Reviewer,
                finish_mode: FinishMode::Hold,
                external_session_id: None,
                rex_block_id: Some("blk-121".to_owned()),
                activity: None,
                watching: true,
                terminal_prompt: None,
                stopped: false,
                launch_state: riposte_app::store::SessionLaunchState::Active,
                unexpected_exit_at: None,
                heartbeat_at: Some(now),
                state_changed_at: now,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("seed active session");

        let focus_session = run_cli_async(
            &["riposte", "palette", "choose", "acme/api#121"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(focus_session.exit, CliExit::Ok);
        assert_eq!(
            recording_host.recorded_opened_prs().len(),
            1,
            "must focus session instead of opening browser again"
        );
    }

    #[tokio::test]
    async fn cli_list_live_json_produces_clean_json_without_terminal_escapes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let head = sha('f');
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n",
        )
        .expect("write cfg");

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path);
        deps.viewer = Viewer::new("jonas");

        // Even if deps.host were a live RecordingHost advertising OSC 7501/7577, `riposte list`
        // must use NoopHost with emit_terminal_escapes = false so ZERO escapes leak to stdout.
        let sentinel_host = Arc::new(RecordingHost::new(HostCapabilities {
            osc7501_supported: true,
            osc7577_enabled: true,
            ..HostCapabilities::default()
        }));
        deps.host = sentinel_host.clone();

        let pr = sample_ready_pr("acme/web-app#95", &head, now);
        reader.set_overview(riposte_app::github::OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![riposte_app::github::OverviewItem {
                key: pr.key.clone(),
                title: pr.title.clone(),
                author: pr.author.clone(),
                author_is_bot: false,
                viewer_involved: true,
                state: PrLifecycleState::Open,
                created_at: pr.created_at,
                updated_at: pr.updated_at,
                merged_at: None,
                base_branch: pr.base_branch.clone(),
                default_branch: pr.default_branch.clone(),
                head_sha: pr.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                merge_state_status: Some("CLEAN".to_owned()),
                review_decision: None,
                review_count: 0,
                thread_count: 0,
                comment_count: 0,
                author_association: None,
                is_cross_repository: false,
            }],
            rate_limit: riposte_app::github::RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.set_detail(pr);

        let out = run_cli_async(&["riposte", "list", "--json"], &CliEnv::default(), &deps).await;
        assert_eq!(out.exit, CliExit::Ok);
        assert!(
            out.stdout.starts_with('{'),
            "live list --json stdout must start directly with '{{', got: {:?}",
            out.stdout
        );
        assert!(
            !out.stdout.contains('\x1b') && !out.stdout.contains('\x07'),
            "live list --json stdout must contain zero escape bytes"
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&out.stdout).expect("live list --json must parse as valid JSON");
        assert_eq!(parsed["demo"], json!(false));
        assert_eq!(parsed["items"].as_array().expect("items").len(), 1);
        assert_eq!(sentinel_host.recorded_tab_titles(), Vec::new());
        assert_eq!(sentinel_host.recorded_resumes(), Vec::new());
        assert_eq!(sentinel_host.clear_resume_count(), 0);
    }

    #[tokio::test]
    async fn cli_list_live_does_not_consume_dashboard_alerts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let head = sha('9');
        let cfg_path = dir.path().join("config.toml");
        fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write cfg");

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path.clone());
        deps.viewer = Viewer::new("jonas");

        let mut teammate_pr = sample_ready_pr("acme/api#121", &head, now);
        teammate_pr.author = "mina".to_owned();
        teammate_pr.reviews.clear();
        reader.set_overview(riposte_app::github::OverviewResponse {
            viewer: Viewer::new("jonas"),
            items: vec![riposte_app::github::OverviewItem {
                key: teammate_pr.key.clone(),
                title: teammate_pr.title.clone(),
                author: teammate_pr.author.clone(),
                author_is_bot: false,
                viewer_involved: true,
                state: PrLifecycleState::Open,
                created_at: teammate_pr.created_at,
                updated_at: teammate_pr.updated_at,
                merged_at: None,
                base_branch: "main".to_owned(),
                default_branch: "main".to_owned(),
                head_sha: teammate_pr.head_sha.clone(),
                check_rollup_state: Some("SUCCESS".to_owned()),
                merge_state_status: Some("CLEAN".to_owned()),
                review_decision: None,
                review_count: 0,
                thread_count: 0,
                comment_count: 0,
                author_association: None,
                is_cross_repository: false,
            }],
            rate_limit: riposte_app::github::RateLimitInfo {
                cost: 1,
                remaining: 4_900,
                reset_at: None,
            },
            maintainer_next_cursor: None,
            maintainer_discovery_incomplete: false,
        });
        reader.set_detail(teammate_pr);

        // 1. Running `riposte list` MUST leave SQLite `alerted` completely empty!
        let list_out = run_cli_async(&["riposte", "list"], &CliEnv::default(), &deps).await;
        assert_eq!(list_out.exit, CliExit::Ok);
        assert!(
            deps.store
                .load_alerts()
                .await
                .expect("load alerts")
                .is_empty(),
            "riposte list must never claim or consume dashboard alerts"
        );

        // 2. Starting an unfocused dashboard against the SAME store MUST still fire the alert!
        let dash_host = Arc::new(RecordingHost::new(HostCapabilities {
            osc7501_supported: true,
            ..HostCapabilities::default()
        }));
        let mut dash_cfg = LiveBackendOptions::new(
            deps.store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(reader),
            deps.runner.clone(),
            deps.agent_env.clone(),
            dash_host.clone(),
            deps.clock.clone(),
            TimeZone::UTC,
        );
        dash_cfg.initial_viewer = Viewer::new("jonas");
        dash_cfg.initial_focused = false;
        dash_cfg.auto_start_network_refresh = false;

        let dash = LiveBackend::start(dash_cfg).await.expect("start dashboard");
        let fired = dash_host.recorded_alerts();
        assert_eq!(
            fired.len(),
            1,
            "unfocused dashboard must still fire unseen alert after riposte list ran"
        );
        assert_eq!(
            fired[0].alert.pr_keys,
            vec![PrKey::parse("acme/api#121").expect("k")]
        );
        assert_eq!(deps.store.load_alerts().await.expect("claimed").len(), 1);
        dash.shutdown().await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cli_list_known_and_palette_restore_cached_viewer_and_teams() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let head = sha('7');
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n[[team]]\nkey = \"API\"\nrepos = [\"acme/api\"]\n",
        )
        .expect("write cfg");

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path.clone());
        // Simulate default CLI invocation with no RIPOSTE_VIEWER env var set.
        deps.viewer = Viewer::new("");

        // Persist cached viewer "Mina" with team "acme/web".
        deps.store
            .save_refresh_metadata(riposte_app::store::RefreshMetadata {
                last_complete_refresh_at: Some(now),
                rate_limit_remaining: Some(4_900),
                rate_limit_reset_at: None,
                offline_since: None,
                viewer_login: Some("Mina".to_owned()),
                viewer_teams: vec!["acme/web".to_owned()],
            })
            .await
            .expect("save cached viewer");

        // PR 1: Authored by Mina with failing CI -> Author + Needs you.
        let mut authored_pr = sample_ready_pr("acme/web-app#95", &head, now);
        authored_pr.author = "Mina".to_owned();
        authored_pr.checks = Some(vec![CheckStatus::required(
            "ci/unit",
            CheckConclusion::Failing,
        )]);
        authored_pr.reviews.clear();

        // PR 2: Authored by Jonas, requesting review from team "acme/web" -> Reviewer + Needs you.
        let mut team_review_pr = sample_ready_pr("acme/api#121", &head, now);
        team_review_pr.author = "jonas".to_owned();
        team_review_pr.reviews.clear();
        team_review_pr.review_requests = vec![riposte_core::pull::ReviewRequest::Team {
            team_slug: "acme/web".to_owned(),
            requested_at: Some(Timestamp::from_second(now.as_second() - 1_800).expect("ts")),
        }];

        for pr in [authored_pr, team_review_pr] {
            deps.store
                .upsert_snapshot(riposte_app::store::StoredSnapshot {
                    pr,
                    overview_fingerprint: "fp-cached-viewer".to_owned(),
                    updated_at: now,
                    detail_refreshed_at: Some(now),
                })
                .await
                .expect("seed snapshot");
        }

        // Compare `riposte list --known --json` against a LiveBackend configured with Mina + acme/web.
        let known_out = run_cli_async(
            &["riposte", "list", "--known", "--json"],
            &CliEnv::default(),
            &deps,
        )
        .await;
        assert_eq!(known_out.exit, CliExit::Ok);
        let known_json: serde_json::Value =
            serde_json::from_str(&known_out.stdout).expect("valid known json");

        let mut dash_cfg = LiveBackendOptions::new(
            deps.store.clone(),
            ConfigReloader::load(&cfg_path).expect("reloader"),
            Arc::new(reader),
            deps.runner.clone(),
            deps.agent_env.clone(),
            Arc::new(NoopHost::default()),
            deps.clock.clone(),
            TimeZone::UTC,
        );
        dash_cfg.initial_viewer = Viewer::new("");
        dash_cfg.auto_start_network_refresh = false;
        dash_cfg.alerts_enabled = false;
        dash_cfg.emit_terminal_escapes = false;
        let dash = LiveBackend::start(dash_cfg).await.expect("start dash");
        let dash_snap = dash.subscribe().borrow().clone();
        dash.shutdown().await;

        assert_eq!(dash_snap.refresh.viewer_login.as_deref(), Some("Mina"));

        let known_items = known_json["items"].as_array().expect("known items");
        assert_eq!(known_items.len(), dash_snap.board.items.len());
        for (cli_item, dash_item) in known_items.iter().zip(dash_snap.board.items.iter()) {
            assert_eq!(cli_item["pr"], json!(dash_item.key.slug()));
            assert_eq!(cli_item["role"], json!(dash_item.role.as_str()));
            assert_eq!(cli_item["group"], json!(dash_item.group.label()));
            assert_eq!(cli_item["status"], json!(dash_item.status_sentence));
        }

        // Verify explicit role classification: #95 is author, #121 is reviewer (both Needs you).
        let pr95 = known_items
            .iter()
            .find(|i| i["pr"] == json!("acme/web-app#95"))
            .expect("#95 present");
        assert_eq!(pr95["role"], json!("author"));
        assert_eq!(pr95["group"], json!("Needs you"));

        let pr121 = known_items
            .iter()
            .find(|i| i["pr"] == json!("acme/api#121"))
            .expect("#121 present");
        assert_eq!(pr121["role"], json!("reviewer"));
        assert_eq!(pr121["group"], json!("Needs you"));

        // `palette list --json` also restores cached viewer classification cleanly.
        let pal_out = run_cli_async(
            &["riposte", "palette", "list", "--json"],
            &CliEnv::default(),
            &deps,
        )
        .await;
        assert_eq!(pal_out.exit, CliExit::Ok);
        let pal_json: serde_json::Value =
            serde_json::from_str(&pal_out.stdout).expect("valid palette json");
        assert_eq!(pal_json.as_array().expect("palette rows").len(), 2);
        assert_eq!(pal_json[0]["group"], json!("Needs you"));
        assert_eq!(pal_json[1]["group"], json!("Needs you"));
    }

    #[tokio::test]
    async fn week_cli_validates_iso_weeks_runs_demo_and_saves_hand_edit_safe_reports() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[agent]\nreport = \"codex\"\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n",
        )
        .expect("write cfg");
        let now = "2026-12-18T15:00:00Z"
            .parse::<jiff::Timestamp>()
            .expect("ts");
        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path);
        deps.viewer = Viewer::new("jonas");
        let pr = riposte_core::pull::PullRequest {
            key: PrKey::parse("acme/web-app#95").expect("key"),
            title: "WEB-311 Shipped in week".to_owned(),
            author: "jonas".to_owned(),
            author_is_bot: false,
            overview_viewer_involved: false,
            detail_loaded: true,
            state: riposte_core::pull::PrLifecycleState::Merged,
            created_at: now,
            updated_at: now,
            ready_at: Some(now),
            merged_at: Some(now),
            base_branch: "main".to_owned(),
            default_branch: "main".to_owned(),
            head_sha: "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned(),
            head_pushed_at: Some(now),
            checks: None,
            mergeability: riposte_core::pull::Mergeability::Mergeable,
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
        reader.set_backfill_prs("acme", vec![pr]);
        let env = CliEnv {
            xdg_data_home: Some(dir.path().join("data").into_os_string()),
            ..CliEnv::default()
        };

        // 1. Invalid and future ISO weeks exit cleanly with code 2.
        let bad = run_cli_async(&["riposte", "week", "not-a-week", "--demo"], &env, &deps).await;
        assert_eq!(bad.exit, CliExit::Usage);
        let future = run_cli_async(&["riposte", "week", "2099-W01", "--demo"], &env, &deps).await;
        assert_eq!(future.exit, CliExit::Usage);

        // 2. Demo JSON outputs clean sanitized metrics matching docs/design.md#week.
        let demo_json = run_cli_async(&["riposte", "week", "--demo", "--json"], &env, &deps).await;
        assert_eq!(demo_json.exit, CliExit::Ok);
        assert!(!demo_json.stdout.contains('\x1b'));
        let parsed: serde_json::Value =
            serde_json::from_str(&demo_json.stdout).expect("valid week json");
        assert_eq!(parsed["iso_week"], json!("2026-W51"));
        assert_eq!(parsed["your_prs"]["merged"]["latest_display"], json!("6"));
        assert_eq!(parsed["agents_share"]["rounds_percent"], json!(78));

        // 3. Live `--report --json` runs backfill, saves 0600 local report, and preserves hand edits!
        let r1 = run_cli_async(
            &["riposte", "week", "2026-W51", "--report", "--json"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(r1.exit, CliExit::Ok);
        let j1: serde_json::Value = serde_json::from_str(&r1.stdout).expect("valid report json");
        assert_eq!(j1["report"]["status"]["kind"], json!("facts_only"));
        let p1 = PathBuf::from(j1["report"]["local_path"].as_str().expect("local_path"));
        assert!(p1.exists());

        // Hand-edit saved file -> next `--report` writes `2026-W51-2.md`!
        std::fs::write(&p1, "# Jonas hand edit\n").expect("hand edit");
        let r2 = run_cli_async(
            &["riposte", "week", "2026-W51", "--report", "--json"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(r2.exit, CliExit::Ok);
        let j2: serde_json::Value = serde_json::from_str(&r2.stdout).expect("valid report json 2");
        assert_eq!(j2["report"]["preserved_hand_edit"], json!(true));
        let p2 = PathBuf::from(j2["report"]["local_path"].as_str().expect("local_path 2"));
        assert!(p2.ends_with("2026-W51-2.md"));
        assert_eq!(
            std::fs::read_to_string(&p1).expect("read p1"),
            "# Jonas hand edit\n"
        );
    }

    #[tokio::test]
    async fn cli_week_demo_report_persists_real_0600_file_with_sha256_and_preserves_hand_edits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = "2026-12-18T15:00:00Z"
            .parse::<jiff::Timestamp>()
            .expect("ts");
        let (deps, _reader) = test_deps(dir.path(), now).await;
        let demo_data_home = dir.path().join("demo-xdg-data");
        let env = CliEnv {
            xdg_data_home: Some(demo_data_home.into_os_string()),
            ..CliEnv::default()
        };

        // 1. `riposte week --demo --report --json` MUST run the real report pipeline, write a real
        //    `0600` Markdown file on disk, and return its real `local_path` and matching `sha256_hex`!
        let r1 = run_cli_async(
            &["riposte", "week", "--demo", "--report", "--json"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(r1.exit, CliExit::Ok);
        assert!(!r1.stdout.contains('\x1b'));
        let j1: serde_json::Value = serde_json::from_str(&r1.stdout).expect("valid demo json");
        assert_eq!(j1["demo"], json!(true));
        assert_eq!(j1["report"]["status"]["kind"], json!("facts_only"));
        assert_eq!(j1["report"]["can_open"], json!(true));
        assert_eq!(j1["report"]["preserved_hand_edit"], json!(false));
        assert_eq!(j1["report"]["issues_count"], json!(0));
        assert_eq!(j1["report"]["omitted_appended_count"], json!(0));

        let p1 = PathBuf::from(
            j1["report"]["local_path"]
                .as_str()
                .expect("real local_path"),
        );
        assert!(p1.exists(), "demo report must actually exist on disk");
        assert!(p1.ends_with("2026-W51.md"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p1).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "demo report must be written with 0600 mode");
        }

        let sha1 = j1["report"]["sha256_hex"]
            .as_str()
            .expect("non-null 64-hex sha256_hex");
        assert_eq!(sha1.len(), 64);
        let bytes1 = std::fs::read(&p1).expect("read p1");
        assert_eq!(sha1, riposte_app::skills::sha256_hex(&bytes1));
        let text1 = String::from_utf8(bytes1).expect("utf8");
        assert!(text1.contains("## Shipped"));
        assert!(text1.contains("## Reviewed"));
        assert!(text1.contains("## Stuck"));
        assert!(text1.contains("## Next"));

        // 2. Hand-edit the saved demo report -> re-running creates `2026-W51-2.md` without
        //    overwriting the hand edit!
        std::fs::write(&p1, "# Demo hand edit\n").expect("hand edit");
        let r2 = run_cli_async(
            &["riposte", "week", "--demo", "--report", "--json"],
            &env,
            &deps,
        )
        .await;
        assert_eq!(r2.exit, CliExit::Ok);
        let j2: serde_json::Value = serde_json::from_str(&r2.stdout).expect("valid demo json 2");
        assert_eq!(j2["report"]["preserved_hand_edit"], json!(true));
        let p2 = PathBuf::from(
            j2["report"]["local_path"]
                .as_str()
                .expect("real versioned local_path"),
        );
        assert!(p2.exists());
        assert!(p2.ends_with("2026-W51-2.md"));
        let sha2 = j2["report"]["sha256_hex"]
            .as_str()
            .expect("non-null sha256_hex 2");
        assert_eq!(
            sha2,
            riposte_app::skills::sha256_hex(&std::fs::read(&p2).expect("read p2"))
        );
        assert_eq!(
            std::fs::read_to_string(&p1).expect("read hand edit"),
            "# Demo hand edit\n"
        );
    }

    #[tokio::test]
    async fn cli_list_known_scopes_cached_bot_prs_to_configured_repos() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = ts(1_773_844_200);
        let head = sha('e');
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n\n[[team]]\nkey = \"WEB\"\nrepos = [\"acme/web-app\"]\n\n[[repo]]\nname = \"acme/cli-helper\"\nfolder = \"~/dev/cli-helper\"\n",
        )
        .expect("write cfg");

        let (mut deps, _reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path.clone());
        let env = CliEnv::default();

        let seed_bot = |slug: &str, title: &str, requested: bool| {
            let mut pr = sample_ready_pr(slug, &head, now);
            pr.title = title.to_owned();
            pr.author = "dependabot[bot]".to_owned();
            pr.author_is_bot = true;
            pr.reviews.clear();
            pr.review_requests.clear();
            if requested {
                pr.review_requests
                    .push(riposte_core::pull::ReviewRequest::Direct {
                        login: "jonas".to_owned(),
                        requested_at: Some(now),
                    });
            }
            riposte_app::store::StoredSnapshot {
                pr,
                overview_fingerprint: format!("fp-{slug}"),
                updated_at: now,
                detail_refreshed_at: Some(now),
            }
        };

        for snap in [
            seed_bot("acme/web-app#1", "ci: configured via team", false),
            seed_bot("acme/cli-helper#2", "ci: configured via repo", false),
            seed_bot("acme/other-tool#3", "ci: unconfigured unrequested", false),
            seed_bot("acme/other-tool#4", "ci: unconfigured requested", true),
        ] {
            deps.store.upsert_snapshot(snap).await.expect("seed cache");
        }

        let out = run_cli_async(&["riposte", "list", "--known", "--json"], &env, &deps).await;
        assert_eq!(out.exit, CliExit::Ok);
        let parsed: serde_json::Value = serde_json::from_str(&out.stdout).expect("valid json");
        let slugs: Vec<String> = parsed["items"]
            .as_array()
            .expect("items array")
            .iter()
            .map(|item| item["pr"].as_str().expect("pr slug").to_owned())
            .collect();
        assert!(slugs.contains(&"acme/web-app#1".to_owned()));
        assert!(slugs.contains(&"acme/cli-helper#2".to_owned()));
        assert!(
            !slugs.contains(&"acme/other-tool#3".to_owned()),
            "unconfigured unrequested cached bot PR must be hidden immediately: {slugs:?}"
        );
        assert!(slugs.contains(&"acme/other-tool#4".to_owned()));

        // Minimal `owners`-only config hides unrequested bot PRs everywhere while keeping requested ones.
        fs::write(&cfg_path, "owners = [\"acme\"]\n").expect("write minimal cfg");
        let min_out = run_cli_async(&["riposte", "list", "--known", "--json"], &env, &deps).await;
        assert_eq!(min_out.exit, CliExit::Ok);
        let min_parsed: serde_json::Value =
            serde_json::from_str(&min_out.stdout).expect("valid minimal json");
        let min_slugs: Vec<String> = min_parsed["items"]
            .as_array()
            .expect("items array")
            .iter()
            .map(|item| item["pr"].as_str().expect("pr slug").to_owned())
            .collect();
        assert_eq!(min_slugs, vec!["acme/other-tool#4"]);
    }

    #[tokio::test]
    async fn cli_watch_honors_watch_config_zero_settle_immediately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let now = Timestamp::from_second(1_766_320_000).expect("ts");
        let head = "a".repeat(40);
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n\n[watch]\npoll = \"15s\"\nsettle = \"0s\"\nmax_settle = \"2m\"\n",
        )
        .expect("write cfg");

        let (mut deps, reader) = test_deps(dir.path(), now).await;
        deps.config_override = Some(cfg_path);
        let env = CliEnv::default();

        let mut pr = sample_ready_pr("acme/web-app#95", &head, now);
        pr.reviews.clear();
        pr.total_threads = 1;
        pr.resolved_threads = 0;
        pr.timeline.push(riposte_core::pull::PrEvent {
            id: "ev-cli-c1".to_owned(),
            at: Timestamp::from_second(now.as_second() + 10).expect("ts"),
            kind: riposte_core::pull::PrEventKind::CommentAdded {
                author: "Mina".to_owned(),
                is_bot: false,
            },
        });
        reader.set_detail(pr.clone());

        // Record a prior seen marker so the comment arrives as fresh news.
        let mut baseline = pr;
        baseline.total_threads = 0;
        baseline.timeline.clear();
        deps.store
            .upsert_seen(
                baseline.key.clone(),
                Role::Author,
                riposte_core::pull::SeenMarker::from_pr(&baseline, now),
            )
            .await
            .expect("seed seen");

        // With `[watch].settle = "0s"`, `riposte watch` returns immediately on initial poll
        // without waiting 60 seconds.
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            run_cli_async(
                &["riposte", "watch", "acme/web-app#95", "--role", "author"],
                &env,
                &deps,
            ),
        )
        .await
        .expect("must wake immediately with settle = 0s");
        assert_eq!(out.exit, CliExit::Ok);
        assert!(out.stdout.contains("NEWS acme/web-app#95"));
    }
}
