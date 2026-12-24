//! Single sanctioned subprocess execution boundary (argv-only, no shell) and injectable clock.
//!
//! Workspace Clippy lints forbid `std::process::Command` and `tokio::process::Command` everywhere
//! else so every external program invocation passes through this module with explicit argument
//! arrays, `kill_on_drop(true)`, and explicit timeouts.

use std::fmt;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
pub use tokio_util::sync::CancellationToken;
use tracing::debug;

/// Default timeout for short request-response external commands (`30 s`).
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

/// Boxed `Send` future type for dyn-compatible async traits in `riposte-app`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Wall-clock and monotonic time source injected into async workflows for deterministic testing.
pub trait Clock: fmt::Debug + Send + Sync {
    /// Current wall-clock UTC timestamp.
    fn now(&self) -> Timestamp;

    /// Current monotonic instant for cooldowns, timeouts, and elapsed intervals.
    fn monotonic_now(&self) -> Instant;
}

/// Real system wall-clock and monotonic time source.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn monotonic_now(&self) -> Instant {
        Instant::now()
    }
}

/// Deterministic controllable [`Clock`] for unit and integration tests.
#[derive(Debug)]
pub struct FakeClock {
    state: Mutex<(Timestamp, Instant)>,
}

impl FakeClock {
    /// Creates a fake clock starting at `initial_wall`.
    pub fn new(initial_wall: Timestamp) -> Self {
        Self {
            state: Mutex::new((initial_wall, Instant::now())),
        }
    }

    /// Advances both wall-clock and monotonic timestamps by `delta`.
    pub fn advance(&self, delta: Duration) {
        if let Ok(mut guard) = self.state.lock() {
            if let Ok(signed) = SignedDuration::try_from(delta)
                && let Ok(next_wall) = guard.0.checked_add(signed)
            {
                guard.0 = next_wall;
            }
            if let Some(next_mono) = guard.1.checked_add(delta) {
                guard.1 = next_mono;
            }
        }
    }

    /// Sets the wall-clock timestamp directly while leaving the monotonic instant intact.
    pub fn set_wall(&self, wall: Timestamp) {
        if let Ok(mut guard) = self.state.lock() {
            guard.0 = wall;
        }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        self.state
            .lock()
            .map_or(Timestamp::UNIX_EPOCH, |guard| guard.0)
    }

    fn monotonic_now(&self) -> Instant {
        self.state
            .lock()
            .map_or_else(|_| Instant::now(), |guard| guard.1)
    }
}

/// Shell-free argv specification for spawning an external program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramSpec {
    /// Executable name on `PATH` or absolute path.
    pub program: String,
    /// Explicit argv array passed directly to `execve` (never interpolated by a shell).
    pub args: Vec<String>,
    /// Optional working directory override.
    pub cwd: Option<PathBuf>,
    /// Optional bytes piped into child stdin before closing stdin.
    pub stdin: Option<Vec<u8>>,
    /// Explicit timeout applied to request-response executions.
    pub timeout: Option<Duration>,
    /// Optional explicit environment variable overrides.
    pub env_overrides: Vec<(String, String)>,
    /// Optional environment variable names to unset in the child process.
    pub env_removals: Vec<String>,
}

impl ProgramSpec {
    /// Creates a new program specification with default timeout (`30 s`) and no arguments.
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            stdin: None,
            timeout: Some(DEFAULT_COMMAND_TIMEOUT),
            env_overrides: Vec::new(),
            env_removals: Vec::new(),
        }
    }

    /// Appends one argument to the argv vector.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends multiple arguments to the argv vector.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets the child process working directory.
    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Supplies standard input bytes to write to the child process.
    #[must_use]
    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    /// Sets (or clears) the request-response timeout.
    #[must_use]
    pub const fn timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }

    /// Adds an explicit environment variable override for the child process.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_overrides.push((key.into(), value.into()));
        self
    }

    /// Removes an inherited environment variable from the child process.
    #[must_use]
    pub fn env_remove(mut self, key: impl Into<String>) -> Self {
        self.env_removals.push(key.into());
        self
    }
}

/// Captured output of a completed request-response command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramOutput {
    /// Process exit status code (`0` on success).
    pub status_code: i32,
    /// Captured standard output bytes.
    pub stdout: Vec<u8>,
    /// Captured standard error bytes.
    pub stderr: Vec<u8>,
}

