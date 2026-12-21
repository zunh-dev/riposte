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
    CrosstermOps, TerminalGuard, TerminalOps, TuiError, clear_without_cursor_query,
    install_panic_hook, suspend_for_handoff,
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
    /// Maximum valid list scroll offset from the most recent render pass.
    pub max_list_scroll: usize,
    /// Vertical scroll offset in the details or phone history pane.
    pub details_scroll: usize,
    /// Maximum valid details or phone history scroll offset from the most recent render pass.
    pub max_details_scroll: usize,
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
    /// Viewport area from the most recent render pass (used for phone list continuation paging).
    last_area: ratatui::layout::Rect,
    /// Dirty flag gating rendering (ensuring 0 redraws while idle).
    pub dirty: bool,
    /// Request flag to exit the event loop cleanly.
    pub should_quit: bool,
    /// Total number of frames rendered so far (used by zero-CPU idle tests).
    pub render_count: u64,
    list_page_step: usize,
    details_page_step: usize,
    details_next_page: Option<usize>,
    details_prev_page: Option<usize>,
    list_bounds_valid: bool,
    details_bounds_valid: bool,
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
            max_list_scroll: 0,
            details_scroll: 0,
            max_details_scroll: 0,
            done_today_expanded: false,
            theme_input,
            theme,
            time_zone,
            hit_map: HitMap::default(),
            last_breakpoint: LayoutBreakpoint::Wide,
            last_area: ratatui::layout::Rect::default(),
            dirty: true,
            should_quit: false,
            render_count: 0,
            list_page_step: 1,
            details_page_step: 5,
            details_next_page: None,
            details_prev_page: None,
            list_bounds_valid: false,
            details_bounds_valid: false,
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
            self.reset_details_scroll();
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

    const fn reset_details_scroll(&mut self) {
        self.details_scroll = 0;
        self.details_next_page = None;
        self.details_prev_page = None;
        self.details_bounds_valid = false;
    }

    /// Renders one frame using [`render_dashboard`], updating `hit_map`, `last_breakpoint`, and
    /// clamped scroll offsets/bounds.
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
        let area = frame.area();
        let layout = render_dashboard(frame, snapshot, &ctx, &mut self.hit_map);
        self.last_breakpoint = layout.breakpoint;
        self.last_area = area;
        let list_rendered = layout.breakpoint != LayoutBreakpoint::TooSmall
            && (layout.breakpoint != LayoutBreakpoint::Narrow
                || self.phone_surface == PhoneSurface::List);
        let details_rendered = layout.breakpoint != LayoutBreakpoint::TooSmall
            && (layout.breakpoint != LayoutBreakpoint::Narrow
                || self.phone_surface != PhoneSurface::List);
        if list_rendered {
            self.list_scroll = layout.scroll.list_scroll;
            self.max_list_scroll = layout.scroll.max_list_scroll;
            self.list_page_step = layout.scroll.list_page_step.max(1);
            self.list_bounds_valid = true;
        }
        if details_rendered {
            self.details_scroll = layout.scroll.details_scroll;
            self.max_details_scroll = layout.scroll.max_details_scroll;
            self.details_page_step = layout.scroll.details_page_step.max(1);
            self.details_next_page = layout.scroll.details_next_page;
            self.details_prev_page = layout.scroll.details_prev_page;
            self.details_bounds_valid = true;
        }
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
        // Resolve strictly through effective config bindings (no hardcoded legacy fallbacks).
        let action = snapshot
            .config
            .keymap
            .action_for(FocusContext::Board, mapped)?;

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
                        self.reset_details_scroll();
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
                        self.reset_details_scroll();
                        self.dirty = true;
                    }
                    return None;
                }
                self.selected_attach_target(snapshot)
                    .map(PendingEffect::AttachSession)
            }
            KeyAction::PageUp => {
                self.page_active_surface(false, snapshot);
                None
            }
            KeyAction::PageDown => {
                self.page_active_surface(true, snapshot);
                None
            }
            KeyAction::ScrollUp => {
                self.scroll_details_by(-1);
                None
            }
            KeyAction::ScrollDown => {
                self.scroll_details_by(1);
                None
            }
            KeyAction::More => {
                self.done_today_expanded = !self.done_today_expanded;
                self.list_bounds_valid = false;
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
                        self.reset_details_scroll();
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

    fn page_active_surface(&mut self, forward: bool, snapshot: &DashboardSnapshot) {
        // Per `docs/design.md#default-keymap`: PgUp/PgDn pages the active body on phone, and
        // pages Details even when List has focus on desktop.
        if self.last_breakpoint == LayoutBreakpoint::Narrow
            && self.phone_surface == PhoneSurface::List
        {
            let step = self.list_page_step.max(1);
            let next = if forward {
                let raw = self.list_scroll.saturating_add(step);
                if self.list_bounds_valid {
                    raw.min(self.max_list_scroll)
                } else {
                    raw
                }
            } else {
                self.list_scroll.saturating_sub(step)
            };
            if next != self.list_scroll {
                self.list_scroll = next;
                let (visible, _) =
                    visible_board_items(snapshot, self.active_team_index, self.done_today_expanded);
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
                let target_key =
                    crate::views::phone_list_pr_at_scroll(snapshot, &ctx, self.last_area, next)
                        .or_else(|| visible.get(next).map(|item| item.key.clone()));
                if let Some(target_key) = target_key
                    && self.selected_pr.as_ref() != Some(&target_key)
                {
                    self.selected_was_done = visible
                        .iter()
                        .find(|item| item.key == target_key)
                        .is_some_and(|item| item.group == AttentionGroup::DoneToday);
                    self.selected_pr = Some(target_key);
                    self.reset_details_scroll();
                }
                self.dirty = true;
            }
            return;
        }

        let next = if forward {
            if self.details_bounds_valid {
                if let Some(target) = self.details_next_page
                    && target > self.details_scroll
                {
                    self.details_next_page = None;
                    target.min(self.max_details_scroll)
                } else {
                    let step = self.details_page_step.max(1);
                    self.details_scroll
                        .saturating_add(step)
                        .min(self.max_details_scroll)
                }
            } else {
                self.details_scroll.saturating_add(5)
            }
        } else if self.details_bounds_valid {
            if let Some(target) = self.details_prev_page
                && target < self.details_scroll
            {
                self.details_prev_page = None;
                target
            } else {
                let step = self.details_page_step.max(1);
                self.details_scroll.saturating_sub(step)
            }
        } else {
            self.details_scroll.saturating_sub(5)
        };

        if next != self.details_scroll {
            self.details_scroll = next;
            self.dirty = true;
        }
    }

    fn scroll_details_by(&mut self, delta: isize) {
        let next = if delta < 0 {
            self.details_scroll.saturating_sub(delta.unsigned_abs())
        } else {
            let raw = self.details_scroll.saturating_add(delta.unsigned_abs());
            if self.details_bounds_valid {
                raw.min(self.max_details_scroll)
            } else {
                raw
            }
        };
        if next != self.details_scroll {
            self.details_scroll = next;
            self.dirty = true;
        }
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
            self.reset_details_scroll();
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
        self.list_bounds_valid = false;
        self.reset_details_scroll();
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
    /// Constructs a [`TuiApp`] subscribed to `backend` with probed terminal `capabilities` and
    /// live environment/locale ambiguous-wide detection (`RIPOSTE_AMBIGUOUS_WIDE`, `LC_ALL`,
    /// `LC_CTYPE`, `LANG`).
    pub fn new(
        backend: Arc<dyn UiBackend>,
        host: Arc<dyn TerminalHost>,
        runner: Arc<dyn ProgramRunner>,
        capabilities: HostCapabilities,
        time_zone: TimeZone,
    ) -> Self {
        let initial_emoji = backend.subscribe().borrow().config.emoji;
        let theme_input = ThemeInput::from_capabilities_with_env(capabilities, initial_emoji);
        Self::with_theme_input(backend, host, runner, theme_input, time_zone)
    }

    /// Constructs a [`TuiApp`] with an explicit [`ThemeInput`] (deterministic for offline tests).
    pub fn with_theme_input(
        backend: Arc<dyn UiBackend>,
        host: Arc<dyn TerminalHost>,
        runner: Arc<dyn ProgramRunner>,
        theme_input: ThemeInput,
        time_zone: TimeZone,
    ) -> Self {
        let snapshot_rx = backend.subscribe();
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

    /// Runs the zero-CPU idle event loop strictly via `tokio::select!` until user quit, `cancel`,
    /// or terminal/stream error, ALWAYS invoking `backend.shutdown().await` before returning.
    ///
    /// Renders ONLY when `state.dirty` is set (initial paint, snapshot update, state-changing
    /// input, or resize) — guaranteeing **0 idle redraws**.
    ///
    /// # Errors
    /// Returns [`TuiError`] on terminal drawing, handoff restoration, or input stream I/O failure.
    pub async fn run_loop<O, B, S, MkStream>(
        &mut self,
        guard: &mut TerminalGuard<O>,
        terminal: &mut Terminal<B>,
        event_source: Option<S>,
        make_stream: MkStream,
        cancel: CancellationToken,
    ) -> Result<(), TuiError>
    where
        O: TerminalOps,
        B: Backend,
        B::Error: fmt::Display,
        S: EventSource,
        MkStream: FnMut() -> S,
    {
        let result = self
            .run_loop_inner(guard, terminal, event_source, make_stream, cancel)
            .await;
        // Flush pending local decisions cleanly on EVERY exit path (normal, signal, or error).
        self.backend.shutdown().await;
        result
    }

    async fn run_loop_inner<O, B, S, MkStream>(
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
                        Some(Err(err)) => {
                            return Err(TuiError::Io(err));
                        }
                        None => {
                            self.state.should_quit = true;
                        }
                    }
                }
            }
        }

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

