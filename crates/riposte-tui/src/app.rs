//! Zero-CPU idle baseline TUI event loop, local dashboard state, stable selection survival,
//! keyboard navigation, dynamic tab-title deduplication, and interactive attach handoff.

use std::fmt;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use crossterm::event::{
    Event, EventStream, KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use futures_core::Stream;
use jiff::tz::TimeZone;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::{Frame, Terminal};
use riposte_app::agent::{AttachOutcome, SessionTarget};
use riposte_app::backend::{DashboardSnapshot, UiBackend, UserAction};
use riposte_app::config::{FocusContext, KeyAction, KeyCode};
use riposte_app::host::{HostCapabilities, TerminalHost};
use riposte_app::program::{BoxFuture, ProgramRunner};
use riposte_core::board::AttentionGroup;
use riposte_core::pull::PrKey;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::terminal::{
    CrosstermOps, TerminalGuard, TerminalOps, TuiError, install_panic_hook, suspend_for_handoff,
};
use crate::theme::{Theme, ThemeInput};
use crate::views::{
    BoardLayout, FocusedPane, HitMap, LayoutBreakpoint, PhoneSurface, ViewContext,
    render_dashboard, visible_board_items,
};

// ---------------------------------------------------------------------------
// Local UI state & stable selection survival
// ---------------------------------------------------------------------------

/// Side effect produced by handling a terminal input event, executed asynchronously by [`TuiApp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingEffect {
    /// Dispatch a typed identity-targeted action to [`UiBackend`].
    Dispatch(UserAction),
    /// Focus or interactively attach to an active linked coding agent session.
    AttachSession(SessionTarget),
}

/// Frontend-local dashboard state owned solely by `riposte-tui` (never pushed into `riposte-app`).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone)]
pub struct UiState {
    /// Active team tab (`0` = `All`, `1..=N` = configured team `index - 1`).
    pub active_team_index: usize,
    /// Currently selected pull request key.
    pub selected_pr: Option<PrKey>,
    /// Desktop focused pane (`List` or `Details`).
    pub focused_pane: FocusedPane,
    /// Narrow/phone active surface (`List`, `Details`, or `History`).
    pub phone_surface: PhoneSurface,
    /// Vertical scroll offset in the pull request list.
    pub list_scroll: usize,
    /// Vertical scroll offset in the details or phone history pane.
    pub details_scroll: usize,
    /// Whether `Done today` is expanded past the default 5-item cap.
    pub done_today_expanded: bool,
    /// Theme resolution inputs (capabilities, bold-brightening, ambiguous-wide, emoji).
    pub theme_input: ThemeInput,
    /// Resolved accessible theme.
    pub theme: Theme,
    /// Explicit local timezone for `HH:MM` display formatting.
    pub time_zone: TimeZone,
    /// Hit rectangles recorded by the most recent render pass.
    pub hit_map: HitMap,
    /// Breakpoint active during the most recent render pass.
    pub last_breakpoint: LayoutBreakpoint,
    /// Dirty flag gating rendering (ensuring 0 redraws while idle).
    pub dirty: bool,
    /// Request flag to exit the event loop cleanly.
    pub should_quit: bool,
    /// Total number of frames rendered so far (used by zero-CPU idle tests).
    pub render_count: u64,
    last_visible_order: Vec<PrKey>,
    selected_was_done: bool,
    last_tab_title_key: Option<(usize, bool)>,
}

impl UiState {
    /// Creates initial dashboard UI state from probed terminal capabilities and explicit timezone.
    pub fn new(theme_input: ThemeInput, time_zone: TimeZone) -> Self {
        let theme = Theme::resolve(&theme_input);
        Self {
            active_team_index: 0,
            selected_pr: None,
            focused_pane: FocusedPane::List,
            phone_surface: PhoneSurface::List,
            list_scroll: 0,
            details_scroll: 0,
            done_today_expanded: false,
            theme_input,
            theme,
            time_zone,
            hit_map: HitMap::default(),
            last_breakpoint: LayoutBreakpoint::Wide,
            dirty: true,
            should_quit: false,
            render_count: 0,
            last_visible_order: Vec::new(),
            selected_was_done: false,
            last_tab_title_key: None,
        }
    }