impl ProgramOutput {
    /// Returns `true` when the command exited with status `0`.
    pub const fn success(&self) -> bool {
        self.status_code == 0
    }

    /// Lossily converts `stdout` to UTF-8 text.
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Lossily converts `stderr` to UTF-8 text.
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Typed error produced by [`ProgramRunner`] executions.
#[derive(Debug, Error)]
pub enum ProgramError {
    /// Executable was not found on `PATH` or at the specified path.
    #[error("executable {program:?} not found on PATH")]
    BinaryNotFound {
        /// Executable name or path.
        program: String,
    },
    /// Command did not complete within its configured timeout and was terminated.
    #[error("command {program:?} timed out after {timeout:?}")]
    TimedOut {
        /// Executable name or path.
        program: String,
        /// Timeout duration that elapsed.
        timeout: Duration,
    },
    /// Command was cancelled via its [`CancellationToken`] and terminated.
    #[error("command {program:?} was cancelled")]
    Cancelled {
        /// Executable name or path.
        program: String,
    },
    /// Command exited with a non-zero status code.
    #[error("command {program:?} exited with status {status_code}: {stderr}")]
    NonZeroExit {
        /// Executable name or path.
        program: String,
        /// Non-zero exit code (or `-1` if terminated by signal).
        status_code: i32,
        /// Captured stdout text.
        stdout: String,
        /// Captured stderr text.
        stderr: String,
    },
    /// Underlying OS spawning or pipe I/O error.
    #[error("failed to execute {program:?}: {source}")]
    Io {
        /// Executable name or path.
        program: String,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
}

/// Streaming child process spawned with `kill_on_drop(true)` so dropping terminates the child.
#[derive(Debug)]
pub struct ProgramStream {
    program: String,
    child: Child,
}

impl ProgramStream {
    /// Takes ownership of the child's piped standard output stream.
    pub const fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Takes ownership of the child's piped standard error stream.
    pub const fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.stderr.take()
    }

    /// Returns the OS process identifier while the child is still running.
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    /// Waits for the child process to exit and returns its exit status code.
    ///
    /// # Errors
    /// Returns [`ProgramError::Io`] if waiting on the child fails.
    pub async fn wait(&mut self) -> Result<i32, ProgramError> {
        let status = self.child.wait().await.map_err(|source| ProgramError::Io {
            program: self.program.clone(),
            source,
        })?;
        Ok(status.code().unwrap_or(-1))
    }

    /// Forcefully terminates the child process.
    ///
    /// # Errors
    /// Returns [`ProgramError::Io`] if killing the child fails.
    pub async fn kill(&mut self) -> Result<(), ProgramError> {
        self.child.kill().await.map_err(|source| ProgramError::Io {
            program: self.program.clone(),
            source,
        })
    }
}

/// Abstract subprocess runner allowing deterministic unit tests without spawning real binaries.
pub trait ProgramRunner: fmt::Debug + Send + Sync {
    /// Runs `spec` to completion, enforcing `spec.timeout` and returning [`ProgramOutput`].
    fn run<'a>(
        &'a self,
        spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>>;

    /// Runs `spec` to completion while observing `cancel` and `spec.timeout`.
    fn run_cancellable<'a>(
        &'a self,
        spec: &'a ProgramSpec,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>>;

    /// Spawns a long-lived streaming subprocess with `kill_on_drop(true)`.
    ///
    /// # Errors
    /// Returns [`ProgramError::BinaryNotFound`] or [`ProgramError::Io`] if spawning fails.
    fn spawn_stream(&self, spec: &ProgramSpec) -> Result<ProgramStream, ProgramError>;

