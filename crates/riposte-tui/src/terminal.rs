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

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::style::{
    Attribute, Color as CtColor, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use riposte_app::backend::BackendError;
use riposte_app::host::HostError;
use riposte_app::program::{ProgramError, ProgramRunner, ProgramSpec};
use riposte_core::clean::clean_single_line;
use riposte_core::pull::PrKey;
use thiserror::Error;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::views::Osc8Link;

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

    /// Emits a positioned `OSC 8` clickable pull request hyperlink strictly on verified hosts.
    ///
    /// The caller MUST gate invocations behind `HostCapabilities::osc8_hyperlinks == true`, clip
    /// `label` to at most `width` terminal cells, and construct URLs exclusively via
    /// [`PrKey::github_url`]. Default implementation is a no-op so unverified hosts and minimal
    /// test doubles emit zero escape sequences.
    ///
    /// # Errors
    /// Returns an I/O error if writing to the terminal sink fails.
    fn emit_osc8_link(
        &mut self,
        _col: u16,
        _row: u16,
        _width: u16,
        _pr_key: &PrKey,
        _label: &str,
        _style: Style,
    ) -> io::Result<()> {
        Ok(())
    }

    /// Emits a positioned multi-run styled `OSC 8` pull request hyperlink strictly on verified hosts,
    /// preserving each span's exact foreground/background/modifiers inside a single clickable link.
    ///
    /// Defaults to emitting a single-style link via [`Self::emit_osc8_link`] so minimal test
    /// doubles remain compatible.
    ///
    /// # Errors
    /// Returns an I/O error if writing to the terminal sink fails.
    #[allow(clippy::too_many_arguments)]
    fn emit_osc8_styled_link(
        &mut self,
        col: u16,
        row: u16,
        width: u16,
        pr_key: &PrKey,
        label: &str,
        fallback_style: Style,
        _styled_runs: &[(String, Style)],
    ) -> io::Result<()> {
        self.emit_osc8_link(col, row, width, pr_key, label, fallback_style)
    }

    /// Restores terminal cursor visibility and position after out-of-band `OSC 8` writes.
    ///
    /// When `cursor` is `Some((col, row))`, positions and shows the cursor there; otherwise hides
    /// the cursor cleanly.
    ///
    /// # Errors
    /// Returns an I/O error if writing to the terminal sink fails.
    fn restore_cursor(&mut self, _cursor: Option<(u16, u16)>) -> io::Result<()> {
        Ok(())
    }

    /// Returns `true` when this ops implementation controls the live process terminal tracked by
    /// the global panic hook.
    fn tracks_global_live_terminal(&self) -> bool {
        false
    }
}

/// Clips sanitized single-line `label` strictly to at most `max_cells` terminal columns at
/// grapheme cluster boundaries so out-of-band `OSC 8` output can never overwrite adjacent cells.
pub fn clip_osc8_label(label: &str, max_cells: u16) -> String {
    let clean = clean_single_line(label);
    let limit = usize::from(max_cells);
    if limit == 0 || clean.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for grapheme in clean.graphemes(true) {
        let gw = UnicodeWidthStr::width(grapheme);
        if gw == 0 {
            continue;
        }
        if used + gw > limit {
            break;
        }
        out.push_str(grapheme);
        used += gw;
    }
    out
}

/// Formats an `OSC 8` hyperlink escape sequence strictly from [`PrKey::github_url`] and sanitized
/// single-line `label` text.
pub fn format_osc8_pr_link(pr_key: &PrKey, label: &str) -> String {
    let url = pr_key.github_url();
    let safe_label = clean_single_line(label);
    format!("\x1b]8;;{url}\x1b\\{safe_label}\x1b]8;;\x1b\\")
}

/// Emits all verified-host `OSC 8` link spans clipped strictly to each span's recorded cell width
/// and restores cursor visibility/position cleanly afterward.
///
/// # Errors
/// Returns an I/O error if writing or flushing any escape sequence fails.
pub fn emit_osc8_links<O: TerminalOps>(
    ops: &mut O,
    links: &[Osc8Link],
    cursor: Option<(u16, u16)>,
) -> io::Result<()> {
    let mut emitted_any = false;
    for link in links {
        if link.width == 0 || link.label.is_empty() {
            continue;
        }
        if link.styled_runs.is_empty() {
            ops.emit_osc8_link(
                link.col,
                link.row,
                link.width,
                &link.pr_key,
                &link.label,
                link.style,
            )?;
        } else {
            ops.emit_osc8_styled_link(
                link.col,
                link.row,
                link.width,
                &link.pr_key,
                &link.label,
                link.style,
                &link.styled_runs,
            )?;
        }
        emitted_any = true;
    }
    if emitted_any {
        ops.restore_cursor(cursor)?;
        ops.flush()?;
    }
    Ok(())
}

