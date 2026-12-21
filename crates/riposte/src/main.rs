//! Binary entrypoint wiring CLI commands and the terminal dashboard.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use jiff::tz::TimeZone;
use riposte_app::config::{
    CONFIG_DOCS, Config, ConfigEnvProbe, SystemConfigEnvProbe, check_config_environment,
    resolve_config_path_with_env,
};
use riposte_app::flows::{
    AskRequest, AskSettledRequest, DoneRequest, FlowError, HistoryRequest, HoldRequest,
    SessionContext, StateRequest, WatchRequest, format_done_report, format_history_report,
    format_hold_outcome, format_state_report, format_watch_outcome, parse_hold_plan_file,
    parse_pr_arg, parse_question_file, run_ask, run_ask_settled, run_done, run_history, run_hold,
    run_state, run_watch,
};
use riposte_app::github::{GhCliReader, GitHubReader};
use riposte_app::program::{Clock, SystemClock, SystemProgramRunner};
use riposte_app::store::{SqliteStore, StoreHandle};
use riposte_core::agent::{AgentProvider, FinishMode, Role};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_core::pull::Viewer;
use riposte_core::week::{WorkingCalendar, WorkingSchedule};
use riposte_tui as _;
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

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Inspect and validate Riposte's TOML configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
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

#[derive(Debug, Clone, Copy, Subcommand)]
enum ConfigAction {
    /// Print embedded configuration documentation for this Riposte version.
    Docs,
    /// Print the resolved configuration file path.
    Path,
    /// Validate syntax, unknown keys, keybindings, local folders, and agent binaries.
    Check,
}

#[derive(Debug, Default, Clone)]
struct CliEnv {
    xdg_config_home: Option<OsString>,
    xdg_data_home: Option<OsString>,
    home: Option<OsString>,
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
            vars,
        }
    }

    fn get_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }
}

