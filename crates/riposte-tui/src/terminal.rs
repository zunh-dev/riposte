//! RAII terminal lifecycle guard, chained panic restoration, and interactive attach handoff.
//!
//! Guarantees that raw mode, alternate screen, mouse capture, and bracketed paste are always
//! restored cleanly on normal exit, error, panic unwind, or interactive child-attach handoff
//! (`docs/architecture.md#interactive-attach-handoff`). All terminal operations sit behind the
//! injectable [`TerminalOps`] trait so lifecycle ordering and panic safety are unit-tested
//! deterministically without touching `/dev/tty`.

use std::fmt;
use std::future::Future;
use std::io::{self, Write};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::Backend;
use riposte_app::backend::BackendError;
use riposte_app::host::HostError;
use riposte_app::program::{ProgramError, ProgramRunner, ProgramSpec};
use thiserror::Error;

/// Global flag tracking whether the live process stdout terminal currently has raw/alt-screen mode
/// active so the chained panic hook restores cooked mode idempotently before printing panic output.
static LIVE_TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

static PANIC_HOOK_ONCE: Once = Once::new();

/// Typed errors produced by the terminal dashboard lifecycle and runtime.
#[derive(Debug, Error)]
pub enum TuiError {
    /// Underlying terminal I/O or Ratatui draw error.
    #[error("terminal I/O error: {0}")]
    Io(#[from] io::Error),
    /// Frontend-agnostic backend error.
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// Terminal host integration error.
    #[error(transparent)]
    Host(#[from] HostError),
    /// Subprocess execution error during interactive handoff.
    #[error(transparent)]
    Program(#[from] ProgramError),
    /// Interactive terminal is required to launch the dashboard.
    #[error("interactive terminal required (stdin and stdout must be a TTY)")]
    NotATty,
}

/// Low-level terminal mode operations abstracted for deterministic offline testing.
pub trait TerminalOps: fmt::Debug + Send {
    /// Enables terminal raw mode.
    ///
    /// # Errors
    /// Returns an I/O error if raw mode cannot be enabled.
    fn enter_raw_mode(&mut self) -> io::Result<()>;

    /// Disables terminal raw mode, restoring cooked mode.
    ///
    /// # Errors
    /// Returns an I/O error if raw mode cannot be disabled.
    fn leave_raw_mode(&mut self) -> io::Result<()>;

    /// Enters the terminal alternate screen buffer.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn enter_alt_screen(&mut self) -> io::Result<()>;

    /// Leaves the terminal alternate screen buffer.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn leave_alt_screen(&mut self) -> io::Result<()>;

    /// Enables terminal mouse event reporting.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn enable_mouse_capture(&mut self) -> io::Result<()>;

    /// Disables terminal mouse event reporting.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn disable_mouse_capture(&mut self) -> io::Result<()>;

    /// Enables bracketed paste mode so pasted text is delivered as data only.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn enable_bracketed_paste(&mut self) -> io::Result<()>;

    /// Disables bracketed paste mode.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn disable_bracketed_paste(&mut self) -> io::Result<()>;

    /// Hides the terminal cursor.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn hide_cursor(&mut self) -> io::Result<()>;

    /// Restores cursor visibility.
    ///
    /// # Errors
    /// Returns an I/O error if the escape sequence cannot be written.
    fn show_cursor(&mut self) -> io::Result<()>;

    /// Flushes buffered terminal writes.
    ///
    /// # Errors
    /// Returns an I/O error if flushing fails.
    fn flush(&mut self) -> io::Result<()>;

    /// Returns `true` when this ops implementation controls the live process terminal tracked by
    /// the global panic hook.
    fn tracks_global_live_terminal(&self) -> bool {
        false
    }
}

/// Production [`TerminalOps`] backed by `crossterm` writing to `W` (typically [`io::Stdout`]).
pub struct CrosstermOps<W: Write + Send = io::Stdout> {
    writer: W,
    live_stdout: bool,
}

impl<W: Write + Send> fmt::Debug for CrosstermOps<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrosstermOps")
            .field("live_stdout", &self.live_stdout)
            .finish_non_exhaustive()
    }
}

impl CrosstermOps<io::Stdout> {
    /// Creates production [`TerminalOps`] bound to process stdout and linked to the chained panic
    /// hook.
    pub fn stdout() -> Self {
        Self {
            writer: io::stdout(),
            live_stdout: true,
        }
    }
}

impl<W: Write + Send> CrosstermOps<W> {
    /// Creates [`CrosstermOps`] writing escape sequences to a custom sink (does not alter global
    /// live-terminal panic tracking).
    pub const fn with_writer(writer: W) -> Self {
        Self {
            writer,
            live_stdout: false,
        }
    }
}

impl<W: Write + Send> TerminalOps for CrosstermOps<W> {
    fn enter_raw_mode(&mut self) -> io::Result<()> {
        enable_raw_mode()
    }