const fn ratatui_to_ct_color(color: Color) -> CtColor {
    match color {
        Color::Reset => CtColor::Reset,
        Color::Black => CtColor::Black,
        Color::Red => CtColor::DarkRed,
        Color::Green => CtColor::DarkGreen,
        Color::Yellow => CtColor::DarkYellow,
        Color::Blue => CtColor::DarkBlue,
        Color::Magenta => CtColor::DarkMagenta,
        Color::Cyan => CtColor::DarkCyan,
        Color::Gray => CtColor::Grey,
        Color::DarkGray => CtColor::DarkGrey,
        Color::LightRed => CtColor::Red,
        Color::LightGreen => CtColor::Green,
        Color::LightYellow => CtColor::Yellow,
        Color::LightBlue => CtColor::Blue,
        Color::LightMagenta => CtColor::Magenta,
        Color::LightCyan => CtColor::Cyan,
        Color::White => CtColor::White,
        Color::Rgb(r, g, b) => CtColor::Rgb { r, g, b },
        Color::Indexed(idx) => CtColor::AnsiValue(idx),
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

    fn emit_osc8_link(
        &mut self,
        col: u16,
        row: u16,
        width: u16,
        pr_key: &PrKey,
        label: &str,
        style: Style,
    ) -> io::Result<()> {
        let clipped = clip_osc8_label(label, width);
        if clipped.is_empty() {
            return Ok(());
        }
        execute!(self.writer, MoveTo(col, row))?;
        if let Some(fg) = style.fg.map(ratatui_to_ct_color) {
            execute!(self.writer, SetForegroundColor(fg))?;
        }
        if let Some(bg) = style.bg.map(ratatui_to_ct_color) {
            execute!(self.writer, SetBackgroundColor(bg))?;
        }
        if style.add_modifier.contains(Modifier::BOLD) {
            execute!(self.writer, SetAttribute(Attribute::Bold))?;
        }
        if style.add_modifier.contains(Modifier::DIM) {
            execute!(self.writer, SetAttribute(Attribute::Dim))?;
        }
        if style.add_modifier.contains(Modifier::UNDERLINED) {
            execute!(self.writer, SetAttribute(Attribute::Underlined))?;
        }
        if style.add_modifier.contains(Modifier::REVERSED) {
            execute!(self.writer, SetAttribute(Attribute::Reverse))?;
        }
        if style.add_modifier.contains(Modifier::ITALIC) {
            execute!(self.writer, SetAttribute(Attribute::Italic))?;
        }
        let seq = format_osc8_pr_link(pr_key, &clipped);
        self.writer.write_all(seq.as_bytes())?;
        execute!(self.writer, SetAttribute(Attribute::Reset), ResetColor)?;
        self.writer.flush()
    }

    fn emit_osc8_styled_link(
        &mut self,
        col: u16,
        row: u16,
        width: u16,
        pr_key: &PrKey,
        label: &str,
        fallback_style: Style,
        styled_runs: &[(String, Style)],
    ) -> io::Result<()> {
        if styled_runs.is_empty() || width == 0 {
            return self.emit_osc8_link(col, row, width, pr_key, label, fallback_style);
        }
        let url = pr_key.github_url();
        execute!(self.writer, MoveTo(col, row))?;
        write!(self.writer, "\x1b]8;;{url}\x1b\\")?;
        let mut remaining = width;
        for (text, style) in styled_runs {
            if remaining == 0 {
                break;
            }
            let clipped = clip_osc8_label(text, remaining);
            if clipped.is_empty() {
                continue;
            }
            let used = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(remaining);
            remaining = remaining.saturating_sub(used);
            execute!(self.writer, SetAttribute(Attribute::Reset), ResetColor)?;
            if let Some(fg) = style.fg.map(ratatui_to_ct_color) {
                execute!(self.writer, SetForegroundColor(fg))?;
            }
            if let Some(bg) = style.bg.map(ratatui_to_ct_color) {
                execute!(self.writer, SetBackgroundColor(bg))?;
            }
            if style.add_modifier.contains(Modifier::BOLD) {
                execute!(self.writer, SetAttribute(Attribute::Bold))?;
            }
            if style.add_modifier.contains(Modifier::DIM) {
                execute!(self.writer, SetAttribute(Attribute::Dim))?;
            }
            if style.add_modifier.contains(Modifier::UNDERLINED) {
                execute!(self.writer, SetAttribute(Attribute::Underlined))?;
            }
            if style.add_modifier.contains(Modifier::REVERSED) {
                execute!(self.writer, SetAttribute(Attribute::Reverse))?;
            }
            if style.add_modifier.contains(Modifier::ITALIC) {
                execute!(self.writer, SetAttribute(Attribute::Italic))?;
            }
            self.writer.write_all(clipped.as_bytes())?;
        }
        self.writer.write_all(b"\x1b]8;;\x1b\\")?;
        execute!(self.writer, SetAttribute(Attribute::Reset), ResetColor)?;
        self.writer.flush()
    }

    fn restore_cursor(&mut self, cursor: Option<(u16, u16)>) -> io::Result<()> {
        match cursor {
            Some((col, row)) => execute!(self.writer, MoveTo(col, row), Show)?,
            None => execute!(self.writer, Hide)?,
        }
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

    /// Returns a mutable reference to the underlying [`TerminalOps`].
    pub const fn ops_mut(&mut self) -> &mut O {
        &mut self.ops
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

/// Clears the terminal screen and invalidates Ratatui's internal diff buffers without issuing a
/// `CSI 6 n` (`ESC[6n`) cursor-position query (`Backend::get_cursor_position`).
///
/// Ratatui's `Terminal::clear()` queries `get_cursor_position()`, which stalls for up to 2 seconds
/// or fails in PTYs, multiplexers, and terminals that do not respond to DSR requests.
///
/// # Errors
/// Returns [`TuiError::Io`] if clearing the backend, moving the cursor to origin, querying
/// terminal size, or resetting internal buffers fails.
pub fn clear_without_cursor_query<B>(terminal: &mut Terminal<B>) -> Result<(), TuiError>
where
    B: Backend,
    B::Error: fmt::Display,
{
    terminal
        .backend_mut()
        .clear()
        .map_err(|err| io::Error::other(err.to_string()))?;
    terminal
        .backend_mut()
        .set_cursor_position(Position::ORIGIN)
        .map_err(|err| io::Error::other(err.to_string()))?;
    let size = terminal
        .backend()
        .size()
        .map_err(|err| io::Error::other(err.to_string()))?;
    terminal
        .resize(Rect::from((Position::ORIGIN, size)))
        .map_err(|err| io::Error::other(err.to_string()))?;
    Ok(())
}

/// Drop guard keeping cooked terminal state restored if [`suspend_for_handoff`] unwinds or fails
/// before completing all reclaim steps.
struct HandoffSuspendGuard<'a, O: TerminalOps> {
    guard: &'a mut TerminalGuard<O>,
    completed: bool,
}

impl<'a, O: TerminalOps> HandoffSuspendGuard<'a, O> {
    const fn new(guard: &'a mut TerminalGuard<O>) -> Self {
        Self {
            guard,
            completed: false,
        }
    }

    fn disarm(mut self) {
        self.completed = true;
    }
}

impl<O: TerminalOps> Drop for HandoffSuspendGuard<'_, O> {
    fn drop(&mut self) {
        if !self.completed {
            // Idempotent: when unwinding during the child runner (already suspended), this is a
            // no-op leaving cooked mode intact without duplicate teardown; when unwinding or
            // failing after `reenter()`, this immediately restores cooked mode so raw mode is
            // never left enabled.
            self.guard.restore();
        }
    }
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
/// 5. Clear the screen and reset Ratatui's diff buffers via [`clear_without_cursor_query`]
///    (without issuing `ESC[6n`).
/// 6. Dispatch immediate refresh via `on_refresh`.
/// 7. Recreate `event_stream`.
///
/// # Panic safety
/// The suspended/reclaiming lifecycle is guarded by an internal RAII drop guard. If `runner`
/// panics while unwinding, cooked mode stays cleanly restored and [`TerminalGuard`] remains
/// inactive (no re-entry and no duplicate teardown). If any post-reentry step fails, panics, or
/// is cancelled, the guard immediately restores cooked mode so raw mode is never left enabled.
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

    let suspend_guard = HandoffSuspendGuard::new(guard);

    // 3. Execute interactive child inheriting stdio.
    let child_outcome = runner.run_interactive_handoff(spec).await;

    // 4. Unconditionally reclaim TUI terminal modes even if the child failed.
    suspend_guard.guard.reenter()?;

    // 5. Force full screen redraw without issuing `ESC[6n` cursor-position queries.
    clear_without_cursor_query(terminal)?;

    // 6. Trigger immediate backend refresh so post-attach state updates promptly.
    on_refresh().await;

    // 7. Recreate input event stream now that TUI owns /dev/tty again.
    *event_stream = Some(make_stream());

    suspend_guard.disarm();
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

    /// Backend spy wrapping `TestBackend` that fails and records any `get_cursor_position` call
    /// (simulating PTYs/multiplexers that do not answer `ESC[6n` DSR queries) and counts `draw`
    /// cell updates.
    struct NoDsrSpyBackend {
        inner: TestBackend,
        cursor_query_called: Arc<AtomicBool>,
        draw_cell_count: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl NoDsrSpyBackend {
        fn new(
            width: u16,
            height: u16,
        ) -> (Self, Arc<AtomicBool>, Arc<std::sync::atomic::AtomicUsize>) {
            let cursor_query_called = Arc::new(AtomicBool::new(false));
            let draw_cell_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    inner: TestBackend::new(width, height),
                    cursor_query_called: cursor_query_called.clone(),
                    draw_cell_count: draw_cell_count.clone(),
                },
                cursor_query_called,
                draw_cell_count,
            )
        }
    }

    impl Backend for NoDsrSpyBackend {
        type Error = io::Error;

        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            let collected: Vec<_> = content.collect();
            self.draw_cell_count
                .fetch_add(collected.len(), Ordering::SeqCst);
            let _ = self.inner.draw(collected.into_iter());
            Ok(())
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            let _ = self.inner.hide_cursor();
            Ok(())
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            let _ = self.inner.show_cursor();
            Ok(())
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            self.cursor_query_called.store(true, Ordering::SeqCst);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "simulated non-responding PTY: ESC[6n must not be queried",
            ))
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            let _ = self.inner.set_cursor_position(position);
            Ok(())
        }

        fn clear(&mut self) -> io::Result<()> {
            let _ = self.inner.clear();
            Ok(())
        }

        fn clear_region(&mut self, clear_type: ratatui::backend::ClearType) -> io::Result<()> {
            let _ = self.inner.clear_region(clear_type);
            Ok(())
        }

        fn size(&self) -> io::Result<ratatui::layout::Size> {
            Ok(self.inner.size().unwrap_or_else(|e| match e {}))
        }

        fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
            Ok(self.inner.window_size().unwrap_or_else(|e| match e {}))
        }

        fn flush(&mut self) -> io::Result<()> {
            let _ = self.inner.flush();
            Ok(())
        }
    }

    #[tokio::test]
    async fn clear_without_cursor_query_and_handoff_never_issue_dsr_query() {
        let log = SharedLog::default();
        let mut guard =
            TerminalGuard::enter(SpyTerminalOps::new(log.clone())).expect("guard enters cleanly");
        let mut stream = Some(TrackedStream {
            id: 1,
            log: log.clone(),
        });
        let (spy_backend, cursor_queried, draw_cells) = NoDsrSpyBackend::new(40, 12);
        let mut terminal = Terminal::new(spy_backend).expect("terminal constructs");

        // Startup clear must succeed without calling get_cursor_position.
        clear_without_cursor_query(&mut terminal).expect("startup clear succeeds without DSR");
        assert!(
            !cursor_queried.load(Ordering::SeqCst),
            "startup clear must never call get_cursor_position"
        );

        // Draw an initial frame containing text.
        terminal
            .draw(|frame| {
                if let Some(cell) = frame.buffer_mut().cell_mut((0, 0)) {
                    cell.set_symbol("X");
                }
            })
            .expect("initial draw succeeds");
        let after_first_draw = draw_cells.load(Ordering::SeqCst);
        assert!(after_first_draw > 0);

        // Handoff recovery must also clear and invalidate buffers without calling get_cursor_position.
        let runner = SpyProgramRunner {
            log: log.clone(),
            return_error: false,
        };
        let spec = ProgramSpec::new("claude").args(["attach", "sess-no-dsr"]);
        let stream_log = log.clone();
        let child_exit = suspend_for_handoff(
            &mut guard,
            &mut stream,
            &mut terminal,
            &runner,
            &spec,
            move || TrackedStream {
                id: 2,
                log: stream_log,
            },
            || async {},
        )
        .await
        .expect("handoff completes without DSR");
        assert_eq!(child_exit.expect("child exits cleanly"), 0);
        assert!(
            !cursor_queried.load(Ordering::SeqCst),
            "handoff recovery must never call get_cursor_position"
        );

        // Drawing the exact same content again MUST emit cells because diff buffers were reset.
        terminal
            .draw(|frame| {
                if let Some(cell) = frame.buffer_mut().cell_mut((0, 0)) {
                    cell.set_symbol("X");
                }
            })
            .expect("post-handoff redraw succeeds");
        assert!(
            draw_cells.load(Ordering::SeqCst) > after_first_draw,
            "clear_without_cursor_query must reset Ratatui's diff buffer so full frame redraws"
        );
    }

    #[derive(Debug)]
    struct PanickingProgramRunner {
        log: SharedLog,
    }

    impl ProgramRunner for PanickingProgramRunner {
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

        #[allow(clippy::panic)]
        fn run_interactive_handoff<'a>(
            &'a self,
            spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            let program = spec.program.clone();
            let log = self.log.clone();
            Box::pin(async move {
                log.push(format!("child_handoff_panic:{program}"));
                panic!("simulated interactive runner panic");
            })
        }
    }

    #[test]
    fn suspend_for_handoff_preserves_cooked_mode_and_guard_consistency_on_runner_panic() {
        let log = SharedLog::default();
        let mut guard =
            TerminalGuard::enter(SpyTerminalOps::new(log.clone())).expect("guard enters cleanly");
        let mut stream = Some(TrackedStream {
            id: 1,
            log: log.clone(),
        });
        let mut terminal =
            Terminal::new(TestBackend::new(80, 24)).expect("test backend constructs");
        let runner = PanickingProgramRunner { log: log.clone() };
        let spec = ProgramSpec::new("claude").args(["attach", "sess-panic"]);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime builds");

        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rt.block_on(suspend_for_handoff(
                &mut guard,
                &mut stream,
                &mut terminal,
                &runner,
                &spec,
                || TrackedStream {
                    id: 2,
                    log: log.clone(),
                },
                || async {},
            ))
        }));

        assert!(panic_res.is_err(), "runner panic must unwind");
        assert!(
            !guard.is_active(),
            "raw mode must stay disabled (cooked mode restored) after runner panic"
        );
        assert!(
            stream.is_none(),
            "input event stream must remain released after runner panic"
        );

        // Dropping the guard afterward must NOT emit duplicate teardown operations.
        drop(guard);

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
                "child_handoff_panic:claude",
            ]
        );
    }

    #[test]
    #[allow(clippy::panic)]
    fn suspend_for_handoff_restores_cooked_mode_if_post_reenter_step_panics() {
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
        let spec = ProgramSpec::new("claude").args(["attach", "sess-refresh-panic"]);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime builds");

        let refresh_log = log.clone();
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rt.block_on(suspend_for_handoff(
                &mut guard,
                &mut stream,
                &mut terminal,
                &runner,
                &spec,
                || TrackedStream {
                    id: 2,
                    log: log.clone(),
                },
                move || async move {
                    refresh_log.push("refresh_panic");
                    panic!("simulated post-reenter panic");
                },
            ))
        }));

        assert!(panic_res.is_err(), "post-reenter panic must unwind");
        assert!(
            !guard.is_active(),
            "HandoffSuspendGuard must restore cooked mode when post-reenter step panics"
        );

        // Subsequent drop must be a harmless no-op.
        drop(guard);

        let entries = log.entries();
        let enter_count = entries.iter().filter(|e| *e == "enter_raw_mode").count();
        let leave_count = entries.iter().filter(|e| *e == "leave_raw_mode").count();
        assert_eq!(enter_count, 2);
        assert_eq!(
            leave_count, 2,
            "every enter_raw_mode must be paired with exactly one leave_raw_mode: {entries:?}"
        );
    }
}