    /// Synchronizes team bounds, theme emoji flag, and stable `PrKey` selection against `snapshot`.
    ///
    /// Implements `docs/design.md#focus-and-input` selection survival:
    /// - Retains `selected_pr` through reorder, group changes, and refreshes while visible.
    /// - If the selected open PR was removed, filtered out, or newly merged, selects the next
    ///   surviving open neighbor in the old order, then previous, then first visible open, then
    ///   first visible `Done today`, else `None`.
    /// - Already browsing `Done today` retains its key while visible.
    pub fn sync_with_snapshot(&mut self, snapshot: &DashboardSnapshot) {
        self.sync_with_snapshot_mode(snapshot, false);
    }

    fn sync_with_snapshot_mode(&mut self, snapshot: &DashboardSnapshot, team_changed: bool) {
        // Re-resolve theme if `[look].emoji` changed on config reload.
        if self.theme_input.emoji != snapshot.config.emoji {
            self.theme_input.emoji = snapshot.config.emoji;
            self.theme = Theme::resolve(&self.theme_input);
        }

        // Clamp active team tab if team count shrank.
        let max_team_idx = if snapshot.config.team_keys.len() >= 2 {
            snapshot.config.team_keys.len()
        } else {
            0
        };
        if self.active_team_index > max_team_idx {
            self.active_team_index = 0;
        }

        let (visible, _) =
            visible_board_items(snapshot, self.active_team_index, self.done_today_expanded);

        let visible_open = |key: &PrKey| -> bool {
            visible
                .iter()
                .any(|item| &item.key == key && item.group != AttentionGroup::DoneToday)
        };

        let first_open = || -> Option<PrKey> {
            visible
                .iter()
                .find(|item| item.group == AttentionGroup::NeedsYou)
                .or_else(|| {
                    visible
                        .iter()
                        .find(|item| item.group != AttentionGroup::DoneToday)
                })
                .map(|item| item.key.clone())
        };
        let first_done = || -> Option<PrKey> {
            visible
                .iter()
                .find(|item| item.group == AttentionGroup::DoneToday)
                .map(|item| item.key.clone())
        };

        let resolved = match &self.selected_pr {
            None => first_open().or_else(first_done),
            Some(prev_key) => {
                if let Some(found) = visible.iter().find(|item| &item.key == prev_key) {
                    let newly_merged =
                        !self.selected_was_done && found.group == AttentionGroup::DoneToday;
                    if newly_merged {
                        pick_surviving_neighbor(
                            prev_key,
                            &self.last_visible_order,
                            visible_open,
                            first_open,
                            first_done,
                        )
                    } else {
                        Some(prev_key.clone())
                    }
                } else if team_changed {
                    // A new team starts at its first result when the old key is absent.
                    first_open().or_else(first_done)
                } else {
                    pick_surviving_neighbor(
                        prev_key,
                        &self.last_visible_order,
                        visible_open,
                        first_open,
                        first_done,
                    )
                }
            }
        };

        if resolved != self.selected_pr {
            self.details_scroll = 0;
        }
        self.selected_pr = resolved;
        self.selected_was_done = self.selected_pr.as_ref().is_some_and(|sel| {
            visible
                .iter()
                .find(|item| &item.key == sel)
                .is_some_and(|item| item.group == AttentionGroup::DoneToday)
        });
        self.last_visible_order = visible.iter().map(|item| item.key.clone()).collect();
    }

    /// Renders one frame using [`render_dashboard`], updating `hit_map` and `last_breakpoint`.
    pub fn render(&mut self, frame: &mut Frame<'_>, snapshot: &DashboardSnapshot) -> BoardLayout {
        let ctx = ViewContext {
            active_team_index: self.active_team_index,
            selected_pr: self.selected_pr.as_ref(),
            focused_pane: self.focused_pane,
            phone_surface: self.phone_surface,
            list_scroll: self.list_scroll,
            details_scroll: self.details_scroll,
            done_today_expanded: self.done_today_expanded,
            theme: &self.theme,
            time_zone: &self.time_zone,
        };
        let layout = render_dashboard(frame, snapshot, &ctx, &mut self.hit_map);
        self.last_breakpoint = layout.breakpoint;
        layout
    }