struct SkillRuntimeDeps {
    store: StoreHandle,
    reader: Arc<dyn GitHubReader>,
    clock: Arc<dyn Clock>,
    cancel: CancellationToken,
    calendar: WorkingCalendar,
    viewer: Viewer,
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

#[allow(clippy::too_many_lines)]
async fn execute_skill_command(
    command: Command,
    deps: &SkillRuntimeDeps,
    env: &CliEnv,
) -> CommandOutput {
    match command {
        Command::Config { .. } => CommandOutput {
            exit: CliExit::Error,
            stdout: String::new(),
            stderr: String::new(),
        },
        Command::State {
            pr,
            role,
            all,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let req = StateRequest {
                pr_key,
                role: role.into(),
                all,
                viewer: deps.viewer.clone(),
                session_ctx,
            };
            match run_state(deps.reader.as_ref(), &deps.store, deps.clock.as_ref(), req).await {
                Ok(report) => CommandOutput::ok(format_state_report(&report)),
                Err(err) => CommandOutput::from_flow_error(&err),
            }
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
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let req = WatchRequest {
                pr_key,
                role: role.into(),
                watch_checks: checks,
                max_hours,
                viewer: deps.viewer.clone(),
                session_ctx,
            };
            match run_watch(
                deps.reader.as_ref(),
                &deps.store,
                deps.clock.as_ref(),
                &deps.cancel,
                req,
            )
            .await
            {
                Ok(outcome) => CommandOutput::ok(format_watch_outcome(&outcome)),
                Err(err) => CommandOutput::from_flow_error(&err),
            }
        }
        Command::History {
            pr,
            role,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let req = HistoryRequest {
                pr_key,
                role: role.map(Role::from),
                calendar: deps.calendar.clone(),
                session_ctx,
            };
            match run_history(deps.reader.as_ref(), &deps.store, deps.clock.as_ref(), req).await {
                Ok(report) => CommandOutput::ok(format_history_report(&report)),
                Err(err) => CommandOutput::from_flow_error(&err),
            }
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
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let role_val: Role = role.into();
            let plan = match parse_hold_plan_file(&text_file, role_val) {
                Ok(parsed) => parsed,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let req = HoldRequest {
                pr_key,
                role: role_val,
                head_sha: head,
                plan,
                session_ctx,
            };
            match run_hold(
                deps.reader.as_ref(),
                &deps.store,
                deps.clock.as_ref(),
                &deps.cancel,
                req,
            )
            .await
            {
                Ok(outcome) => CommandOutput::ok(format_hold_outcome(&outcome)),
                Err(err) => CommandOutput::from_flow_error(&err),
            }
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
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            match (text_file, settled) {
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
                        );
                    };
                    let input = match parse_question_file(&path) {
                        Ok(parsed) => parsed,
                        Err(err) => return CommandOutput::from_flow_error(&err),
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
                        )),
                        Err(err) => CommandOutput::from_flow_error(&err),
                    }
                }
            }
        }
        Command::Done {
            pr,
            role,
            agent,
            session_id,
        } => {
            let pr_key = match parse_pr_arg(&pr) {
                Ok(key) => key,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let session_ctx = match build_session_ctx(agent, session_id.as_deref(), deps, env) {
                Ok(ctx) => ctx,
                Err(err) => return CommandOutput::from_flow_error(&err),
            };
            let req = DoneRequest {
                pr_key,
                role: role.map(Role::from),
                session_ctx,
            };
            match run_done(&deps.store, deps.clock.as_ref(), req).await {
                Ok(report) => CommandOutput::ok(format_done_report(&report)),
                Err(err) => CommandOutput::from_flow_error(&err),
            }
        }
    }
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
async fn run_cli_async(args: &[&str], env: &CliEnv, deps: &SkillRuntimeDeps) -> CommandOutput {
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

    match cli.command {
        None => CommandOutput::ok(format!("riposte {}\n", env!("CARGO_PKG_VERSION"))),
        Some(Command::Config { .. }) => CommandOutput {
            exit: CliExit::Error,
            stdout: String::new(),
            stderr: String::new(),
        },
        Some(other) => execute_skill_command(other, deps, env).await,
    }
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

fn main() -> ExitCode {
    let env = CliEnv::from_process();
    let probe = SystemConfigEnvProbe;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();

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
        None => {
            let _ = writeln!(stdout, "riposte {}", env!("CARGO_PKG_VERSION"));
            CliExit::Ok
        }
        Some(Command::Config { action }) => run_config_command(
            action,
            cli.config.as_deref(),
            &env,
            &probe,
            &mut stdout,
            &mut stderr,
        ),
        Some(skill_cmd) => {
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

                let deps = SkillRuntimeDeps {
                    store,
                    reader: Arc::new(GhCliReader::new(Arc::new(SystemProgramRunner))),
                    clock: Arc::new(SystemClock),
                    cancel,
                    calendar,
                    viewer,
                    default_provider: loaded_cfg.as_ref().map(|c| c.agent.default),
                    default_finish: Some(FinishMode::Hold),
                };

                execute_skill_command(skill_cmd, &deps, &env)
                    .await
                    .write_to(&mut stdout, &mut stderr)
            })
        }
    };

    code.into()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use jiff::Timestamp;
    use riposte_app::github::FixtureReader;
    use riposte_app::program::FakeClock;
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
            required_approvals: 1,
            reviews: vec![Review {
                author: "Mina".to_owned(),
                verdict: ReviewVerdict::Approved,
                submitted_at: ts(now.as_second() - 600),
                is_bot: false,
                commit_sha: Some(head_sha.to_owned()),
            }],
            review_requests: Vec::new(),
            resolved_threads: 2,
            total_threads: 2,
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
            clock: Arc::new(FakeClock::new(now)),
            cancel: CancellationToken::new(),
            calendar: WorkingCalendar::default_in(TimeZone::UTC),
            viewer: Viewer::new("jonas"),
            default_provider: Some(AgentProvider::Claude),
            default_finish: Some(FinishMode::Hold),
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

        let env = CliEnv::default(); // RIPOSTE_VIEWER unset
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

        // When fetch_viewer fails with AuthRequired, CLI returns exit code 3.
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

        // Configured issue prefixes (like `WEB`) must NOT become GitHub team memberships.
        let env = CliEnv::default();
        let initial_viewer = build_initial_viewer(&env);
        assert_eq!(initial_viewer.teams, Vec::<String>::new());

        // Extreme `--max-hours u64::MAX` must return exit code 2 without panicking.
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
}