    /// Spawns an interactive child inheriting stdin/stdout/stderr until it exits (for non-Rex
    /// terminal attach handoff).
    fn run_interactive_handoff<'a>(
        &'a self,
        spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<i32, ProgramError>>;
}

/// Production [`ProgramRunner`] backed by `tokio::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemProgramRunner;

impl SystemProgramRunner {
    #[expect(
        clippy::disallowed_types,
        reason = "riposte_app::program is the sole sanctioned subprocess boundary enforced by clippy.toml"
    )]
    fn build_command(spec: &ProgramSpec) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for key in &spec.env_removals {
            cmd.env_remove(key);
        }
        for (key, value) in &spec.env_overrides {
            cmd.env(key, value);
        }
        // Security invariant: never allow Rex's OSC 7577 signing secret to be inherited by or
        // passed to any child process across run, run_cancellable, spawn_stream, or handoff.
        cmd.env_remove("OSC7577_TOKEN");
        cmd.kill_on_drop(true);
        cmd
    }

    async fn execute_captured(
        spec: &ProgramSpec,
        cancel: Option<&CancellationToken>,
    ) -> Result<ProgramOutput, ProgramError> {
        let mut cmd = Self::build_command(spec);
        cmd.stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        debug!(program = %spec.program, arg_count = spec.args.len(), "spawning subprocess");

        let mut child = cmd
            .spawn()
            .map_err(|err| classify_spawn_error(&spec.program, err))?;

        let stdin_pipe = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let wait_and_read = async {
            let stdin_task = write_optional_stdin(stdin_pipe, spec.stdin.as_deref());
            let stdout_task = read_optional_pipe(stdout_pipe);
            let stderr_task = read_optional_pipe(stderr_pipe);
            let (stdin_res, status, stdout_res, stderr_res) =
                tokio::join!(stdin_task, child.wait(), stdout_task, stderr_task);
            stdin_res.map_err(|source| ProgramError::Io {
                program: spec.program.clone(),
                source,
            })?;
            let status = status.map_err(|source| ProgramError::Io {
                program: spec.program.clone(),
                source,
            })?;
            let stdout = stdout_res.map_err(|source| ProgramError::Io {
                program: spec.program.clone(),
                source,
            })?;
            let stderr = stderr_res.map_err(|source| ProgramError::Io {
                program: spec.program.clone(),
                source,
            })?;
            Ok::<ProgramOutput, ProgramError>(ProgramOutput {
                status_code: status.code().unwrap_or(-1),
                stdout,
                stderr,
            })
        };

        let result = match (spec.timeout, cancel) {
            (Some(timeout), Some(token)) => {
                tokio::select! {
                    () = token.cancelled() => Err(ProgramError::Cancelled {
                        program: spec.program.clone(),
                    }),
                    res = tokio::time::timeout(timeout, wait_and_read) => {
                        res.unwrap_or_else(|_| Err(ProgramError::TimedOut {
                            program: spec.program.clone(),
                            timeout,
                        }))
                    }
                }
            }
            (Some(timeout), None) => tokio::time::timeout(timeout, wait_and_read)
                .await
                .unwrap_or_else(|_| {
                    Err(ProgramError::TimedOut {
                        program: spec.program.clone(),
                        timeout,
                    })
                }),
            (None, Some(token)) => {
                tokio::select! {
                    () = token.cancelled() => Err(ProgramError::Cancelled {
                        program: spec.program.clone(),
                    }),
                    res = wait_and_read => res,
                }
            }
            (None, None) => wait_and_read.await,
        };

        // Ensure immediate explicit termination on timeout/cancel (in addition to kill_on_drop).
        if matches!(
            result,
            Err(ProgramError::TimedOut { .. } | ProgramError::Cancelled { .. })
        ) {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }

        result
    }
}

impl ProgramRunner for SystemProgramRunner {
    fn run<'a>(
        &'a self,
        spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
        Box::pin(Self::execute_captured(spec, None))
    }

    fn run_cancellable<'a>(
        &'a self,
        spec: &'a ProgramSpec,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
        Box::pin(Self::execute_captured(spec, Some(cancel)))
    }

    fn spawn_stream(&self, spec: &ProgramSpec) -> Result<ProgramStream, ProgramError> {
        let mut cmd = Self::build_command(spec);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let child = cmd
            .spawn()
            .map_err(|err| classify_spawn_error(&spec.program, err))?;
        Ok(ProgramStream {
            program: spec.program.clone(),
            child,
        })
    }

    fn run_interactive_handoff<'a>(
        &'a self,
        spec: &'a ProgramSpec,
    ) -> BoxFuture<'a, Result<i32, ProgramError>> {
        Box::pin(async move {
            let mut cmd = Self::build_command(spec);
            cmd.stdin(Stdio::inherit());
            cmd.stdout(Stdio::inherit());
            cmd.stderr(Stdio::inherit());
            let mut child = cmd
                .spawn()
                .map_err(|err| classify_spawn_error(&spec.program, err))?;
            let status = child.wait().await.map_err(|source| ProgramError::Io {
                program: spec.program.clone(),
                source,
            })?;
            Ok(status.code().unwrap_or(-1))
        })
    }
}