    /// Handles one Crossterm [`Event`], mutating local state and marking `dirty` ONLY when visible
    /// state actually changes.
    pub fn handle_event(
        &mut self,
        event: &Event,
        snapshot: &DashboardSnapshot,
    ) -> Option<PendingEffect> {
        match event {
            Event::Resize(_, _) => {
                self.dirty = true;
                None
            }
            Event::FocusGained => Some(PendingEffect::Dispatch(UserAction::SetFocused {
                focused: true,
            })),
            Event::FocusLost => Some(PendingEffect::Dispatch(UserAction::SetFocused {
                focused: false,
            })),
            Event::Key(key_event) => self.handle_key_event(*key_event, snapshot),
            Event::Mouse(_) | Event::Paste(_) => None,
        }
    }

    /// Handles one keyboard event respecting `snapshot.config.keymap`, repeat/release guards, and
    /// too-small action suspension.
    #[allow(clippy::too_many_lines)]
    pub fn handle_key_event(
        &mut self,
        key: KeyEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<PendingEffect> {
        if key.kind == KeyEventKind::Release {
            return None;
        }

        // Ctrl-C always exits cleanly even on a too-small terminal.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, CtKeyCode::Char('c' | 'C'))
        {
            self.should_quit = true;
            return None;
        }

        let mapped = map_crossterm_key(key)?;
        let global_fallback = match mapped {
            KeyCode::PageUp => Some(KeyAction::PageUp),
            KeyCode::PageDown => Some(KeyAction::PageDown),
            KeyCode::Esc => Some(KeyAction::Back),
            _ => None,
        };
        let action = snapshot
            .config
            .keymap
            .action_for(FocusContext::Board, mapped)
            .or(global_fallback)?;

        // Ignore key repeat for destructive/state-mutating/quit actions.
        if key.kind == KeyEventKind::Repeat && !is_repeatable_navigation(action) {
            return None;
        }

        // Too-small screen suspends board actions while keeping clean Quit accessible.
        if self.last_breakpoint == LayoutBreakpoint::TooSmall {
            if action == KeyAction::Quit {
                self.should_quit = true;
            }
            return None;
        }

        match action {
            KeyAction::Quit => {
                self.should_quit = true;
                None
            }
            KeyAction::Up => {
                self.move_selection(-1, snapshot);
                None
            }
            KeyAction::Down => {
                self.move_selection(1, snapshot);
                None
            }
            KeyAction::PreviousTeam => {
                self.cycle_team(-1, snapshot);
                None
            }
            KeyAction::NextTeam => {
                self.cycle_team(1, snapshot);
                None
            }
            KeyAction::Team0 => {
                self.jump_team(0, snapshot);
                None
            }
            KeyAction::Team1 => {
                self.jump_team(1, snapshot);
                None
            }
            KeyAction::Team2 => {
                self.jump_team(2, snapshot);
                None
            }
            KeyAction::Team3 => {
                self.jump_team(3, snapshot);
                None
            }
            KeyAction::Team4 => {
                self.jump_team(4, snapshot);
                None
            }
            KeyAction::Team5 => {
                self.jump_team(5, snapshot);
                None
            }
            KeyAction::Team6 => {
                self.jump_team(6, snapshot);
                None
            }
            KeyAction::Team7 => {
                self.jump_team(7, snapshot);
                None
            }
            KeyAction::Team8 => {
                self.jump_team(8, snapshot);
                None
            }
            KeyAction::Team9 => {
                self.jump_team(9, snapshot);
                None
            }
            KeyAction::Details => {
                if self.last_breakpoint == LayoutBreakpoint::Narrow {
                    if self.selected_pr.is_some() {
                        self.phone_surface = match self.phone_surface {
                            PhoneSurface::List => PhoneSurface::Details,
                            PhoneSurface::Details | PhoneSurface::History => PhoneSurface::List,
                        };
                        self.details_scroll = 0;
                        self.dirty = true;
                    }
                } else {
                    self.focused_pane = match self.focused_pane {
                        FocusedPane::List => FocusedPane::Details,
                        FocusedPane::Details => FocusedPane::List,
                    };
                    self.dirty = true;
                }
                None
            }
            KeyAction::Main => {
                if self.last_breakpoint == LayoutBreakpoint::Narrow
                    && self.phone_surface == PhoneSurface::List
                {
                    if self.selected_pr.is_some() {
                        self.phone_surface = PhoneSurface::Details;
                        self.details_scroll = 0;
                        self.dirty = true;
                    }
                    return None;
                }
                self.selected_attach_target(snapshot)
                    .map(PendingEffect::AttachSession)
            }
            KeyAction::PageUp => {
                if self.details_scroll > 0 {
                    self.details_scroll = self.details_scroll.saturating_sub(5);
                    self.dirty = true;
                }
                None
            }
            KeyAction::PageDown => {
                self.details_scroll = self.details_scroll.saturating_add(5);
                self.dirty = true;
                None
            }
            KeyAction::More => {
                self.done_today_expanded = !self.done_today_expanded;
                self.sync_with_snapshot(snapshot);
                self.dirty = true;
                None
            }
            KeyAction::Refresh => Some(PendingEffect::Dispatch(UserAction::Refresh {
                force_pr: None,
            })),
            KeyAction::Agent => self
                .selected_attach_target(snapshot)
                .map(PendingEffect::AttachSession),
            KeyAction::Browser => self
                .selected_pr
                .clone()
                .map(|pr_key| PendingEffect::Dispatch(UserAction::OpenBrowser { pr_key })),
            KeyAction::Back => {
                if self.last_breakpoint == LayoutBreakpoint::Narrow {
                    let next = match self.phone_surface {
                        PhoneSurface::History => PhoneSurface::Details,
                        PhoneSurface::Details | PhoneSurface::List => PhoneSurface::List,
                    };
                    if next != self.phone_surface {
                        self.phone_surface = next;
                        self.details_scroll = 0;
                        self.dirty = true;
                    }
                } else if self.focused_pane == FocusedPane::Details {
                    self.focused_pane = FocusedPane::List;
                    self.dirty = true;
                }
                None
            }
            _ => None,
        }
    }

    fn selected_attach_target(&self, snapshot: &DashboardSnapshot) -> Option<SessionTarget> {
        let pr_key = self.selected_pr.as_ref()?;
        let detail = snapshot.pr_details.get(pr_key)?;
        let sess = detail.session.as_ref()?;
        if !sess.can_attach {
            return None;
        }
        Some(SessionTarget {
            session_id: sess.session.session_id.clone(),
            pr_key: pr_key.clone(),
        })
    }

    fn move_selection(&mut self, delta: isize, snapshot: &DashboardSnapshot) {
        let (visible, _) =
            visible_board_items(snapshot, self.active_team_index, self.done_today_expanded);
        if visible.is_empty() {
            return;
        }
        let cur_idx = self
            .selected_pr
            .as_ref()
            .and_then(|sel| visible.iter().position(|it| &it.key == sel))
            .unwrap_or(0);
        let next_idx = if delta < 0 {
            cur_idx.saturating_sub(delta.unsigned_abs())
        } else {
            cur_idx
                .saturating_add(delta.unsigned_abs())
                .min(visible.len().saturating_sub(1))
        };
        let next_key = visible[next_idx].key.clone();
        if self.selected_pr.as_ref() != Some(&next_key) {
            self.selected_pr = Some(next_key);
            self.selected_was_done = visible[next_idx].group == AttentionGroup::DoneToday;
            self.details_scroll = 0;
            self.dirty = true;
        }
    }

    fn cycle_team(&mut self, delta: isize, snapshot: &DashboardSnapshot) {
        if snapshot.config.team_keys.len() < 2 {
            return;
        }
        let total = snapshot.config.team_keys.len() + 1;
        let next = if delta < 0 {
            if self.active_team_index == 0 {
                total - 1
            } else {
                self.active_team_index - 1
            }
        } else {
            (self.active_team_index + 1) % total
        };
        self.jump_team(next, snapshot);
    }

    fn jump_team(&mut self, idx: usize, snapshot: &DashboardSnapshot) {
        let max_idx = if snapshot.config.team_keys.len() >= 2 {
            snapshot.config.team_keys.len()
        } else {
            0
        };
        if idx > max_idx || idx == self.active_team_index {
            return;
        }
        self.active_team_index = idx;
        self.list_scroll = 0;
        self.details_scroll = 0;
        self.sync_with_snapshot_mode(snapshot, true);
        self.dirty = true;
    }

    /// Synchronizes dynamic terminal tab title via `host` strictly when `(needs_you_count, emoji)`
    /// changes (`docs/design.md#motion-and-feedback`).
    pub fn sync_tab_title(&mut self, snapshot: &DashboardSnapshot, host: &dyn TerminalHost) {
        let key = (snapshot.alerts.needs_you_count, snapshot.config.emoji);
        if self.last_tab_title_key == Some(key) {
            return;
        }
        let _ = host.set_tab_title(key.0, key.1);
        self.last_tab_title_key = Some(key);
    }
}

fn pick_surviving_neighbor<F, G, H>(
    prev_key: &PrKey,
    old_order: &[PrKey],
    is_visible_open: F,
    first_open: G,
    first_done: H,
) -> Option<PrKey>
where
    F: Fn(&PrKey) -> bool,
    G: Fn() -> Option<PrKey>,
    H: Fn() -> Option<PrKey>,
{
    if let Some(old_pos) = old_order.iter().position(|k| k == prev_key) {
        // 1. Next surviving open neighbor in old order.
        if let Some(next_open) = old_order[old_pos + 1..].iter().find(|k| is_visible_open(k)) {
            return Some(next_open.clone());
        }
        // 2. Previous surviving open neighbor in old order.
        if let Some(prev_open) = old_order[..old_pos]
            .iter()
            .rev()
            .find(|k| is_visible_open(k))
        {
            return Some(prev_open.clone());
        }
    }
    // 3. First visible open PR, 4. First visible Done today PR, 5. None.
    first_open().or_else(first_done)
}

const fn is_repeatable_navigation(action: KeyAction) -> bool {
    matches!(
        action,
        KeyAction::Up
            | KeyAction::Down
            | KeyAction::PreviousTeam
            | KeyAction::NextTeam
            | KeyAction::PageUp
            | KeyAction::PageDown
            | KeyAction::ScrollUp
            | KeyAction::ScrollDown
    )
}

fn map_crossterm_key(key: KeyEvent) -> Option<KeyCode> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    match key.code {
        CtKeyCode::Char(' ') => Some(KeyCode::Space),
        CtKeyCode::Char(c) => Some(KeyCode::Char(c)),
        CtKeyCode::Enter => Some(KeyCode::Enter),
        CtKeyCode::Tab => Some(KeyCode::Tab),
        CtKeyCode::BackTab => Some(KeyCode::BackTab),
        CtKeyCode::Up => Some(KeyCode::Up),
        CtKeyCode::Down => Some(KeyCode::Down),
        CtKeyCode::Left => Some(KeyCode::Left),
        CtKeyCode::Right => Some(KeyCode::Right),
        CtKeyCode::PageUp => Some(KeyCode::PageUp),
        CtKeyCode::PageDown => Some(KeyCode::PageDown),
        CtKeyCode::Esc => Some(KeyCode::Esc),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Async EventSource & Zero-CPU Idle TuiApp
// ---------------------------------------------------------------------------

/// Injectable asynchronous terminal event stream allowing headless deterministic event-loop tests.
pub trait EventSource: Send {
    /// Awaits the next terminal event (`None` indicates stream end / shutdown).
    fn next_event(&mut self) -> BoxFuture<'_, Option<io::Result<Event>>>;
}

/// Production [`EventSource`] backed by `crossterm::event::EventStream` polled via
/// [`futures_core::Stream`] without extra runtime dependencies.
pub struct CrosstermEventSource {
    stream: EventStream,
}

impl fmt::Debug for CrosstermEventSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrosstermEventSource")
            .finish_non_exhaustive()
    }
}