/// Runs the interactive terminal dashboard using injectable guard, terminal, and event stream
/// constructors so startup, error cleanup, and shutdown guarantees are testable deterministically.
///
/// Always invokes `backend.shutdown().await` before returning — whether exiting normally, via
/// cancellation, or on non-TTY / initialization / clear / draw / handoff / input-stream error.
///
/// # Errors
/// Returns [`TuiError`] if stdin/stdout is not a TTY or any terminal/stream operation fails.
#[allow(clippy::too_many_arguments)]
pub async fn run_tui_with_streams<O, B, S, MkGuard, MkTerminal, MkStream>(
    backend: Arc<dyn UiBackend>,
    host: Arc<dyn TerminalHost>,
    runner: Arc<dyn ProgramRunner>,
    capabilities: HostCapabilities,
    time_zone: TimeZone,
    cancel: CancellationToken,
    make_guard: MkGuard,
    make_terminal: MkTerminal,
    mut make_stream: MkStream,
) -> Result<(), TuiError>
where
    O: TerminalOps,
    B: Backend,
    B::Error: fmt::Display,
    S: EventSource,
    MkGuard: FnOnce() -> Result<TerminalGuard<O>, TuiError>,
    MkTerminal: FnOnce() -> Result<Terminal<B>, TuiError>,
    MkStream: FnMut() -> S,
{
    let result = async {
        if !capabilities.interactive_tty {
            return Err(TuiError::NotATty);
        }

        install_panic_hook();

        let mut guard = make_guard()?;
        let mut terminal = make_terminal()?;
        clear_without_cursor_query(&mut terminal)?;

        let mut app = TuiApp::new(backend.clone(), host, runner, capabilities, time_zone);
        let event_source = Some(make_stream());

        let loop_result = app
            .run_loop_inner(&mut guard, &mut terminal, event_source, make_stream, cancel)
            .await;

        guard.restore();
        loop_result
    }
    .await;

    backend.shutdown().await;
    result
}