/// Convenience helper for interactive child handoff after the TUI suspends raw mode.
///
/// # Errors
/// Returns [`ProgramError::BinaryNotFound`] or [`ProgramError::Io`] if launching or waiting fails.
pub async fn run_interactive_handoff(spec: &ProgramSpec) -> Result<i32, ProgramError> {
    SystemProgramRunner.run_interactive_handoff(spec).await
}

fn classify_spawn_error(program: &str, err: io::Error) -> ProgramError {
    if err.kind() == io::ErrorKind::NotFound {
        ProgramError::BinaryNotFound {
            program: program.to_owned(),
        }
    } else {
        ProgramError::Io {
            program: program.to_owned(),
            source: err,
        }
    }
}

async fn write_optional_stdin(pipe: Option<ChildStdin>, input: Option<&[u8]>) -> io::Result<()> {
    let (Some(mut writer), Some(bytes)) = (pipe, input) else {
        return Ok(());
    };
    match writer.write_all(bytes).await {
        Ok(()) => {}
        // Child exited or closed stdin before draining input; let child.wait() report exit status.
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
        Err(err) => return Err(err),
    }
    match writer.shutdown().await {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => {}
        Err(err) => return Err(err),
    }
    // Drop stdin handle immediately so the child observes EOF while stdout/stderr drain.
    drop(writer);
    Ok(())
}