impl Default for CrosstermEventSource {
    fn default() -> Self {
        Self::new()
    }
}

impl CrosstermEventSource {
    /// Opens a fresh `crossterm::event::EventStream` reading `/dev/tty` / stdin.
    pub fn new() -> Self {
        Self {
            stream: EventStream::new(),
        }
    }
}

impl EventSource for CrosstermEventSource {
    fn next_event(&mut self) -> BoxFuture<'_, Option<io::Result<Event>>> {
        Box::pin(poll_fn(|cx| Pin::new(&mut self.stream).poll_next(cx)))
    }
}

/// Baseline dashboard application driving zero-CPU idle rendering and backend interaction.
pub struct TuiApp {
    backend: Arc<dyn UiBackend>,
    host: Arc<dyn TerminalHost>,
    runner: Arc<dyn ProgramRunner>,
    snapshot_rx: watch::Receiver<Arc<DashboardSnapshot>>,
    /// Observable local UI state (active tab, selection, hit map, render counter).
    pub state: UiState,
}

impl fmt::Debug for TuiApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TuiApp")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl TuiApp {
    /// Constructs a [`TuiApp`] subscribed to `backend` with probed terminal `capabilities`.
    pub fn new(
        backend: Arc<dyn UiBackend>,
        host: Arc<dyn TerminalHost>,
        runner: Arc<dyn ProgramRunner>,
        capabilities: HostCapabilities,
        time_zone: TimeZone,
    ) -> Self {
        let snapshot_rx = backend.subscribe();
        let initial_emoji = snapshot_rx.borrow().config.emoji;
        let theme_input = ThemeInput::from_capabilities(capabilities, initial_emoji);
        let mut state = UiState::new(theme_input, time_zone);
        let initial_snap = snapshot_rx.borrow().clone();
        state.sync_with_snapshot(&initial_snap);
        Self {
            backend,
            host,
            runner,
            snapshot_rx,
            state,
        }
    }

    /// Runs the zero-CPU idle event loop strictly via `tokio::select!` until user quit or `cancel`.
    ///
    /// Renders ONLY when `state.dirty` is set (initial paint, snapshot update, state-changing
    /// input, or resize) — guaranteeing **0 idle redraws**.
    ///
    /// # Errors
    /// Returns [`TuiError`] on terminal drawing or handoff restoration failure.
    pub async fn run_loop<O, B, S, MkStream>(
        &mut self,
        guard: &mut TerminalGuard<O>,
        terminal: &mut Terminal<B>,
        mut event_source: Option<S>,
        mut make_stream: MkStream,
        cancel: CancellationToken,
    ) -> Result<(), TuiError>
    where
        O: TerminalOps,
        B: Backend,
        B::Error: fmt::Display,
        S: EventSource,
        MkStream: FnMut() -> S,
    {
        loop {
            if self.state.dirty {
                let snap = self.snapshot_rx.borrow_and_update().clone();
                self.state.sync_tab_title(&snap, self.host.as_ref());
                self.state.sync_with_snapshot(&snap);
                terminal
                    .draw(|frame| {
                        self.state.render(frame, &snap);
                    })
                    .map_err(|err| io::Error::other(err.to_string()))?;
                self.state.dirty = false;
                self.state.render_count = self.state.render_count.saturating_add(1);
            }

            if self.state.should_quit {
                break;
            }

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.state.should_quit = true;
                }
                changed = self.snapshot_rx.changed() => {
                    if changed.is_ok() {
                        self.state.dirty = true;
                    } else {
                        self.state.should_quit = true;
                    }
                }
                maybe_ev = next_optional_event(&mut event_source) => {
                    match maybe_ev {
                        Some(Ok(ev)) => {
                            let snap = self.snapshot_rx.borrow().clone();
                            if let Some(effect) = self.state.handle_event(&ev, &snap) {
                                self.execute_effect(
                                    effect,
                                    guard,
                                    &mut event_source,
                                    terminal,
                                    &mut make_stream,
                                )
                                .await?;
                            }
                        }
                        Some(Err(_)) => {}
                        None => {
                            self.state.should_quit = true;
                        }
                    }
                }
            }
        }

        // Flush pending local decisions cleanly on exit (up to 2 s inside backend).
        self.backend.shutdown().await;
        Ok(())
    }

    async fn execute_effect<O, B, S, MkStream>(
        &mut self,
        effect: PendingEffect,
        guard: &mut TerminalGuard<O>,
        event_source: &mut Option<S>,
        terminal: &mut Terminal<B>,
        make_stream: &mut MkStream,
    ) -> Result<(), TuiError>
    where
        O: TerminalOps,
        B: Backend,
        B::Error: fmt::Display,
        S: EventSource,
        MkStream: FnMut() -> S,
    {
        match effect {
            PendingEffect::Dispatch(action) => {
                let _ = self.backend.dispatch(action).await;
            }
            PendingEffect::AttachSession(target) => {
                if let Ok(AttachOutcome::InteractiveHandoff { spec, .. }) =
                    self.backend.attach_handoff(&target).await
                {
                    let backend = self.backend.clone();
                    let _ = suspend_for_handoff(
                        guard,
                        event_source,
                        terminal,
                        self.runner.as_ref(),
                        &spec,
                        make_stream,
                        move || async move {
                            let _ = backend
                                .dispatch(UserAction::Refresh { force_pr: None })
                                .await;
                        },
                    )
                    .await?;
                    self.state.dirty = true;
                }
            }
        }
        Ok(())
    }
}