    fn leave_raw_mode(&mut self) -> io::Result<()> {
        disable_raw_mode()
    }

    fn enter_alt_screen(&mut self) -> io::Result<()> {
        execute!(self.writer, EnterAlternateScreen)
    }

    fn leave_alt_screen(&mut self) -> io::Result<()> {
        execute!(self.writer, LeaveAlternateScreen)
    }

    fn enable_mouse_capture(&mut self) -> io::Result<()> {
        execute!(self.writer, EnableMouseCapture)
    }

    fn disable_mouse_capture(&mut self) -> io::Result<()> {
        execute!(self.writer, DisableMouseCapture)
    }

    fn enable_bracketed_paste(&mut self) -> io::Result<()> {
        execute!(self.writer, EnableBracketedPaste)
    }

    fn disable_bracketed_paste(&mut self) -> io::Result<()> {
        execute!(self.writer, DisableBracketedPaste)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        execute!(self.writer, Hide)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        execute!(self.writer, Show)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }

    fn tracks_global_live_terminal(&self) -> bool {
        self.live_stdout
    }
}

/// RAII guard owning terminal raw mode, alternate screen, mouse capture, and bracketed paste.
///
/// Teardown on [`Drop`] or [`Self::restore`] is strictly idempotent and swallows teardown I/O
/// errors so every restoration step still executes.
#[derive(Debug)]
pub struct TerminalGuard<O: TerminalOps> {
    ops: O,
    active: AtomicBool,
}

impl<O: TerminalOps> TerminalGuard<O> {
    /// Enters raw mode, alternate screen, hidden cursor, mouse capture, and bracketed paste.
    ///
    /// If any step fails mid-entry, already-entered modes are rolled back before returning the
    /// error so the terminal is never left partially configured.
    ///
    /// # Errors
    /// Returns [`TuiError::Io`] if entering any required terminal mode fails.
    pub fn enter(ops: O) -> Result<Self, TuiError> {
        let mut guard = Self {
            ops,
            active: AtomicBool::new(false),
        };
        guard.reenter()?;
        Ok(guard)
    }

    /// Returns `true` while the guard currently holds active TUI terminal modes.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Returns a shared reference to the underlying [`TerminalOps`].
    pub const fn ops(&self) -> &O {
        &self.ops
    }