async fn read_optional_pipe<R>(pipe: Option<R>) -> io::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let Some(mut reader) = pipe else {
        return Ok(Vec::new());
    };
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf).await?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_advances_wall_and_monotonic_deterministically() {
        let t0 = Timestamp::from_second(1_766_300_000).expect("valid ts");
        let clock = FakeClock::new(t0);
        let m0 = clock.monotonic_now();
        clock.advance(Duration::from_secs(90));
        assert_eq!(clock.now().as_second(), t0.as_second() + 90);
        assert!(clock.monotonic_now().duration_since(m0) >= Duration::from_secs(90));
    }

    #[tokio::test]
    async fn system_runner_executes_argv_only_without_shell_interpolation() {
        let runner = SystemProgramRunner;
        // Shell metacharacters must be printed literally, never evaluated by a shell.
        let literal_payload = "$(echo INJECTED); `uname`";
        let spec = ProgramSpec::new("printf").args(["%s", literal_payload]);
        let output = runner.run(&spec).await.expect("printf executes");
        assert!(output.success());
        assert_eq!(output.stdout_lossy(), literal_payload);
    }

    #[tokio::test]
    async fn system_runner_pipes_stdin_and_reports_missing_binary() {
        let runner = SystemProgramRunner;
        let cat_spec = ProgramSpec::new("cat").stdin(b"hello riposte".to_vec());
        let output = runner.run(&cat_spec).await.expect("cat executes");
        assert!(output.success());
        assert_eq!(output.stdout_lossy(), "hello riposte");

        let missing = ProgramSpec::new("riposte-definitely-nonexistent-binary-12345");
        let err = runner.run(&missing).await.expect_err("must fail");
        assert!(matches!(err, ProgramError::BinaryNotFound { .. }));
    }

    #[tokio::test]
    async fn system_runner_enforces_timeout_and_stream_kill_on_drop() {
        let runner = SystemProgramRunner;
        let slow = ProgramSpec::new("sleep")
            .arg("10")
            .timeout(Some(Duration::from_millis(80)));
        let err = runner.run(&slow).await.expect_err("sleep must time out");
        assert!(matches!(err, ProgramError::TimedOut { .. }));

        // Streaming child spawns with kill_on_drop(true) and terminates cleanly when dropped.
        let stream_spec = ProgramSpec::new("sleep").arg("10");
        let mut stream = runner.spawn_stream(&stream_spec).expect("spawn stream");
        assert!(stream.id().is_some());
        stream.kill().await.expect("kill stream");
        let _ = stream.wait().await;
    }

    #[tokio::test]
    async fn system_runner_honors_cancellation_token() {
        let runner = SystemProgramRunner;
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_clone.cancel();
        });
        let spec = ProgramSpec::new("sleep")
            .arg("10")
            .timeout(Some(Duration::from_secs(5)));
        let err = runner
            .run_cancellable(&spec, &cancel)
            .await
            .expect_err("must cancel");
        assert!(matches!(err, ProgramError::Cancelled { .. }));
    }

    #[tokio::test]
    async fn large_stdin_respects_timeout_and_cancellation_without_deadlock() {
        let runner = SystemProgramRunner;
        // 512 KiB exceeds typical OS pipe buffers (16-64 KiB), guaranteeing write_all blocks when
        // the child never reads stdin.
        let large_payload = vec![b'x'; 512 * 1024];

        let started = Instant::now();
        let timed_spec = ProgramSpec::new("sleep")
            .arg("10")
            .stdin(large_payload.clone())
            .timeout(Some(Duration::from_millis(100)));
        let timeout_err = runner
            .run(&timed_spec)
            .await
            .expect_err("sleep ignoring large stdin must time out");
        assert!(matches!(timeout_err, ProgramError::TimedOut { .. }));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "timeout must abort promptly instead of blocking on stdin"
        );

        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel_clone.cancel();
        });
        let started_cancel = Instant::now();
        let cancel_spec = ProgramSpec::new("sleep")
            .arg("10")
            .stdin(large_payload.clone())
            .timeout(Some(Duration::from_secs(10)));
        let cancel_err = runner
            .run_cancellable(&cancel_spec, &cancel)
            .await
            .expect_err("sleep ignoring large stdin must honor cancellation");
        assert!(matches!(cancel_err, ProgramError::Cancelled { .. }));
        assert!(
            started_cancel.elapsed() < Duration::from_secs(3),
            "cancellation must abort promptly instead of blocking on stdin"
        );

        // Concurrent stdout draining prevents pipe deadlock when echoing > pipe buffer bytes.
        let cat_spec = ProgramSpec::new("cat")
            .stdin(large_payload.clone())
            .timeout(Some(Duration::from_secs(5)));
        let cat_out = runner.run(&cat_spec).await.expect("cat echoes large stdin");
        assert!(cat_out.success());
        assert_eq!(cat_out.stdout.len(), large_payload.len());

        // Child exiting early without reading stdin returns clean exit status (not BrokenPipe).
        let true_spec = ProgramSpec::new("true")
            .stdin(large_payload)
            .timeout(Some(Duration::from_secs(5)));
        let true_out = runner
            .run(&true_spec)
            .await
            .expect("true ignoring stdin succeeds without BrokenPipe error");
        assert!(true_out.success());
    }

    fn env_binary() -> &'static str {
        if std::path::Path::new("/usr/bin/env").exists() {
            "/usr/bin/env"
        } else {
            "env"
        }
    }

    async fn assert_env_child_never_sees_osc7577_token(runner: &SystemProgramRunner) {
        let spec = ProgramSpec::new(env_binary())
            .env("OSC7577_TOKEN", "explicit-override-secret")
            .env("RIPOSTE_SAFE_MARKER", "present")
            .timeout(Some(Duration::from_secs(5)));

        // 1. Direct `run`.
        let run_out = runner.run(&spec).await.expect("env via run");
        assert!(run_out.success());
        let run_stdout = run_out.stdout_lossy();
        assert!(
            run_stdout
                .lines()
                .any(|l| l == "RIPOSTE_SAFE_MARKER=present"),
            "unrelated env vars must still be passed"
        );
        assert!(
            !run_stdout.lines().any(|l| l.starts_with("OSC7577_TOKEN=")),
            "OSC7577_TOKEN must never leak via run()"
        );

        // 2. Cancellable `run_cancellable`.
        let cancel = CancellationToken::new();
        let cancel_out = runner
            .run_cancellable(&spec, &cancel)
            .await
            .expect("env via run_cancellable");
        assert!(cancel_out.success());
        let cancel_stdout = cancel_out.stdout_lossy();
        assert!(
            !cancel_stdout
                .lines()
                .any(|l| l.starts_with("OSC7577_TOKEN=")),
            "OSC7577_TOKEN must never leak via run_cancellable()"
        );

        // 3. Streaming `spawn_stream`.
        let mut stream = runner.spawn_stream(&spec).expect("env via spawn_stream");
        let mut stream_stdout_bytes = Vec::new();
        if let Some(mut out_pipe) = stream.take_stdout() {
            out_pipe
                .read_to_end(&mut stream_stdout_bytes)
                .await
                .expect("read stream stdout");
        }
        let code = stream.wait().await.expect("wait stream");
        assert_eq!(code, 0);
        let stream_stdout = String::from_utf8_lossy(&stream_stdout_bytes);
        assert!(
            stream_stdout
                .lines()
                .any(|l| l == "RIPOSTE_SAFE_MARKER=present")
        );
        assert!(
            !stream_stdout
                .lines()
                .any(|l| l.starts_with("OSC7577_TOKEN=")),
            "OSC7577_TOKEN must never leak via spawn_stream()"
        );
    }

    #[tokio::test]
    async fn helper_verify_inherited_osc7577_token_scrubbed() {
        if std::env::var_os("RIPOSTE_OSC7577_INHERIT_TEST").is_none() {
            return;
        }
        assert_eq!(
            std::env::var("OSC7577_TOKEN").ok().as_deref(),
            Some("inherited-secret-token"),
            "helper child must start with OSC7577_TOKEN in its own environment"
        );
        let runner = SystemProgramRunner;
        // Verify inherited token (without spec.env override) is also stripped from child env.
        let inherited_only = ProgramSpec::new(env_binary()).timeout(Some(Duration::from_secs(5)));
        let out = runner
            .run(&inherited_only)
            .await
            .expect("env inheriting parent");
        assert!(out.success());
        assert!(
            !out.stdout_lossy()
                .lines()
                .any(|l| l.starts_with("OSC7577_TOKEN=")),
            "inherited OSC7577_TOKEN must never reach child processes via run()"
        );

        let mut stream = runner
            .spawn_stream(&inherited_only)
            .expect("spawn_stream inheriting parent");
        let mut buf = Vec::new();
        if let Some(mut pipe) = stream.take_stdout() {
            pipe.read_to_end(&mut buf).await.expect("read stream");
        }
        assert_eq!(stream.wait().await.expect("wait"), 0);
        assert!(
            !String::from_utf8_lossy(&buf)
                .lines()
                .any(|l| l.starts_with("OSC7577_TOKEN=")),
            "inherited OSC7577_TOKEN must never reach child processes via spawn_stream()"
        );

        assert_env_child_never_sees_osc7577_token(&runner).await;
    }

    #[tokio::test]
    async fn system_runner_scrubs_osc7577_token_across_all_child_execution_paths() {
        let runner = SystemProgramRunner;

        // Verify build_command (shared by run, run_cancellable, spawn_stream, and
        // run_interactive_handoff) removes OSC7577_TOKEN even after spec.env override.
        let spec = ProgramSpec::new(env_binary())
            .env("OSC7577_TOKEN", "should-be-removed")
            .env("RIPOSTE_OTHER", "keep");
        let cmd = SystemProgramRunner::build_command(&spec);
        let osc_entry = cmd
            .as_std()
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new("OSC7577_TOKEN"));
        assert_eq!(
            osc_entry,
            Some((std::ffi::OsStr::new("OSC7577_TOKEN"), None)),
            "build_command must explicitly remove OSC7577_TOKEN after spec.env"
        );

        assert_env_child_never_sees_osc7577_token(&runner).await;

        // Spawn this test binary with OSC7577_TOKEN set in its parent environment to prove
        // inherited OSC7577_TOKEN is scrubbed without using unsafe std::env::set_var.
        let exe = std::env::current_exe().expect("current test exe");
        #[expect(
            clippy::disallowed_types,
            reason = "test harness self-re-exec to supply inherited OSC7577_TOKEN without unsafe set_var"
        )]
        let output = tokio::process::Command::new(exe)
            .args([
                "--exact",
                "program::tests::helper_verify_inherited_osc7577_token_scrubbed",
                "--nocapture",
            ])
            .env("RIPOSTE_OSC7577_INHERIT_TEST", "1")
            .env("OSC7577_TOKEN", "inherited-secret-token")
            .output()
            .await
            .expect("spawn helper test process");
        assert!(
            output.status.success(),
            "inherited OSC7577_TOKEN scrub helper failed: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
