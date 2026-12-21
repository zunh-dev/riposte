//! Binary entrypoint wiring CLI commands and the terminal dashboard.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use riposte_app::config::{
    CONFIG_DOCS, ConfigEnvProbe, SystemConfigEnvProbe, check_config_environment,
    resolve_config_path_with_env,
};
use riposte_core::clean::{clean_multiline, clean_single_line};
use riposte_tui as _;

/// Deterministic CLI exit codes documented in `docs/architecture.md#cli-command-surface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum CliExit {
    Ok = 0,
    Error = 1,
    Usage = 2,
    #[allow(dead_code)]
    AuthRequired = 3,
    #[allow(dead_code)]
    Interrupted = 130,
}

impl From<CliExit> for ExitCode {
    fn from(code: CliExit) -> Self {
        Self::from(code as u8)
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

#[derive(Debug, Default)]
struct CliEnv {
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
}

impl CliEnv {
    fn from_process() -> Self {
        Self {
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::home_dir().map(PathBuf::into_os_string)),
        }
    }
}

fn run_cli<I, T>(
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
    }
}

fn run_config_command(
    action: ConfigAction,
    config_override: Option<&std::path::Path>,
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
                let _ = writeln!(stderr, "{err}");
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
                    let _ = writeln!(stderr, "{err}");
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

fn main() -> ExitCode {
    let env = CliEnv::from_process();
    let probe = SystemConfigEnvProbe;
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_cli(std::env::args_os(), &env, &probe, &mut stdout, &mut stderr).into()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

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
        let code = run_cli(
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
            home: Some(OsString::from("/home/mina")),
        };
        let probe = StubProbe {
            home: Some(PathBuf::from("/home/mina")),
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::new(),
        };
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cli(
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
        let code2 = run_cli(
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
        let code = run_cli(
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

        // Missing folder and missing codex binary fail with clear guidance.
        let unhealthy_probe = StubProbe {
            home: Some(PathBuf::from("/home/mina")),
            existing_dirs: BTreeSet::new(),
            binaries: BTreeSet::from(["claude".to_owned()]),
        };
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let code2 = run_cli(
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

        // Invalid TOML key reports exact line and suggestion.
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[me]\nrespond_witin = \"8h\"\n",
        )
        .expect("write typo config");
        let mut out3 = Vec::new();
        let mut err3 = Vec::new();
        let code3 = run_cli(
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
        let code = run_cli(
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
        let code = run_cli(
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
        assert!(
            !out.contains(&0x1b),
            "riposte config check stdout must contain zero ESC bytes"
        );
        assert!(
            !err.contains(&0x1b),
            "riposte config check stderr must contain zero ESC bytes: {:?}",
            String::from_utf8_lossy(&err)
        );
        let stderr_text = String::from_utf8(err).expect("utf8 stderr");
        assert!(stderr_text.contains("line 1"));

        // Also ensure missing folder diagnostics with ESC sequences emit zero ESC bytes.
        fs::write(
            &cfg_path,
            "owners = [\"acme\"]\n[[repo]]\nname = \"acme/api\"\nfolder = \"~/code/\\u001b[31mapi\"\n",
        )
        .expect("write hostile folder");
        let mut out2 = Vec::new();
        let mut err2 = Vec::new();
        let code2 = run_cli(
            [
                "riposte",
                "--config",
                cfg_path.to_str().expect("utf8 path"),
                "config",
                "check",
            ],
            &env,
            &probe,
            &mut out2,
            &mut err2,
        );
        assert_eq!(code2, CliExit::Error);
        assert!(!out2.contains(&0x1b));
        assert!(
            !err2.contains(&0x1b),
            "missing folder stderr must contain zero ESC bytes"
        );

        // `riposte config path` must also sanitize hostile `--config` paths before printing.
        let mut out3 = Vec::new();
        let mut err3 = Vec::new();
        let code3 = run_cli(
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
        assert!(
            !out3.contains(&0x1b),
            "config path stdout must contain zero ESC bytes"
        );
        assert_eq!(
            String::from_utf8(out3).expect("utf8 stdout").trim(),
            "/tmp/hostile/config.toml"
        );
    }
}