    /// Re-enters full TUI terminal modes after a temporary [`Self::restore`] (for example after
    /// interactive child-attach handoff). No-op if already active.
    ///
    /// # Errors
    /// Returns [`TuiError::Io`] if entering any required mode fails (rolling back partial entry).
    pub fn reenter(&mut self) -> Result<(), TuiError> {
        if self.active.load(Ordering::Acquire) {
            return Ok(());
        }

        if let Err(err) = self.enter_modes_with_rollback() {
            return Err(TuiError::Io(err));
        }

        self.active.store(true, Ordering::Release);
        if self.ops.tracks_global_live_terminal() {
            LIVE_TERMINAL_ACTIVE.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn enter_modes_with_rollback(&mut self) -> io::Result<()> {
        let mut raw_entered = false;
        let mut alt_entered = false;
        let mut cursor_hidden = false;
        let mut mouse_enabled = false;
        let mut paste_enabled = false;

        let res = (|| -> io::Result<()> {
            self.ops.enter_raw_mode()?;
            raw_entered = true;
            self.ops.enter_alt_screen()?;
            alt_entered = true;
            self.ops.hide_cursor()?;
            cursor_hidden = true;
            self.ops.enable_mouse_capture()?;
            mouse_enabled = true;
            self.ops.enable_bracketed_paste()?;
            paste_enabled = true;
            self.ops.flush()?;
            Ok(())
        })();

        if res.is_err() {
            if paste_enabled {
                let _ = self.ops.disable_bracketed_paste();
            }
            if mouse_enabled {
                let _ = self.ops.disable_mouse_capture();
            }
            if alt_entered {
                let _ = self.ops.leave_alt_screen();
            }
            if cursor_hidden {
                let _ = self.ops.show_cursor();
            }
            if raw_entered {
                let _ = self.ops.leave_raw_mode();
            }
            let _ = self.ops.flush();
        }
        res
    }

    /// Restores mouse capture off, bracketed paste off, main screen, visible cursor, and cooked
    /// raw-mode teardown idempotently.
    ///
    /// Calling `restore` multiple times (or dropping after `restore`) is a harmless no-op.
    pub fn restore(&mut self) {
        if !self.active.swap(false, Ordering::AcqRel) {
            return;
        }
        if self.ops.tracks_global_live_terminal() {
            // If the chained panic hook already restored the live terminal during unwind, skip
            // redundant escape writes so teardown stays strictly idempotent.
            if !LIVE_TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
                return;
            }
        }
        restore_ops_sequence(&mut self.ops);
    }
}

impl<O: TerminalOps> Drop for TerminalGuard<O> {
    fn drop(&mut self) {
        self.restore();
    }
}

fn restore_ops_sequence<O: TerminalOps>(ops: &mut O) {
    let _ = ops.disable_mouse_capture();
    let _ = ops.disable_bracketed_paste();
    let _ = ops.leave_alt_screen();
    let _ = ops.show_cursor();
    let _ = ops.leave_raw_mode();
    let _ = ops.flush();
}

/// Restores the live terminal if active, before invoking `previous_hook`.
///
/// Exposed for deterministic panic-hook ordering tests alongside [`install_panic_hook`].
pub fn run_panic_restore_then<O: TerminalOps, F: FnOnce()>(
    guard: &mut TerminalGuard<O>,
    previous_hook: F,
) {
    guard.restore();
    previous_hook();
}

/// Installs a chained [`std::panic::set_hook`] once per process to restore terminal state on panic.
///
/// Restores cooked mode, leaves the alternate screen, disables mouse capture and bracketed paste,
/// and shows the cursor **before** invoking the previous panic hook so panic diagnostics remain
/// readable.
pub fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            if LIVE_TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
                let mut ops = CrosstermOps::stdout();
                restore_ops_sequence(&mut ops);
            }
            previous(panic_info);
        }));
    });
}