/// Runs the production interactive Ratatui terminal dashboard on stdout with RAII lifecycle
/// cleanup, chained panic hook, DSR-free startup clear, and guaranteed backend shutdown.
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
    run_tui_with_streams(
        backend,
        host,
        runner,
        capabilities,
        time_zone,
        cancel,
        || TerminalGuard::enter(CrosstermOps::stdout()),
        || Terminal::new(CrosstermBackend::new(io::stdout())).map_err(TuiError::Io),
        CrosstermEventSource::new,
    )
    .await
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

    fn buffer_rect_text(buf: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect) -> String {
        let mut out = String::new();
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                let cell = &buf[(x, y)];
                if cell.diff_option != ratatui::buffer::CellDiffOption::Skip {
                    out.push_str(cell.symbol());
                }
            }
            out.push('\n');
        }
        out
    }

    fn render_ui_state(
        state: &mut UiState,
        snap: &DashboardSnapshot,
        width: u16,
        height: u16,
    ) -> (ratatui::buffer::Buffer, BoardLayout) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        let mut captured_buf =
            ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, width, height));
        let mut layout = BoardLayout {
            breakpoint: LayoutBreakpoint::TooSmall,
            notices: ratatui::layout::Rect::default(),
            header: ratatui::layout::Rect::default(),
            list: ratatui::layout::Rect::default(),
            divider: ratatui::layout::Rect::default(),
            details: ratatui::layout::Rect::default(),
            footer: ratatui::layout::Rect::default(),
            frame: ratatui::layout::Rect::default(),
            scroll: crate::views::ScrollBounds::default(),
        };
        terminal
            .draw(|frame| {
                layout = state.render(frame, snap);
                captured_buf = frame.buffer_mut().clone();
            })
            .expect("render succeeds");
        state.dirty = false;
        (captured_buf, layout)
    }

    #[test]
    fn phone_list_navigation_keeps_selected_card_visible_at_42x24_and_38x16() {
        let snap = (*DemoBackend::new().current_snapshot()).clone();
        let (visible, _) = visible_board_items(&snap, 0, false);
        assert!(
            visible.len() >= 8,
            "need 8+ items to test phone list scrolling, got {}",
            visible.len()
        );

        for (w, h) in [(42u16, 24u16), (38, 16)] {
            let mut state = UiState::new(
                ThemeInput::from_capabilities(dark_caps(), true),
                TimeZone::UTC,
            );
            state.sync_with_snapshot(&snap);

            // Step Down through EVERY item from first to very last.
            for idx in 0..visible.len() {
                let (buf, layout) = render_ui_state(&mut state, &snap, w, h);
                assert_eq!(layout.breakpoint, LayoutBreakpoint::Narrow);
                assert_eq!(
                    state.selected_pr.as_ref(),
                    Some(&visible[idx].key),
                    "expected selection at index {idx}"
                );
                assert!(state.list_scroll <= state.max_list_scroll);

                let list_text = buffer_rect_text(&buf, layout.list);
                let title_prefix: String = visible[idx].title.chars().take(10).collect();
                assert!(
                    list_text.contains('\u{25B8}') && list_text.contains(&title_prefix),
                    "phone {w}x{h} Down step {idx} ({}) lost cursor/title:\n{list_text}",
                    visible[idx].key.slug()
                );
                assert!(
                    state.hit_map.entries().iter().any(|hit| {
                        hit.target
                            == crate::views::HitTarget::PrRow {
                                pr_key: visible[idx].key.clone(),
                            }
                    }),
                    "phone {w}x{h} Down step {idx} missing PrRow HitRect"
                );

                // When scrolled into the middle of a group, row 0 of list MUST show its continuing heading!
                if state.list_scroll > 0 {
                    let top_row = buffer_rect_text(
                        &buf,
                        ratatui::layout::Rect::new(
                            layout.list.x,
                            layout.list.y,
                            layout.list.width,
                            1,
                        ),
                    );
                    let expected_label = visible[state.list_scroll].group.label();
                    assert!(
                        top_row.contains(expected_label),
                        "phone {w}x{h} scrolled at {} missing continuing group heading {expected_label:?}: {top_row:?}",
                        state.list_scroll
                    );
                }

                if idx + 1 < visible.len() {
                    state.handle_key_event(
                        KeyEvent::new(CtKeyCode::Down, KeyModifiers::NONE),
                        &snap,
                    );
                }
            }

            // Step Up through EVERY item back to index 0.
            for idx in (0..visible.len()).rev() {
                let (buf, layout) = render_ui_state(&mut state, &snap, w, h);
                assert_eq!(state.selected_pr.as_ref(), Some(&visible[idx].key));
                let list_text = buffer_rect_text(&buf, layout.list);
                let title_prefix: String = visible[idx].title.chars().take(10).collect();
                assert!(
                    list_text.contains('\u{25B8}') && list_text.contains(&title_prefix),
                    "phone {w}x{h} Up step {idx} ({}) lost cursor/title:\n{list_text}",
                    visible[idx].key.slug()
                );

                if idx > 0 {
                    state.handle_key_event(KeyEvent::new(CtKeyCode::Up, KeyModifiers::NONE), &snap);
                }
            }
            assert_eq!(state.list_scroll, 0);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn phone_details_paging_renders_all_five_complete_buttons_and_fixed_header_zones() {
        use std::collections::BTreeSet;

        use crate::views::{DetailsActionKind, HitTarget};

        let base_snap = (*DemoBackend::new().current_snapshot()).clone();

        // Scenario 1: 38x16 with default hold PR.
        // Scenario 2: 42x24 with a long wrapping title + pinned auto exposure notice.
        let mut long_notice_snap = base_snap.clone();
        if let Some(item) = long_notice_snap
            .board
            .items
            .iter_mut()
            .find(|i| i.key.slug() == "acme/web-app#95")
        {
            item.title =
                "WEB-311 Mark months held across billing ledger rollups and archive exports"
                    .to_owned();
        }
        long_notice_snap.config.auto_exposure = Some(riposte_app::backend::AutoExposureSnapshot {
            exposure_id: 1,
            newly_exposed_teams: vec!["API".to_owned()],
            newly_exposed_repos: Vec::new(),
        });

        for (label, snap, w, h) in [
            ("38x16", &base_snap, 38u16, 16u16),
            ("42x24_long_notice", &long_notice_snap, 42u16, 24u16),
        ] {
            let mut state = UiState::new(
                ThemeInput::from_capabilities(dark_caps(), true),
                TimeZone::UTC,
            );
            state.sync_with_snapshot(snap);
            state.phone_surface = PhoneSurface::Details;

            let mut seen_actions: BTreeSet<&'static str> = BTreeSet::new();
            let mut page_count = 0usize;

            loop {
                let (buf, layout) = render_ui_state(&mut state, snap, w, h);
                assert_eq!(layout.breakpoint, LayoutBreakpoint::Narrow);
                assert!(
                    state.max_details_scroll > 0,
                    "{label} must overflow and activate vertical paging"
                );

                // Fixed 4-zone header (`← Back`, `History`, `▲ more`, `▼ more`).
                let header_text = buffer_rect_text(&buf, layout.header);
                assert!(header_text.contains("Back"), "{label}: {header_text}");
                assert!(header_text.contains("History"), "{label}: {header_text}");
                assert!(
                    header_text.contains("\u{25B2} more"),
                    "{label}: {header_text}"
                );
                assert!(
                    header_text.contains("\u{25BC} more"),
                    "{label}: {header_text}"
                );

                let has_up_hit = state
                    .hit_map
                    .entries()
                    .iter()
                    .any(|h| h.target == HitTarget::PhonePageUp);
                let has_down_hit = state
                    .hit_map
                    .entries()
                    .iter()
                    .any(|h| h.target == HitTarget::PhonePageDown);
                if page_count == 0 {
                    assert!(!has_up_hit, "{label} page 0 must disable ▲ more hit target");
                    assert!(has_down_hit, "{label} page 0 must enable ▼ more hit target");
                }

                // Every rendered button MUST have all 3 rows intact (top border, label, bottom border)
                // and a full height-3 HitRect!
                for hit in state.hit_map.entries() {
                    if let HitTarget::DetailsAction { action, .. } = &hit.target {
                        assert_eq!(
                            hit.rect.height, 3,
                            "{label} page {page_count} button {action:?} must never be sliced"
                        );
                        let top_left = buf[(hit.rect.x, hit.rect.y)].symbol();
                        let bot_left = buf[(hit.rect.x, hit.rect.y + 2)].symbol();
                        assert_eq!(top_left, "\u{256D}", "{label} button top corner intact");
                        assert_eq!(bot_left, "\u{2570}", "{label} button bottom corner intact");

                        let tag = match action {
                            DetailsActionKind::GoAhead { .. } => "Go ahead",
                            DetailsActionKind::NotYet { .. } => "Not yet",
                            DetailsActionKind::OpenAgent { .. } => "Open agent",
                            DetailsActionKind::OpenBrowser => "Open browser",
                            DetailsActionKind::StopSession { .. } => "Stop session",
                            _ => "other",
                        };
                        seen_actions.insert(tag);
                    }
                }

                page_count += 1;
                if state.details_scroll == state.max_details_scroll {
                    assert!(
                        has_up_hit,
                        "{label} last page must enable ▲ more hit target"
                    );
                    assert!(
                        !has_down_hit,
                        "{label} last page must disable ▼ more hit target"
                    );
                    break;
                }
                assert!(page_count < 10, "{label} paging failed to terminate");
                state
                    .handle_key_event(KeyEvent::new(CtKeyCode::PageDown, KeyModifiers::NONE), snap);
                assert!(
                    state.dirty,
                    "{label} PageDown before bottom must mark dirty"
                );
            }

            for required in [
                "Go ahead",
                "Not yet",
                "Open agent",
                "Open browser",
                "Stop session",
            ] {
                assert!(
                    seen_actions.contains(required),
                    "{label} missing button {required:?} across {page_count} pages (saw {seen_actions:?})"
                );
            }

            // Page back up to top cleanly.
            while state.details_scroll > 0 {
                state.handle_key_event(KeyEvent::new(CtKeyCode::PageUp, KeyModifiers::NONE), snap);
                let _ = render_ui_state(&mut state, snap, w, h);
            }
            assert_eq!(state.details_scroll, 0);
        }
    }

    #[test]
    fn rebinding_page_up_page_down_and_back_disables_legacy_physical_keys() {
        use std::path::Path;

        use riposte_app::config::Config;

        let toml = r#"
owners = ["acme"]

[keys]
previous_team = "h"
next_team = "l"
previous_week = "h"
next_week = "l"
page_up = "backtab"
page_down = "tab"
back = "left"
"#;
        let parsed = Config::parse_str(toml, Path::new("config.toml")).expect("valid rebind");
        let mut snap = (*DemoBackend::new().current_snapshot()).clone();
        snap.config.keymap = parsed.keys;

        let mut state = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        state.sync_with_snapshot(&snap);
        state.focused_pane = FocusedPane::Details;
        // Render at 80x20 so Details overflows (max_details_scroll > 0).
        let _ = render_ui_state(&mut state, &snap, 80, 20);
        assert!(state.max_details_scroll > 0);
        state.dirty = false;

        // Legacy physical PageDown MUST be inert.
        state.handle_key_event(
            KeyEvent::new(CtKeyCode::PageDown, KeyModifiers::NONE),
            &snap,
        );
        assert_eq!(state.details_scroll, 0);
        assert!(!state.dirty);

        // Rebound Tab (page_down) MUST scroll down.
        state.handle_key_event(KeyEvent::new(CtKeyCode::Tab, KeyModifiers::NONE), &snap);
        assert!(state.details_scroll > 0);
        assert!(state.dirty);
        let scrolled_pos = state.details_scroll;
        let _ = render_ui_state(&mut state, &snap, 80, 20);

        // Legacy physical PageUp MUST be inert.
        state.handle_key_event(KeyEvent::new(CtKeyCode::PageUp, KeyModifiers::NONE), &snap);
        assert_eq!(state.details_scroll, scrolled_pos);
        assert!(!state.dirty);

        // Rebound BackTab (page_up) MUST scroll back up.
        state.handle_key_event(
            KeyEvent::new(CtKeyCode::BackTab, KeyModifiers::SHIFT),
            &snap,
        );
        assert!(state.details_scroll < scrolled_pos);
        assert!(state.dirty);
        state.dirty = false;

        // Legacy physical Esc MUST be inert (Details stays focused).
        state.handle_key_event(KeyEvent::new(CtKeyCode::Esc, KeyModifiers::NONE), &snap);
        assert_eq!(state.focused_pane, FocusedPane::Details);
        assert!(!state.dirty);

        // Rebound Left (back) MUST return focus to List.
        state.handle_key_event(KeyEvent::new(CtKeyCode::Left, KeyModifiers::NONE), &snap);
        assert_eq!(state.focused_pane, FocusedPane::List);
        assert!(state.dirty);
    }

    #[test]
    fn details_page_down_clamps_at_max_with_zero_redundant_redraws_and_immediate_page_up() {
        let snap = (*DemoBackend::new().current_snapshot()).clone();

        for (label, phone_surface, w, h) in [
            ("phone_38x16", PhoneSurface::Details, 38u16, 16u16),
            ("desktop_120x20", PhoneSurface::List, 120u16, 20u16),
        ] {
            let mut state = UiState::new(
                ThemeInput::from_capabilities(dark_caps(), true),
                TimeZone::UTC,
            );
            state.sync_with_snapshot(&snap);
            state.phone_surface = phone_surface;

            let _ = render_ui_state(&mut state, &snap, w, h);
            assert!(
                state.max_details_scroll > 0,
                "{label} must have scrollable details"
            );

            // Step down until bottom and render once at bottom.
            while state.details_scroll < state.max_details_scroll {
                state.handle_key_event(
                    KeyEvent::new(CtKeyCode::PageDown, KeyModifiers::NONE),
                    &snap,
                );
                let _ = render_ui_state(&mut state, &snap, w, h);
            }
            let bottom = state.max_details_scroll;
            assert_eq!(state.details_scroll, bottom);
            assert!(!state.dirty);

            // Press PageDown 20 times at the bottom: MUST stay clamped and keep dirty == false!
            for _ in 0..20 {
                state.handle_key_event(
                    KeyEvent::new(CtKeyCode::PageDown, KeyModifiers::NONE),
                    &snap,
                );
                assert_eq!(
                    state.details_scroll, bottom,
                    "{label} details_scroll must never exceed max_details_scroll"
                );
                assert!(
                    !state.dirty,
                    "{label} repeated PageDown at bottom must trigger 0 redundant redraws"
                );
            }

            // A single PageUp MUST immediately decrease details_scroll and mark dirty!
            state.handle_key_event(KeyEvent::new(CtKeyCode::PageUp, KeyModifiers::NONE), &snap);
            assert!(
                state.details_scroll < bottom,
                "{label} single PageUp from bottom must immediately scroll back up"
            );
            assert!(state.dirty);
        }
    }

    struct TrackingBackend {
        inner: DemoBackend,
        shutdown_count: Arc<std::sync::atomic::AtomicUsize>,
        interactive_handoff: bool,
    }

    impl TrackingBackend {
        fn new() -> (Arc<Self>, Arc<std::sync::atomic::AtomicUsize>) {
            Self::with_handoff(false)
        }

        fn with_handoff(
            interactive_handoff: bool,
        ) -> (Arc<Self>, Arc<std::sync::atomic::AtomicUsize>) {
            let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Arc::new(Self {
                    inner: DemoBackend::new(),
                    shutdown_count: count.clone(),
                    interactive_handoff,
                }),
                count,
            )
        }
    }

    impl fmt::Debug for TrackingBackend {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("TrackingBackend").finish_non_exhaustive()
        }
    }

    impl UiBackend for TrackingBackend {
        fn subscribe(&self) -> watch::Receiver<Arc<DashboardSnapshot>> {
            self.inner.subscribe()
        }

        fn dispatch(
            &self,
            action: UserAction,
        ) -> BoxFuture<
            '_,
            Result<riposte_app::backend::ActionOutcome, riposte_app::backend::BackendError>,
        > {
            self.inner.dispatch(action)
        }

        fn attach_handoff<'a>(
            &'a self,
            target: &'a SessionTarget,
        ) -> BoxFuture<'a, Result<AttachOutcome, riposte_app::backend::BackendError>> {
            if self.interactive_handoff {
                let snap = self.inner.current_snapshot();
                let session = snap
                    .pr_details
                    .get(&target.pr_key)
                    .and_then(|d| d.session.as_ref())
                    .map(|s| s.session.clone());
                return Box::pin(async move {
                    let sess = session.ok_or_else(|| {
                        riposte_app::backend::BackendError::Agent(
                            riposte_app::agent::AgentError::SessionStaleOrEnded(
                                "missing session".to_owned(),
                            ),
                        )
                    })?;
                    Ok(AttachOutcome::InteractiveHandoff {
                        session: Box::new(sess),
                        spec: ProgramSpec::new("claude").args(["attach", "demo-sess-claude"]),
                    })
                });
            }
            self.inner.attach_handoff(target)
        }

        fn shutdown(&self) -> BoxFuture<'_, ()> {
            let count = self.shutdown_count.clone();
            Box::pin(async move {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        }
    }

    struct ErrorOnceEventSource {
        emitted: bool,
    }

    impl EventSource for ErrorOnceEventSource {
        fn next_event(&mut self) -> BoxFuture<'_, Option<io::Result<Event>>> {
            Box::pin(async move {
                if self.emitted {
                    None
                } else {
                    self.emitted = true;
                    Some(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "simulated persistent tty input error",
                    )))
                }
            })
        }
    }

    struct FailingDrawBackend {
        inner: TestBackend,
    }

    impl Backend for FailingDrawBackend {
        type Error = io::Error;

        fn draw<'a, I>(&mut self, _content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "simulated draw failure",
            ))
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn show_cursor(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "ESC[6n must never be queried",
            ))
        }
        fn set_cursor_position<P: Into<ratatui::layout::Position>>(
            &mut self,
            _position: P,
        ) -> io::Result<()> {
            Ok(())
        }
        fn clear(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn clear_region(&mut self, _clear_type: ratatui::backend::ClearType) -> io::Result<()> {
            Ok(())
        }
        fn size(&self) -> io::Result<ratatui::layout::Size> {
            Ok(self.inner.size().unwrap_or_else(|e| match e {}))
        }
        fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
            Ok(self.inner.window_size().unwrap_or_else(|e| match e {}))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct NoDsrTestBackend {
        inner: TestBackend,
        cursor_queried: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Backend for NoDsrTestBackend {
        type Error = io::Error;

        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            let _ = self.inner.draw(content);
            Ok(())
        }
        fn hide_cursor(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn show_cursor(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
            self.cursor_queried
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "ESC[6n must never be queried",
            ))
        }
        fn set_cursor_position<P: Into<ratatui::layout::Position>>(
            &mut self,
            position: P,
        ) -> io::Result<()> {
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
            Ok(())
        }
    }

    #[tokio::test]
    async fn backend_shutdown_runs_and_input_stream_errors_propagate_on_all_error_paths() {
        let host = Arc::new(NoopHost::default());
        let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);

        // 1. Non-TTY error still calls backend.shutdown().
        let (backend1, count1) = TrackingBackend::new();
        let non_tty = HostCapabilities {
            interactive_tty: false,
            ..dark_caps()
        };
        let err1 = run_tui_with_streams(
            backend1,
            host.clone(),
            runner.clone(),
            non_tty,
            TimeZone::UTC,
            CancellationToken::new(),
            || TerminalGuard::enter(NoopOps),
            || Ok(Terminal::new(TestBackend::new(80, 24)).expect("test backend")),
            || ErrorOnceEventSource { emitted: false },
        )
        .await
        .expect_err("non-TTY must fail");
        assert!(matches!(err1, TuiError::NotATty));
        assert_eq!(count1.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 2. TerminalGuard init failure still calls backend.shutdown().
        let (backend2, count2) = TrackingBackend::new();
        let err2 = run_tui_with_streams(
            backend2,
            host.clone(),
            runner.clone(),
            dark_caps(),
            TimeZone::UTC,
            CancellationToken::new(),
            || -> Result<TerminalGuard<NoopOps>, TuiError> {
                Err(TuiError::Io(io::Error::other(
                    "simulated guard enter error",
                )))
            },
            || Ok(Terminal::new(TestBackend::new(80, 24)).expect("test backend")),
            || ErrorOnceEventSource { emitted: false },
        )
        .await
        .expect_err("guard init error must surface");
        assert!(matches!(err2, TuiError::Io(_)));
        assert_eq!(count2.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 3. Draw failure (while also asserting get_cursor_position is never called on startup!)
        //    surfaces error AND calls backend.shutdown().
        let (backend3, count3) = TrackingBackend::new();
        let err3 = run_tui_with_streams(
            backend3,
            host.clone(),
            runner.clone(),
            dark_caps(),
            TimeZone::UTC,
            CancellationToken::new(),
            || TerminalGuard::enter(NoopOps),
            || {
                Terminal::new(FailingDrawBackend {
                    inner: TestBackend::new(80, 24),
                })
                .map_err(TuiError::Io)
            },
            || ErrorOnceEventSource { emitted: false },
        )
        .await
        .expect_err("draw failure must surface");
        assert!(matches!(err3, TuiError::Io(_)));
        assert_eq!(count3.load(std::sync::atomic::Ordering::SeqCst), 1);

        // 4. Persistent terminal input stream error propagates out of run_tui_with_streams AND
        //    executes backend.shutdown().
        let (backend4, count4) = TrackingBackend::new();
        let err4 = run_tui_with_streams(
            backend4,
            host,
            runner,
            dark_caps(),
            TimeZone::UTC,
            CancellationToken::new(),
            || TerminalGuard::enter(NoopOps),
            || Ok(Terminal::new(TestBackend::new(80, 24)).expect("test backend")),
            || ErrorOnceEventSource { emitted: false },
        )
        .await
        .expect_err("input stream IO error must propagate instead of looping");
        assert!(matches!(err4, TuiError::Io(_)));
        assert_eq!(count4.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn run_tui_startup_and_interactive_handoff_never_query_cursor_position() {
        let host = Arc::new(NoopHost::default());
        let runner: Arc<dyn ProgramRunner> = Arc::new(NoopRunner);
        let (backend, shutdown_count) = TrackingBackend::with_handoff(true);
        let cursor_queried = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cursor_queried_clone = cursor_queried.clone();
        let stream_seq = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stream_seq_clone = stream_seq.clone();

        run_tui_with_streams(
            backend,
            host,
            runner,
            dark_caps(),
            TimeZone::UTC,
            CancellationToken::new(),
            || TerminalGuard::enter(NoopOps),
            move || {
                Terminal::new(NoDsrTestBackend {
                    inner: TestBackend::new(120, 36),
                    cursor_queried: cursor_queried_clone,
                })
                .map_err(TuiError::Io)
            },
            move || {
                let seq = stream_seq_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (tx, rx) = mpsc::unbounded_channel();
                if seq == 0 {
                    // First stream triggers interactive attach handoff (`t`).
                    let _ = tx.send(Event::Key(KeyEvent::new(
                        CtKeyCode::Char('t'),
                        KeyModifiers::NONE,
                    )));
                } else {
                    // Post-handoff recreated stream exits cleanly (`q`).
                    let _ = tx.send(Event::Key(KeyEvent::new(
                        CtKeyCode::Char('q'),
                        KeyModifiers::NONE,
                    )));
                }
                ChannelEventSource { rx }
            },
        )
        .await
        .expect("startup + handoff + quit must succeed without DSR");

        assert!(
            !cursor_queried.load(std::sync::atomic::Ordering::SeqCst),
            "get_cursor_position must never be queried on startup or handoff"
        );
        assert_eq!(stream_seq.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(shutdown_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn oversized_phone_card_pages_through_all_wrapped_status_lines_with_continuation_edges() {
        let demo = DemoBackend::new();
        let mut snap: DashboardSnapshot = (**demo.subscribe().borrow()).clone();

        // Reproduce 38x16 with a 3-row pinned auto notice and a single PR carrying a 130-char
        // stacked branch status so the bordered card exceeds the 7-row phone list body height.
        snap.config.auto_exposure = Some(riposte_app::backend::AutoExposureSnapshot {
            exposure_id: 1,
            newly_exposed_teams: vec!["API".to_owned()],
            newly_exposed_repos: Vec::new(),
        });
        let long_branch = format!(
            "feature/{}-final-suffix-marker",
            "stacked-segment-".repeat(7)
        );
        assert!(long_branch.len() >= 130);
        snap.board.items.truncate(1);
        snap.board.items[0].status_sentence = format!("Targets {long_branch} (stacked)");

        let theme_input = ThemeInput::from_capabilities(dark_caps(), true);
        let mut ui = UiState::new(theme_input, TimeZone::UTC);
        ui.sync_with_snapshot(&snap);

        let mut terminal = Terminal::new(TestBackend::new(38, 16)).expect("38x16 terminal");
        let mut rendered_pages = Vec::new();
        let mut seen_suffix = false;

        // Render initial slice (page 0) and page down until reaching the end of the oversized card.
        for step in 0..8usize {
            let mut text = String::new();
            terminal
                .draw(|frame| {
                    let _ = ui.render(frame, &snap);
                    let buf = frame.buffer_mut();
                    for y in 0..16 {
                        for x in 0..38 {
                            text.push_str(buf[(x, y)].symbol());
                        }
                        text.push('\n');
                    }
                })
                .expect("draw");
            if step == 0 {
                assert!(
                    ui.max_list_scroll > 0,
                    "oversized phone card must report non-zero max_list_scroll (got 0)"
                );
            }
            let body_compact: String = text
                .lines()
                .skip(6)
                .take(7)
                .map(|line| line.trim_matches(|c| c == '│' || c == ' '))
                .collect();
            if body_compact.contains("final-suffix-marker") && body_compact.contains("(stacked)") {
                seen_suffix = true;
            }
            rendered_pages.push(text);
            if ui.list_scroll >= ui.max_list_scroll {
                break;
            }
            let prev_scroll = ui.list_scroll;
            let _ = ui.handle_key_event(
                KeyEvent::new(CtKeyCode::PageDown, KeyModifiers::NONE),
                &snap,
            );
            assert!(
                ui.list_scroll > prev_scroll,
                "PageDown must advance intra-card continuation slice"
            );
        }

        assert!(
            seen_suffix,
            "every wrapped status line including final suffix must become visible across pages:\n{}",
            rendered_pages.join("---\n")
        );

        // Paging back up returns cleanly to slice 0 (top of the card).
        while ui.list_scroll > 0 {
            let prev_scroll = ui.list_scroll;
            let _ =
                ui.handle_key_event(KeyEvent::new(CtKeyCode::PageUp, KeyModifiers::NONE), &snap);
            assert!(ui.list_scroll < prev_scroll);
        }
        assert_eq!(ui.list_scroll, 0);
    }
}