async fn next_optional_event<S: EventSource>(source: &mut Option<S>) -> Option<io::Result<Event>> {
    match source.as_mut() {
        Some(stream) => stream.next_event().await,
        None => std::future::pending().await,
    }
}

/// Runs the production interactive Ratatui terminal dashboard on stdout with RAII lifecycle
/// cleanup, chained panic hook, and clean cancellation handling.
///
/// # Errors
/// Returns [`TuiError`] if stdin/stdout is not a TTY or terminal lifecycle operations fail.
pub async fn run_tui(
    backend: Arc<dyn UiBackend>,
    host: Arc<dyn TerminalHost>,
    runner: Arc<dyn ProgramRunner>,
    capabilities: HostCapabilities,
    time_zone: TimeZone,
    cancel: CancellationToken,
) -> Result<(), TuiError> {
    if !capabilities.interactive_tty {
        return Err(TuiError::NotATty);
    }

    install_panic_hook();

    let mut guard = TerminalGuard::enter(CrosstermOps::stdout())?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal.clear()?;

    let mut app = TuiApp::new(backend, host, runner, capabilities, time_zone);
    let event_source = Some(CrosstermEventSource::new());

    let result = app
        .run_loop(
            &mut guard,
            &mut terminal,
            event_source,
            CrosstermEventSource::new,
            cancel,
        )
        .await;

    guard.restore();
    result
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratatui::backend::TestBackend;
    use riposte_app::demo::DemoBackend;
    use riposte_app::host::{ColorDepth, NoopHost, RecordingHost, RgbColor, TerminalAppearance};
    use riposte_app::program::{ProgramError, ProgramOutput, ProgramSpec, ProgramStream};
    use tokio::sync::mpsc;

    use super::*;

    #[derive(Debug, Default)]
    struct NoopOps;

    impl TerminalOps for NoopOps {
        fn enter_raw_mode(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn leave_raw_mode(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn enter_alt_screen(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn leave_alt_screen(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn enable_mouse_capture(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn disable_mouse_capture(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn enable_bracketed_paste(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn disable_bracketed_paste(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn hide_cursor(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn show_cursor(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct NoopRunner;

    impl ProgramRunner for NoopRunner {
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
            _spec: &'a ProgramSpec,
        ) -> BoxFuture<'a, Result<i32, ProgramError>> {
            Box::pin(async { Ok(0) })
        }
    }

    struct ChannelEventSource {
        rx: mpsc::UnboundedReceiver<Event>,
    }

    impl EventSource for ChannelEventSource {
        fn next_event(&mut self) -> BoxFuture<'_, Option<io::Result<Event>>> {
            Box::pin(async move { self.rx.recv().await.map(Ok) })
        }
    }

    fn dark_caps() -> HostCapabilities {
        HostCapabilities {
            appearance: TerminalAppearance::Dark {
                background: RgbColor::new(0x1E, 0x1E, 0x2E),
            },
            color_depth: ColorDepth::TrueColor,
            interactive_tty: true,
            ..HostCapabilities::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn idle_dashboard_draws_zero_extra_frames_across_virtual_time() {
        let demo = Arc::new(DemoBackend::new());
        let host = Arc::new(RecordingHost::new(dark_caps()));
        let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);
        let (tx, rx) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();

        let mut app = TuiApp::new(demo, host.clone(), runner, dark_caps(), TimeZone::UTC);
        let mut guard = TerminalGuard::enter(NoopOps).expect("noop guard");
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).expect("test backend");

        let cancel_clone = cancel.clone();
        let driver = tokio::spawn(async move {
            // Advance virtual time by 1 full hour while idle -> 0 extra frames must be drawn!
            tokio::time::sleep(Duration::from_secs(3_600)).await;
            drop(tx);
            cancel_clone.cancel();
        });

        app.run_loop(
            &mut guard,
            &mut terminal,
            Some(ChannelEventSource { rx }),
            || {
                let (_tx, rx2) = mpsc::unbounded_channel();
                ChannelEventSource { rx: rx2 }
            },
            cancel,
        )
        .await
        .expect("event loop exits cleanly");
        driver.await.expect("driver completes");

        assert_eq!(
            app.state.render_count, 1,
            "idle dashboard MUST render strictly once (initial frame) and 0 times while idle"
        );
        // Tab title set exactly once for initial (3, true).
        assert_eq!(host.recorded_tab_titles().len(), 1);
    }

    #[tokio::test]
    async fn keyboard_navigation_team_switch_done_expansion_and_selection_survival() {
        let demo = Arc::new(DemoBackend::new());
        let snap = demo.current_snapshot();
        let mut state = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        state.sync_with_snapshot(&snap);

        // Initial selection is first Needs you PR (acme/web-app#95).
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/web-app#95")
        );

        // Move down to second Needs you PR (acme/api#121).
        state.handle_key_event(KeyEvent::new(CtKeyCode::Down, KeyModifiers::NONE), &snap);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/api#121")
        );

        // Done today defaults to 5 capped items out of 6 in demo; pressing `m` expands to 6.
        let (vis_before, total_done) =
            visible_board_items(&snap, state.active_team_index, state.done_today_expanded);
        assert_eq!(total_done, 6);
        let done_before = vis_before
            .iter()
            .filter(|i| i.group == AttentionGroup::DoneToday)
            .count();
        assert_eq!(done_before, 5);

        state.handle_key_event(
            KeyEvent::new(CtKeyCode::Char('m'), KeyModifiers::NONE),
            &snap,
        );
        assert!(state.done_today_expanded);
        let (vis_after, _) =
            visible_board_items(&snap, state.active_team_index, state.done_today_expanded);
        let done_after = vis_after
            .iter()
            .filter(|i| i.group == AttentionGroup::DoneToday)
            .count();
        assert_eq!(done_after, 6);
        // Expanding in place preserved selected_pr!
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/api#121")
        );

        // Switching to team WEB (index 1) where api#121 is absent selects first WEB PR (web-app#95).
        state.handle_key_event(
            KeyEvent::new(CtKeyCode::Char('1'), KeyModifiers::NONE),
            &snap,
        );
        assert_eq!(state.active_team_index, 1);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/web-app#95")
        );

        // Switching back to All (index 0) preserves web-app#95 because it is visible in All.
        state.handle_key_event(
            KeyEvent::new(CtKeyCode::Char('0'), KeyModifiers::NONE),
            &snap,
        );
        assert_eq!(state.active_team_index, 0);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/web-app#95")
        );

        // Simulate web-app#95 moving to DoneToday (newly merged): selection moves to next surviving
        // open neighbor in old order (acme/api#121).
        let mut merged_snap = (*snap).clone();
        for item in &mut merged_snap.board.items {
            if item.key.slug() == "acme/web-app#95" {
                item.group = AttentionGroup::DoneToday;
            }
        }
        state.sync_with_snapshot(&merged_snap);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/api#121")
        );

        // Tab title deduplication: calling sync_tab_title twice with same (count, emoji) writes once.
        let host = RecordingHost::new(dark_caps());
        state.sync_tab_title(&snap, &host);
        state.sync_tab_title(&snap, &host);
        assert_eq!(host.recorded_tab_titles().len(), 1);

        // Changing emoji triggers one update.
        let mut emoji_off = (*snap).clone();
        emoji_off.config.emoji = false;
        state.sync_tab_title(&emoji_off, &host);
        assert_eq!(host.recorded_tab_titles().len(), 2);

        // Non-TTY run_tui fails fast cleanly without touching terminal.
        let non_tty_caps = HostCapabilities {
            interactive_tty: false,
            ..dark_caps()
        };
        let err = run_tui(
            demo,
            Arc::new(NoopHost::default()),
            Arc::new(NoopRunner),
            non_tty_caps,
            TimeZone::UTC,
            CancellationToken::new(),
        )
        .await
        .expect_err("non-TTY must return NotATty");
        assert!(matches!(err, TuiError::NotATty));
    }
}