/// Suspends the active TUI for an interactive child-attach handoff outside Rex, then reclaims it.
///
/// Follows `docs/architecture.md#interactive-attach-handoff` in exact order:
/// 1. Drop active `event_stream` (releasing stdin reader).
/// 2. Restore cooked terminal state (`mouse off`, `paste off`, `leave alt screen`, `show cursor`,
///    `disable raw mode`).
/// 3. Run `runner.run_interactive_handoff(spec).await`.
/// 4. Re-enter raw mode, alternate screen, mouse capture, and bracketed paste (even if the child
///    exited non-zero or errored).
/// 5. Call `terminal.clear()`.
/// 6. Dispatch immediate refresh via `on_refresh`.
/// 7. Recreate `event_stream`.
///
/// # Errors
/// Returns [`TuiError`] if re-entering TUI modes or clearing the terminal fails. Child execution
/// failures are returned inside the inner `Result<i32, ProgramError>` after TUI restoration.
#[allow(clippy::too_many_arguments)]
pub async fn suspend_for_handoff<O, B, S, MkStream, OnRefresh, RefreshFut>(
    guard: &mut TerminalGuard<O>,
    event_stream: &mut Option<S>,
    terminal: &mut Terminal<B>,
    runner: &dyn ProgramRunner,
    spec: &ProgramSpec,
    make_stream: MkStream,
    on_refresh: OnRefresh,
) -> Result<Result<i32, ProgramError>, TuiError>
where
    O: TerminalOps,
    B: Backend,
    B::Error: fmt::Display,
    MkStream: FnOnce() -> S,
    OnRefresh: FnOnce() -> RefreshFut,
    RefreshFut: Future<Output = ()>,
{
    // 1. Release stdin reader before surrendering /dev/tty.
    *event_stream = None;

    // 2. Restore cooked terminal mode before spawning interactive child.
    guard.restore();

    // 3. Execute interactive child inheriting stdio.
    let child_outcome = runner.run_interactive_handoff(spec).await;

    // 4. Unconditionally reclaim TUI terminal modes even if the child failed.
    guard.reenter()?;

    // 5. Force full screen redraw so child output artifacts cannot remain.
    terminal
        .clear()
        .map_err(|err| io::Error::other(err.to_string()))?;

    // 6. Trigger immediate backend refresh so post-attach state updates promptly.
    on_refresh().await;

    // 7. Recreate input event stream now that TUI owns /dev/tty again.
    *event_stream = Some(make_stream());

    Ok(child_outcome)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use ratatui::backend::TestBackend;
    use riposte_app::program::{BoxFuture, ProgramOutput, ProgramStream};
    use tokio_util::sync::CancellationToken;

    use super::*;

    #[derive(Debug, Default, Clone)]
    struct SharedLog(Arc<Mutex<Vec<String>>>);

    impl SharedLog {
        fn push(&self, entry: impl Into<String>) {
            if let Ok(mut guard) = self.0.lock() {
                guard.push(entry.into());
            }
        }

        fn entries(&self) -> Vec<String> {
            self.0.lock().map_or_else(|_| Vec::new(), |g| g.clone())
        }
    }

    #[derive(Debug)]
    struct SpyTerminalOps {
        log: SharedLog,
        fail_on: Option<&'static str>,
    }

    impl SpyTerminalOps {
        fn new(log: SharedLog) -> Self {
            Self { log, fail_on: None }
        }

        fn failing_on(log: SharedLog, step: &'static str) -> Self {
            Self {
                log,
                fail_on: Some(step),
            }
        }

        fn record(&self, step: &'static str) -> io::Result<()> {
            self.log.push(step);
            if self.fail_on == Some(step) {
                return Err(io::Error::other(format!("simulated failure on {step}")));
            }
            Ok(())
        }
    }

    impl TerminalOps for SpyTerminalOps {
        fn enter_raw_mode(&mut self) -> io::Result<()> {
            self.record("enter_raw_mode")
        }

        fn leave_raw_mode(&mut self) -> io::Result<()> {
            self.record("leave_raw_mode")
        }

        fn enter_alt_screen(&mut self) -> io::Result<()> {
            self.record("enter_alt_screen")
        }

        fn leave_alt_screen(&mut self) -> io::Result<()> {
            self.record("leave_alt_screen")
        }

        fn enable_mouse_capture(&mut self) -> io::Result<()> {
            self.record("enable_mouse_capture")
        }

        fn disable_mouse_capture(&mut self) -> io::Result<()> {
            self.record("disable_mouse_capture")
        }

        fn enable_bracketed_paste(&mut self) -> io::Result<()> {
            self.record("enable_bracketed_paste")
        }

        fn disable_bracketed_paste(&mut self) -> io::Result<()> {
            self.record("disable_bracketed_paste")
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.record("hide_cursor")
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.record("show_cursor")
        }

        fn flush(&mut self) -> io::Result<()> {
            self.record("flush")
        }
    }

    #[derive(Debug)]
    struct TrackedStream {
        id: usize,
        log: SharedLog,
    }

    impl Drop for TrackedStream {
        fn drop(&mut self) {
            self.log.push(format!("drop_stream_{}", self.id));
        }
    }

    #[derive(Debug)]
    struct SpyProgramRunner {
        log: SharedLog,
        return_error: bool,
    }

    impl ProgramRunner for SpyProgramRunner {
        fn run<'a>(
            &'a self,
            _spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<ProgramOutput, ProgramError>> {
            Box::pin(async {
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
            let program = spec.program.clone();
            let return_error = self.return_error;
            let log = self.log.clone();
            Box::pin(async move {
                log.push(format!("child_handoff:{program}"));
                if return_error {
                    Err(ProgramError::BinaryNotFound { program })
                } else {
                    Ok(0)
                }
            })
        }
    }

    #[test]
    fn guard_enter_drop_and_double_restore_are_ordered_and_idempotent() {
        let log = SharedLog::default();
        let mut guard = TerminalGuard::enter(SpyTerminalOps::new(log.clone()))
            .expect("entering terminal guard succeeds");
        assert!(guard.is_active());

        // First explicit restore tears down every mode cleanly.
        guard.restore();
        assert!(!guard.is_active());

        // Second explicit restore and subsequent Drop are harmless no-ops.
        guard.restore();
        drop(guard);

        assert_eq!(
            log.entries(),
            vec![
                "enter_raw_mode",
                "enter_alt_screen",
                "hide_cursor",
                "enable_mouse_capture",
                "enable_bracketed_paste",
                "flush",
                "disable_mouse_capture",
                "disable_bracketed_paste",
                "leave_alt_screen",
                "show_cursor",
                "leave_raw_mode",
                "flush",
            ]
        );
    }

    #[test]
    fn guard_rolls_back_partial_entry_on_failure() {
        let log = SharedLog::default();
        let err = TerminalGuard::enter(SpyTerminalOps::failing_on(
            log.clone(),
            "enable_bracketed_paste",
        ))
        .expect_err("simulated paste failure must surface");
        assert!(matches!(err, TuiError::Io(_)));

        assert_eq!(
            log.entries(),
            vec![
                "enter_raw_mode",
                "enter_alt_screen",
                "hide_cursor",
                "enable_mouse_capture",
                "enable_bracketed_paste",
                "disable_mouse_capture",
                "leave_alt_screen",
                "show_cursor",
                "leave_raw_mode",
                "flush",
            ]
        );
    }

    #[test]
    fn chained_panic_restore_runs_before_previous_hook_and_drop_is_noop() {
        let log = SharedLog::default();
        let mut guard =
            TerminalGuard::enter(SpyTerminalOps::new(log.clone())).expect("guard enters cleanly");
        let hook_log = log.clone();

        run_panic_restore_then(&mut guard, move || {
            hook_log.push("previous_panic_hook");
        });
        drop(guard);

        let entries = log.entries();
        let leave_raw_pos = entries
            .iter()
            .position(|e| e == "leave_raw_mode")
            .expect("leave_raw_mode recorded");
        let prev_hook_pos = entries
            .iter()
            .position(|e| e == "previous_panic_hook")
            .expect("previous_panic_hook recorded");
        assert!(
            leave_raw_pos < prev_hook_pos,
            "terminal must be restored BEFORE previous panic hook runs: {entries:?}"
        );
        // Drop after panic restore must not emit a duplicate teardown.
        assert_eq!(entries.iter().filter(|e| *e == "leave_raw_mode").count(), 1);
    }

    #[tokio::test]
    async fn suspend_for_handoff_drops_stream_restores_runs_child_and_reclaims_terminal() {
        let log = SharedLog::default();
        let mut guard =
            TerminalGuard::enter(SpyTerminalOps::new(log.clone())).expect("guard enters cleanly");
        let mut stream = Some(TrackedStream {
            id: 1,
            log: log.clone(),
        });
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).expect("test backend constructs");
        let runner = SpyProgramRunner {
            log: log.clone(),
            return_error: false,
        };
        let spec = ProgramSpec::new("claude").args(["attach", "sess-1"]);

        let refresh_log = log.clone();
        let stream_log = log.clone();
        let outcome = suspend_for_handoff(
            &mut guard,
            &mut stream,
            &mut terminal,
            &runner,
            &spec,
            move || {
                stream_log.push("create_stream_2");
                TrackedStream {
                    id: 2,
                    log: stream_log,
                }
            },
            move || async move {
                refresh_log.push("refresh_dispatched");
            },
        )
        .await
        .expect("handoff restores TUI cleanly");

        assert_eq!(outcome.expect("child exited cleanly"), 0);
        assert!(guard.is_active());
        assert_eq!(stream.as_ref().map(|s| s.id), Some(2));

        // Verify exact handoff ordering after initial enter.
        let entries = log.entries();
        let after_enter = &entries[6..];
        assert_eq!(
            after_enter,
            &[
                "drop_stream_1",
                "disable_mouse_capture",
                "disable_bracketed_paste",
                "leave_alt_screen",
                "show_cursor",
                "leave_raw_mode",
                "flush",
                "child_handoff:claude",
                "enter_raw_mode",
                "enter_alt_screen",
                "hide_cursor",
                "enable_mouse_capture",
                "enable_bracketed_paste",
                "flush",
                "refresh_dispatched",
                "create_stream_2",
            ]
        );
    }

    #[tokio::test]
    async fn suspend_for_handoff_reclaims_terminal_even_when_child_errors() {
        let log = SharedLog::default();
        let mut guard =
            TerminalGuard::enter(SpyTerminalOps::new(log.clone())).expect("guard enters cleanly");
        let mut stream = Some(TrackedStream {
            id: 1,
            log: log.clone(),
        });
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).expect("test backend constructs");
        let runner = SpyProgramRunner {
            log: log.clone(),
            return_error: true,
        };
        let spec = ProgramSpec::new("missing-agent");

        let refresh_log = log.clone();
        let stream_log = log.clone();
        let outcome = suspend_for_handoff(
            &mut guard,
            &mut stream,
            &mut terminal,
            &runner,
            &spec,
            move || {
                stream_log.push("create_stream_2");
                TrackedStream {
                    id: 2,
                    log: stream_log,
                }
            },
            move || async move {
                refresh_log.push("refresh_dispatched");
            },
        )
        .await
        .expect("TUI reclaims cleanly even when child errors");

        assert!(matches!(outcome, Err(ProgramError::BinaryNotFound { .. })));
        assert!(guard.is_active());
        assert_eq!(stream.as_ref().map(|s| s.id), Some(2));
    }
}
