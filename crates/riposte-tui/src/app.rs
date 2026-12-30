//! Interactive TUI event loop, modal layer stack, and safety invariants.
//!
//! Covers pointer stability/double-tap guards, motion/feedback one-shot timers, async decision
//! dispatch with 2 s Quit flush, dynamic tab-title deduplication, verified-host `OSC 8` links,
//! and interactive attach handoff.

use std::fmt;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use crossterm::event::{
    Event, EventStream, KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton,
    MouseEvent, MouseEventKind,
};
use futures_core::Stream;
use jiff::tz::TimeZone;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::Rect;
use ratatui::{Frame, Terminal};
use riposte_app::agent::{AttachOutcome, SessionTarget};
use riposte_app::backend::{
    ActionOutcome, BackendError, DashboardSnapshot, DirectMergeRequest, UiBackend, UserAction,
};
use riposte_app::config::{FocusContext, KeyAction, KeyCode};
use riposte_app::host::{HostCapabilities, PendingOscState, TerminalHost};
use riposte_app::program::{BoxFuture, ProgramRunner};
use riposte_app::store::{HoldDecision, HoldDecisionRequest, QuestionAnswerRequest};
use riposte_core::agent::{
    AgentProvider, FinishMode, HoldState, HoldVerification, MergeMethod, QuestionAnswer, Role,
    SessionSignal, StaleReason, TerminalPrompt, WorkflowKind,
};
use riposte_core::board::AttentionGroup;
use riposte_core::clean::clean_single_line;
use riposte_core::pull::{PrKey, PrLifecycleState, RepoMergeMethods};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::interaction::{
    DirectMergeModalState, FeedbackState, FindFilter, FrozenHoldInfo, GoAheadModalState,
    HelpModalState, InFlightActionKey, InFlightTracker, ModalCaller, ModalFrame, ModalKind,
    ModalWrapLayout, MotionHighlightTracker, NOT_YET_PRESETS, NotYetModalState, NoticesModalState,
    PhoneMenuAction, PickerModalState, PointerActivation, PointerTracker, QuestionModalState,
    SearchModalState, StopModalState, SurfaceSignature, TextEditorState, WHEEL_SCROLL_LINES,
    WeekModalState, rect_contains,
};
use crate::terminal::{
    CrosstermOps, TerminalGuard, TerminalOps, TuiError, clear_without_cursor_query,
    emit_osc8_links, install_panic_hook, suspend_for_handoff,
};
use crate::theme::{Theme, ThemeInput};
use crate::views::{
    BoardLayout, DetailsActionKind, FocusedPane, HitMap, HitTarget, InteractiveRenderResult,
    LayoutBreakpoint, Osc8Link, OverlayContext, PhoneSurface, ViewContext, can_direct_merge,
    hold_verification_notice, phone_list_pr_at_scroll, render_dashboard_with_state,
    visible_board_items_filtered,
};

// ---------------------------------------------------------------------------
// Pending async effects & completion records
// ---------------------------------------------------------------------------

/// Side effect produced by handling a terminal input event, executed asynchronously by [`TuiApp`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingEffect {
    /// Dispatch a typed identity-targeted action to [`UiBackend`].
    Dispatch(UserAction),
    /// Focus or interactively attach to an active linked coding agent session.
    AttachSession(SessionTarget),
}

struct CompletedDispatch {
    id: u64,
    target_key: InFlightActionKey,
    action: UserAction,
    result: Result<ActionOutcome, BackendError>,
}

/// Detects whether tap-only pointer normalization should be enabled from an injectable environment
/// reader (`RIPOSTE_TAP_ONLY=1|true`, case-insensitive).
pub fn detect_tap_only_with_env<F>(mut get_var: F) -> bool
where
    F: FnMut(&str) -> Option<String>,
{
    get_var("RIPOSTE_TAP_ONLY")
        .is_some_and(|raw| matches!(raw.trim().to_ascii_lowercase().as_str(), "1" | "true"))
}

/// Detects tap-only host mode from the live process environment (`RIPOSTE_TAP_ONLY`).
pub fn detect_tap_only_from_env() -> bool {
    detect_tap_only_with_env(|key| std::env::var(key).ok())
}

// ---------------------------------------------------------------------------
// Local UI state, modal stack, pointer/motion/feedback trackers
// ---------------------------------------------------------------------------

/// Maximum inter-byte gap allowed while swallowing a leaked OSC terminal reply burst.
const OSC_REPLY_INTER_BYTE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(50);

/// Maximum initial grace window when `TtyProbe` timed out mid-OSC and armed the filter at startup.
const OSC_ARMED_TAIL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);

/// Maximum payload characters swallowed within one leaked OSC reply before resetting cleanly.
const MAX_FILTERED_OSC_BYTES: usize = 2048;

/// Maximum bytes swallowed within one split `CSI` reply tail (for example `DA1` split after `ESC`).
const MAX_FILTERED_CSI_BYTES: usize = 64;

/// Filters late `OSC` terminal replies (`OSC 11;...`, `OSC 7501;...`) and split probe reply tails
/// that arrive after startup probing ends so Crossterm's fallback key parsing (`Alt+]`, payload
/// chars, `Ctrl+g` / `Alt+\`) can never trigger dashboard shortcuts or agent launches.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum TerminalReplyFilter {
    #[default]
    Normal,
    PendingEsc {
        started_at: Instant,
    },
    InCsi {
        last_byte_at: Instant,
        bytes_seen: usize,
        resume_osc: bool,
    },
    InOsc {
        last_byte_at: Instant,
        timeout: std::time::Duration,
        bytes_seen: usize,
        pending_esc: bool,
    },
}

impl TerminalReplyFilter {
    const fn arm_pending_osc(&mut self, state: PendingOscState, now: Instant) {
        *self = match state {
            PendingOscState::None => Self::Normal,
            PendingOscState::PendingEsc => Self::PendingEsc { started_at: now },
            PendingOscState::InOsc { pending_esc } => Self::InOsc {
                last_byte_at: now,
                timeout: OSC_ARMED_TAIL_TIMEOUT,
                bytes_seen: 0,
                pending_esc,
            },
        };
    }

    const fn is_alt_char(ke: KeyEvent, ch: char) -> bool {
        matches!(ke.code, CtKeyCode::Char(c) if c == ch)
            && ke.modifiers.contains(KeyModifiers::ALT)
            && !ke.modifiers.contains(KeyModifiers::CONTROL)
    }

    const fn is_plain_char(ke: KeyEvent, ch: char) -> bool {
        matches!(ke.code, CtKeyCode::Char(c) if c == ch)
            && !ke.modifiers.contains(KeyModifiers::CONTROL)
            && !ke.modifiers.contains(KeyModifiers::ALT)
    }

    const fn is_bel_key(ke: KeyEvent) -> bool {
        matches!(ke.code, CtKeyCode::Char('g' | 'G'))
            && ke.modifiers.contains(KeyModifiers::CONTROL)
    }

    fn is_osc_payload_char(ke: KeyEvent) -> bool {
        matches!(ke.code, CtKeyCode::Char(c) if !c.is_control())
            && !ke
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    }

    fn should_drop(&mut self, event: &Event, now: Instant) -> bool {
        match *self {
            Self::Normal => self.handle_normal(event, now),
            Self::PendingEsc { started_at } => self.handle_pending_esc(event, started_at, now),
            Self::InCsi {
                last_byte_at,
                bytes_seen,
                resume_osc,
            } => self.handle_in_csi(event, last_byte_at, bytes_seen, resume_osc, now),
            Self::InOsc {
                last_byte_at,
                timeout,
                bytes_seen,
                pending_esc,
            } => self.handle_in_osc(event, last_byte_at, timeout, bytes_seen, pending_esc, now),
        }
    }

    fn handle_pending_esc(&mut self, event: &Event, started_at: Instant, now: Instant) -> bool {
        if now.saturating_duration_since(started_at) > OSC_ARMED_TAIL_TIMEOUT {
            *self = Self::Normal;
            return self.handle_normal(event, now);
        }
        match *event {
            Event::Key(ke) => {
                if ke.kind == KeyEventKind::Release {
                    return false;
                }
                if Self::is_plain_char(ke, ']') {
                    *self = Self::InOsc {
                        last_byte_at: now,
                        timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                        bytes_seen: 0,
                        pending_esc: false,
                    };
                    return true;
                }
                if Self::is_plain_char(ke, '[') {
                    *self = Self::InCsi {
                        last_byte_at: now,
                        bytes_seen: 0,
                        resume_osc: false,
                    };
                    return true;
                }
                *self = Self::Normal;
                self.handle_normal(event, now)
            }
            Event::Resize(_, _) | Event::FocusGained | Event::FocusLost => false,
            Event::Mouse(_) | Event::Paste(_) => {
                *self = Self::Normal;
                false
            }
        }
    }

    fn handle_in_csi(
        &mut self,
        event: &Event,
        last_byte_at: Instant,
        bytes_seen: usize,
        resume_osc: bool,
        now: Instant,
    ) -> bool {
        if now.saturating_duration_since(last_byte_at) > OSC_REPLY_INTER_BYTE_TIMEOUT
            || bytes_seen >= MAX_FILTERED_CSI_BYTES
        {
            *self = Self::Normal;
            return self.handle_normal(event, now);
        }
        match *event {
            Event::Key(ke) => {
                if ke.kind == KeyEventKind::Release {
                    return true;
                }
                if !ke
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && let CtKeyCode::Char(c) = ke.code
                {
                    if (' '..='?').contains(&c) {
                        *self = Self::InCsi {
                            last_byte_at: now,
                            bytes_seen: bytes_seen.saturating_add(1),
                            resume_osc,
                        };
                        return true;
                    }
                    if ('@'..='~').contains(&c) {
                        *self = if resume_osc {
                            Self::InOsc {
                                last_byte_at: now,
                                timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                                bytes_seen: 0,
                                pending_esc: false,
                            }
                        } else {
                            Self::Normal
                        };
                        return true;
                    }
                }
                *self = Self::Normal;
                self.handle_normal(event, now)
            }
            Event::Resize(_, _) | Event::FocusGained | Event::FocusLost => false,
            Event::Mouse(_) | Event::Paste(_) => {
                *self = Self::Normal;
                false
            }
        }
    }

    fn handle_in_osc(
        &mut self,
        event: &Event,
        last_byte_at: Instant,
        timeout: std::time::Duration,
        bytes_seen: usize,
        pending_esc: bool,
        now: Instant,
    ) -> bool {
        if now.saturating_duration_since(last_byte_at) > timeout
            || bytes_seen >= MAX_FILTERED_OSC_BYTES
        {
            *self = Self::Normal;
            return self.handle_normal(event, now);
        }

        match *event {
            Event::Key(ke) => {
                if ke.kind == KeyEventKind::Release {
                    return true;
                }
                if pending_esc {
                    if Self::is_plain_char(ke, '\\') {
                        // Completed split ST (`ESC` then `\`).
                        *self = Self::Normal;
                        return true;
                    }
                    if Self::is_plain_char(ke, ']') {
                        // Unterminated OSC followed immediately by a split new `OSC`.
                        *self = Self::InOsc {
                            last_byte_at: now,
                            timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                            bytes_seen: 0,
                            pending_esc: false,
                        };
                        return true;
                    }
                    if Self::is_plain_char(ke, '[') {
                        // Unterminated OSC followed by a split `CSI` (for example `DA1`); resume
                        // `InOsc` once the CSI final byte completes so any trailing OSC tail is
                        // also swallowed.
                        *self = Self::InCsi {
                            last_byte_at: now,
                            bytes_seen: 0,
                            resume_osc: true,
                        };
                        return true;
                    }
                    *self = Self::Normal;
                    return self.handle_normal(event, now);
                }
                if Self::is_bel_key(ke)
                    || Self::is_alt_char(ke, '\\')
                    || matches!(ke.code, CtKeyCode::Char('\u{009c}'))
                {
                    *self = Self::Normal;
                    return true;
                }
                if ke.code == CtKeyCode::Esc && ke.modifiers.is_empty() {
                    *self = Self::InOsc {
                        last_byte_at: now,
                        timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                        bytes_seen,
                        pending_esc: true,
                    };
                    return true;
                }
                if Self::is_alt_char(ke, ']') {
                    *self = Self::InOsc {
                        last_byte_at: now,
                        timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                        bytes_seen: 0,
                        pending_esc: false,
                    };
                    return true;
                }
                if Self::is_osc_payload_char(ke) {
                    *self = Self::InOsc {
                        last_byte_at: now,
                        timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                        bytes_seen: bytes_seen.saturating_add(1),
                        pending_esc: false,
                    };
                    return true;
                }
                // Non-OSC control keys (including Ctrl-C, arrows, Enter) immediately exit
                // filtering so user input is never blocked.
                *self = Self::Normal;
                false
            }
            Event::Resize(_, _) | Event::FocusGained | Event::FocusLost => false,
            Event::Mouse(_) | Event::Paste(_) => {
                *self = Self::Normal;
                false
            }
        }
    }

    fn handle_normal(&mut self, event: &Event, now: Instant) -> bool {
        let Event::Key(ke) = *event else {
            return false;
        };
        if ke.kind == KeyEventKind::Release {
            return false;
        }
        if Self::is_alt_char(ke, ']') {
            *self = Self::InOsc {
                last_byte_at: now,
                timeout: OSC_REPLY_INTER_BYTE_TIMEOUT,
                bytes_seen: 0,
                pending_esc: false,
            };
            return true;
        }
        // Stray ST terminator (`\x1b\\`) is never a valid Riposte keybinding.
        Self::is_alt_char(ke, '\\')
    }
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
    /// Applied board Find filter (empty when inactive).
    pub applied_filter: FindFilter,
    /// Transient per-PR coding agent picker override (cleared on launch, PR change, or reset).
    pub picker_override: Option<(PrKey, AgentProvider)>,
    /// Active modal layer stack (topmost layer owns focus).
    pub modal_stack: Vec<ModalFrame>,
    /// Press-release pointer capture, 500 ms stability guard, and 500 ms double-tap guard.
    pub pointer: PointerTracker,
    /// 1,000 ms visible group-transition title highlight tracker.
    pub motion: MotionHighlightTracker,
    /// 3,000 ms transient feedback banner state.
    pub feedback: FeedbackState,
    /// In-flight backend dispatch deduplication & 2 s Quit flush state.
    pub in_flight: InFlightTracker,
    /// Normalize standalone pointer releases on tap-only hosts (`docs/design.md`).
    pub tap_only_host: bool,
    /// Whether the terminal host verified `OSC 8` hyperlink support.
    pub osc8_hyperlinks: bool,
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
    /// Layout rectangles from the most recent render pass.
    pub last_layout: BoardLayout,
    /// Verified-host `OSC 8` links emitted by the latest render pass.
    pub last_osc8_links: Vec<Osc8Link>,
    /// Active text insertion caret coordinates from the latest render pass.
    pub last_cursor: Option<(u16, u16)>,
    /// Dirty flag gating rendering (ensuring 0 redraws while idle).
    pub dirty: bool,
    /// Request flag to exit the event loop cleanly.
    pub should_quit: bool,
    /// Total number of frames rendered so far (used by zero-CPU idle tests).
    pub render_count: u64,
    last_area: Rect,
    list_page_step: usize,
    details_page_step: usize,
    details_next_page: Option<usize>,
    details_prev_page: Option<usize>,
    list_bounds_valid: bool,
    details_bounds_valid: bool,
    last_visible_order: Vec<PrKey>,
    selected_was_done: bool,
    last_tab_title_key: Option<(usize, bool)>,
    auto_banner_fully_visible: bool,
    next_other_dispatch_seq: u64,
    reply_filter: TerminalReplyFilter,
}

impl UiState {
    /// Creates initial dashboard UI state from probed terminal capabilities and explicit timezone.
    pub fn new(theme_input: ThemeInput, time_zone: TimeZone) -> Self {
        let osc8_hyperlinks = theme_input.capabilities.osc8_hyperlinks;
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
            applied_filter: FindFilter::default(),
            picker_override: None,
            modal_stack: Vec::new(),
            pointer: PointerTracker::default(),
            motion: MotionHighlightTracker::default(),
            feedback: FeedbackState::default(),
            in_flight: InFlightTracker::default(),
            tap_only_host: false,
            osc8_hyperlinks,
            theme_input,
            theme,
            time_zone,
            hit_map: HitMap::default(),
            last_breakpoint: LayoutBreakpoint::Wide,
            last_layout: BoardLayout {
                breakpoint: LayoutBreakpoint::Wide,
                notices: Rect::default(),
                header: Rect::default(),
                list: Rect::default(),
                divider: Rect::default(),
                details: Rect::default(),
                footer: Rect::default(),
                frame: Rect::default(),
                scroll: crate::views::ScrollBounds::default(),
            },
            last_osc8_links: Vec::new(),
            last_cursor: None,
            dirty: true,
            should_quit: false,
            render_count: 0,
            last_area: Rect::default(),
            list_page_step: 1,
            details_page_step: 5,
            details_next_page: None,
            details_prev_page: None,
            list_bounds_valid: false,
            details_bounds_valid: false,
            last_visible_order: Vec::new(),
            selected_was_done: false,
            last_tab_title_key: None,
            auto_banner_fully_visible: false,
            next_other_dispatch_seq: 1,
            reply_filter: TerminalReplyFilter::Normal,
        }
    }

    /// Arms the leaked-OSC filter from residual startup probe parser state so trailing reply bytes
    /// (including bare `ESC` or `OSC` split across the probe boundary) cannot reach key bindings.
    pub const fn arm_pending_osc(&mut self, state: PendingOscState, now: Instant) {
        self.reply_filter.arm_pending_osc(state, now);
    }

    /// Returns `true` when the currently selected pull request was already in `Done today` when
    /// selected (so snapshot refreshes do not treat it as newly merged).
    pub const fn selected_was_done(&self) -> bool {
        self.selected_was_done
    }

    /// Synchronizes team bounds, theme emoji flag, motion highlights, open modal invalidation,
    /// and stable `PrKey` selection against `snapshot` at the current Tokio instant.
    pub fn sync_with_snapshot(&mut self, snapshot: &DashboardSnapshot) {
        self.sync_with_snapshot_at(snapshot, Instant::now());
    }

    /// Synchronizes state against `snapshot` at explicit monotonic instant `now`.
    pub fn sync_with_snapshot_at(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        self.sync_with_snapshot_mode(snapshot, false, now);
    }

    fn sync_with_snapshot_mode(
        &mut self,
        snapshot: &DashboardSnapshot,
        team_or_filter_changed: bool,
        now: Instant,
    ) {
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

        let active_filter = (!self.applied_filter.is_empty()).then_some(&self.applied_filter);
        let (visible, _) = visible_board_items_filtered(
            snapshot,
            self.active_team_index,
            self.done_today_expanded,
            active_filter,
        );
        self.sync_motion_with_visible(&visible, snapshot.config.motion, now);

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
                } else if team_or_filter_changed {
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
            // Transient picker override clears automatically on changing selected PR.
            if self
                .picker_override
                .as_ref()
                .is_some_and(|(k, _)| resolved.as_ref() != Some(k))
            {
                self.picker_override = None;
            }
        }
        self.selected_pr = resolved;
        self.selected_was_done = self.selected_pr.as_ref().is_some_and(|sel| {
            visible
                .iter()
                .find(|item| &item.key == sel)
                .is_some_and(|item| item.group == AttentionGroup::DoneToday)
        });
        self.last_visible_order = visible.iter().map(|item| item.key.clone()).collect();

        // Reconcile open modals with incoming snapshot (non-auto-closing freeze on invalidation!).
        self.reconcile_modals_with_snapshot(snapshot);
    }

    #[allow(clippy::too_many_lines)]
    fn reconcile_modals_with_snapshot(&mut self, snapshot: &DashboardSnapshot) {
        for frame in &mut self.modal_stack {
            match &mut frame.kind {
                ModalKind::Question(q) => {
                    if q.is_terminal_prompt_only() || q.frozen_reason.is_some() {
                        continue;
                    }
                    let Some(viewed) = &q.question else {
                        continue;
                    };
                    let detail = snapshot.pr_details.get(&q.pr_key);
                    let session_alive = detail.and_then(|d| d.session.as_ref()).is_some_and(|s| {
                        s.session.session_id == viewed.session_id && !s.session.stopped
                    });
                    let same_open_question = detail
                        .and_then(|d| d.open_question.as_ref())
                        .is_some_and(|live| {
                            live.is_open()
                                && live.id == viewed.id
                                && live.revision == viewed.revision
                                && live.session_id == viewed.session_id
                        });
                    if !same_open_question || !session_alive {
                        q.frozen_reason = Some("Already answered. Close to return.".to_owned());
                        self.dirty = true;
                    }
                }
                ModalKind::GoAhead(ga) => {
                    if ga.frozen.is_some() {
                        continue;
                    }
                    let Some(detail) = snapshot.pr_details.get(&ga.pr_key) else {
                        ga.frozen = Some(FrozenHoldInfo {
                            sentence: "Plan changed. Nothing sent.".to_owned(),
                            latest_sha: None,
                        });
                        self.dirty = true;
                        continue;
                    };
                    let session_alive = detail.session.as_ref().is_some_and(|s| {
                        s.session.session_id == ga.hold.session_id && !s.session.stopped
                    });
                    if !session_alive {
                        ga.frozen = Some(FrozenHoldInfo {
                            sentence: StaleReason::SessionEnded.sentence().to_owned(),
                            latest_sha: None,
                        });
                        self.dirty = true;
                        continue;
                    }
                    let pr_sha = clean_single_line(&detail.pull_request.head_sha);
                    let Some(live_hold) = &detail.open_hold else {
                        let frozen = if !pr_sha.is_empty() && pr_sha != ga.hold.head_sha {
                            FrozenHoldInfo {
                                sentence: StaleReason::NewCommit {
                                    latest_head_sha: Some(pr_sha.clone()),
                                }
                                .sentence()
                                .to_owned(),
                                latest_sha: Some(pr_sha),
                            }
                        } else if !ga.hold.is_heartbeat_fresh(snapshot.captured_at) {
                            FrozenHoldInfo {
                                sentence: "Hold expired. Nothing sent.".to_owned(),
                                latest_sha: None,
                            }
                        } else {
                            FrozenHoldInfo {
                                sentence: StaleReason::PlanChanged.sentence().to_owned(),
                                latest_sha: None,
                            }
                        };
                        ga.frozen = Some(frozen);
                        self.dirty = true;
                        continue;
                    };

                    // Replacement or SHA mismatch -> freeze old confirmation (NEVER retarget!).
                    if live_hold.id != ga.hold.id
                        || live_hold.revision != ga.hold.revision
                        || live_hold.session_id != ga.hold.session_id
                        || live_hold.head_sha != ga.hold.head_sha
                        || (!pr_sha.is_empty() && pr_sha != ga.hold.head_sha)
                    {
                        let latest_sha = if live_hold.head_sha != ga.hold.head_sha {
                            Some(clean_single_line(&live_hold.head_sha))
                        } else if !pr_sha.is_empty() && pr_sha != ga.hold.head_sha {
                            Some(pr_sha)
                        } else {
                            None
                        };
                        let sentence = if latest_sha.is_some() {
                            StaleReason::NewCommit {
                                latest_head_sha: latest_sha.clone(),
                            }
                            .sentence()
                            .to_owned()
                        } else {
                            StaleReason::PlanChanged.sentence().to_owned()
                        };
                        ga.frozen = Some(FrozenHoldInfo {
                            sentence,
                            latest_sha,
                        });
                        self.dirty = true;
                        continue;
                    }

                    let live_ver = detail
                        .hold_verification
                        .as_ref()
                        .unwrap_or(&live_hold.verification);
                    if let HoldVerification::Superseded { reason } = live_ver {
                        let latest_sha = match reason {
                            StaleReason::NewCommit { latest_head_sha } => {
                                latest_head_sha.clone().or_else(|| {
                                    (!pr_sha.is_empty() && pr_sha != ga.hold.head_sha)
                                        .then_some(pr_sha)
                                })
                            }
                            _ => None,
                        };
                        ga.frozen = Some(FrozenHoldInfo {
                            sentence: reason.sentence().to_owned(),
                            latest_sha,
                        });
                        self.dirty = true;
                        continue;
                    }

                    if !live_hold.is_open() {
                        let sentence = match &live_hold.state {
                            HoldState::Stale { reason } => reason.sentence().to_owned(),
                            _ => StaleReason::PlanChanged.sentence().to_owned(),
                        };
                        ga.frozen = Some(FrozenHoldInfo {
                            sentence,
                            latest_sha: None,
                        });
                        self.dirty = true;
                        continue;
                    }

                    if !live_hold.is_heartbeat_fresh(snapshot.captured_at) {
                        ga.frozen = Some(FrozenHoldInfo {
                            sentence: "Hold expired. Nothing sent.".to_owned(),
                            latest_sha: None,
                        });
                        self.dirty = true;
                        continue;
                    }

                    // If already verified and readiness evidence changed on the same hold -> freeze
                    // unless an approval-only hold simply saw pending checks finish cleanly!
                    if ga.verification.can_confirm()
                        && live_hold.readiness_evidence != ga.hold.readiness_evidence
                    {
                        let benign_progress = ga.hold.action_kind
                            == riposte_core::agent::HoldActionKind::Approve
                            && ga
                                .hold
                                .readiness_evidence
                                .as_ref()
                                .zip(live_hold.readiness_evidence.as_ref())
                                .is_some_and(|(old, new)| {
                                    old.is_benign_approve_check_progress(new)
                                });
                        if !benign_progress {
                            let sentence = classify_evidence_change(
                                ga.hold.readiness_evidence.as_ref(),
                                live_hold.readiness_evidence.as_ref(),
                            )
                            .sentence()
                            .to_owned();
                            ga.frozen = Some(FrozenHoldInfo {
                                sentence,
                                latest_sha: None,
                            });
                            self.dirty = true;
                            continue;
                        }
                    }

                    ga.hold.heartbeat_at = live_hold.heartbeat_at;

                    // Same exact revision transitioning verification (e.g. CacheLag -> Verified).
                    if ga.verification != *live_ver
                        || ga.hold.readiness_evidence != live_hold.readiness_evidence
                    {
                        let became_verified =
                            !ga.verification.can_confirm() && live_ver.can_confirm();
                        ga.verification = live_ver.clone();
                        ga.hold.verification = live_ver.clone();
                        ga.hold.readiness_evidence = live_hold.readiness_evidence.clone();
                        if became_verified {
                            ga.seen_end = false;
                        }
                        self.dirty = true;
                    }
                }
                ModalKind::NotYet(ny) => {
                    if ny.frozen_reason.is_some() {
                        continue;
                    }
                    let Some(detail) = snapshot.pr_details.get(&ny.pr_key) else {
                        ny.frozen_reason = Some(StaleReason::PlanChanged.sentence().to_owned());
                        self.dirty = true;
                        continue;
                    };
                    let session_alive = detail.session.as_ref().is_some_and(|s| {
                        s.session.session_id == ny.session_id && !s.session.stopped
                    });
                    if !session_alive {
                        ny.frozen_reason = Some(StaleReason::SessionEnded.sentence().to_owned());
                        self.dirty = true;
                        continue;
                    }
                    let pr_sha = clean_single_line(&detail.pull_request.head_sha);
                    let Some(live_hold) = &detail.open_hold else {
                        let sentence = if !pr_sha.is_empty() && pr_sha != ny.head_sha {
                            StaleReason::NewCommit {
                                latest_head_sha: Some(pr_sha),
                            }
                            .sentence()
                        } else {
                            StaleReason::PlanChanged.sentence()
                        };
                        ny.frozen_reason = Some(sentence.to_owned());
                        self.dirty = true;
                        continue;
                    };

                    // Replacement or commit SHA mismatch -> freeze NotYet (preserving any draft!).
                    let same_hold_identity =
                        (
                            live_hold.id.as_str(),
                            live_hold.revision,
                            live_hold.session_id.as_str(),
                        ) == (ny.hold_id.as_str(), ny.revision, ny.session_id.as_str());
                    let sha_changed = live_hold.head_sha != ny.head_sha
                        || (!pr_sha.is_empty() && pr_sha != ny.head_sha);
                    if !same_hold_identity || sha_changed {
                        let sentence = if sha_changed {
                            StaleReason::NewCommit {
                                latest_head_sha: None,
                            }
                            .sentence()
                        } else {
                            StaleReason::PlanChanged.sentence()
                        };
                        ny.frozen_reason = Some(sentence.to_owned());
                        self.dirty = true;
                        continue;
                    }

                    let live_ver = detail
                        .hold_verification
                        .as_ref()
                        .unwrap_or(&live_hold.verification);
                    if let HoldVerification::Superseded { reason } = live_ver {
                        ny.frozen_reason = Some(reason.sentence().to_owned());
                        self.dirty = true;
                        continue;
                    }

                    if !live_hold.is_open() {
                        let sentence = match &live_hold.state {
                            HoldState::Stale { reason } => reason.sentence(),
                            _ => StaleReason::PlanChanged.sentence(),
                        };
                        ny.frozen_reason = Some(sentence.to_owned());
                        self.dirty = true;
                        continue;
                    }

                    if !live_hold.is_heartbeat_fresh(snapshot.captured_at) {
                        ny.frozen_reason = Some("Hold expired. Nothing sent.".to_owned());
                        self.dirty = true;
                        continue;
                    }

                    // If already verified and readiness evidence changed on the same hold -> freeze
                    // unless an approval-only hold simply saw pending checks finish cleanly!
                    if ny.verification.can_confirm()
                        && live_hold.readiness_evidence != ny.readiness_evidence
                    {
                        let benign_progress = live_hold.action_kind
                            == riposte_core::agent::HoldActionKind::Approve
                            && ny
                                .readiness_evidence
                                .as_ref()
                                .zip(live_hold.readiness_evidence.as_ref())
                                .is_some_and(|(old, new)| {
                                    old.is_benign_approve_check_progress(new)
                                });
                        if !benign_progress {
                            ny.frozen_reason = Some(
                                classify_evidence_change(
                                    ny.readiness_evidence.as_ref(),
                                    live_hold.readiness_evidence.as_ref(),
                                )
                                .sentence()
                                .to_owned(),
                            );
                            self.dirty = true;
                            continue;
                        }
                    }

                    if ny.verification != *live_ver
                        || ny.readiness_evidence != live_hold.readiness_evidence
                    {
                        ny.verification = live_ver.clone();
                        ny.readiness_evidence = live_hold.readiness_evidence.clone();
                        self.dirty = true;
                    }
                }
                ModalKind::Stop(st) => {
                    if st.frozen_reason.is_some() {
                        continue;
                    }
                    let still_stoppable = snapshot
                        .pr_details
                        .get(&st.pr_key)
                        .and_then(|d| d.session.as_ref())
                        .is_some_and(|s| s.session.session_id == st.session_id && s.can_stop);
                    if !still_stoppable {
                        st.frozen_reason = Some("Session ended. Nothing stopped.".to_owned());
                        self.dirty = true;
                    }
                }
                ModalKind::Notices(nt) => {
                    let current_id = snapshot
                        .config
                        .auto_exposure
                        .as_ref()
                        .map(|e| e.exposure_id);
                    if nt.seen_exposure_id != current_id {
                        nt.seen_exposure_id = current_id;
                        nt.seen_auto_scopes_end = false;
                        nt.wrap_layout = None;
                        frame.scroll = 0;
                        frame.max_scroll = 0;
                        frame.next_page = None;
                        frame.prev_page = None;
                        self.dirty = true;
                    }
                }
                ModalKind::Search(sr) => {
                    let filter = FindFilter::parse(sr.editor.text());
                    let (matches, _) = visible_board_items_filtered(
                        snapshot,
                        self.active_team_index,
                        true,
                        Some(&filter),
                    );
                    if sr
                        .preview_selected_pr
                        .as_ref()
                        .is_none_or(|k| !matches.iter().any(|m| &m.key == k))
                    {
                        sr.preview_selected_pr = matches.first().map(|m| m.key.clone());
                    }
                }
                ModalKind::DirectMerge(dm) => {
                    if dm.frozen_reason.is_some() {
                        continue;
                    }
                    let Some(detail) = snapshot.pr_details.get(&dm.pr_key) else {
                        dm.frozen_reason = Some("Pull request is no longer available.".to_owned());
                        continue;
                    };
                    let Some(item) = snapshot.board.items.iter().find(|i| i.key == dm.pr_key)
                    else {
                        dm.frozen_reason = Some("Pull request is no longer available.".to_owned());
                        continue;
                    };
                    let pr = &detail.pull_request;
                    match pr.state {
                        PrLifecycleState::Merged => {
                            dm.frozen_reason = Some("Pull request is already merged.".to_owned());
                            continue;
                        }
                        PrLifecycleState::Closed => {
                            dm.frozen_reason =
                                Some("Pull request is closed. Nothing merged.".to_owned());
                            continue;
                        }
                        PrLifecycleState::Draft => {
                            dm.frozen_reason =
                                Some("Pull request is a draft. Nothing merged.".to_owned());
                            continue;
                        }
                        PrLifecycleState::Open => {}
                    }
                    if pr.head_sha != dm.head_sha {
                        dm.latest_sha = Some(clean_single_line(&pr.head_sha));
                        dm.frozen_reason = Some("New commit pushed. Nothing merged.".to_owned());
                        continue;
                    }
                    if pr.base_branch != dm.base_branch {
                        dm.frozen_reason =
                            Some("Target branch changed. Nothing merged.".to_owned());
                        continue;
                    }
                    if pr.merge_queue_enabled != dm.merge_queue {
                        dm.frozen_reason = Some(
                            "Merge queue settings changed. Close and reopen to review.".to_owned(),
                        );
                        continue;
                    }
                    let maintainer_repos = snapshot.config.maintainer_repos();
                    if !can_direct_merge(
                        item,
                        Some(detail),
                        &maintainer_repos,
                        snapshot.captured_at,
                    ) {
                        dm.frozen_reason = Some(
                            "Pull request is no longer ready to merge. Nothing merged.".to_owned(),
                        );
                        continue;
                    }
                    if !dm.merge_queue
                        && let Some(allowed) = pr.repo_merge_methods
                    {
                        let next_allowed = allowed.allowed_methods();
                        if dm.allowed_methods != next_allowed {
                            dm.allowed_methods = next_allowed;
                            dm.seen_end = false;
                            frame.scroll = 0;
                            frame.next_page = None;
                            frame.prev_page = None;
                        }
                        if dm.method.is_some_and(|m| !allowed.allows(m)) {
                            dm.frozen_reason =
                                Some("Selected merge method is no longer allowed.".to_owned());
                        } else if dm.method.is_none() {
                            dm.method = allowed.preferred_method();
                        }
                    }
                }
                ModalKind::Picker(_)
                | ModalKind::Help(_)
                | ModalKind::PhoneMenu
                | ModalKind::Week(_) => {}
            }
        }
    }

    /// Shows a transient 3,000 ms feedback banner message, restarting the timer even on repeats.
    pub fn show_feedback(&mut self, message: impl AsRef<str>, now: Instant) {
        self.feedback.show(message, now);
        self.dirty = true;
    }

    /// Returns the next active one-shot deadline (`feedback`, `motion`, or 2 s `Quit` flush), or
    /// `None` when completely idle (guaranteeing 0 idle wakeups and 0 idle redraws).
    pub fn next_timer_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for candidate in [
            self.feedback.next_deadline(),
            self.motion.next_deadline(),
            self.in_flight.quit_deadline(),
        ]
        .into_iter()
        .flatten()
        {
            earliest = Some(earliest.map_or(candidate, |prev| prev.min(candidate)));
        }
        earliest
    }

    /// Expires active motion highlights, feedback banners, and 2 s Quit flush timeouts at `now`.
    /// Sets `dirty = true` strictly when visible state changed.
    pub fn expire_timers(&mut self, now: Instant) {
        let mut changed = false;
        changed |= self.motion.expire(now);
        changed |= self.feedback.expire(now);
        if self.in_flight.check_quit_timeout(now) {
            // Keep UI open with exact warning and NEVER resend automatically!
            self.should_quit = false;
            self.feedback
                .show("Decision not confirmed. Check the session.", now);
            changed = true;
        }
        if changed {
            self.dirty = true;
        }
    }

    /// Renders one frame using [`render_dashboard_with_state`] at the current Tokio instant.
    pub fn render(&mut self, frame: &mut Frame<'_>, snapshot: &DashboardSnapshot) -> BoardLayout {
        self.render_at(frame, snapshot, Instant::now()).board
    }

    /// Renders one full interactive frame at explicit monotonic instant `now`, updating `hit_map`,
    /// `pointer` stability tracking, `motion` rendered PRs, modal scroll/end-seen flags, and
    /// verified-host `OSC 8` links.
    #[allow(clippy::too_many_lines)]
    pub fn render_at(
        &mut self,
        frame: &mut Frame<'_>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> InteractiveRenderResult {
        let area = frame.area();
        self.reset_incomplete_scroll_gates_on_reflow(area);
        let highlighted = self.motion.active_keys(now);
        let feedback_msg = self.feedback.current(now).map(str::to_owned);
        let picker_ov = self.picker_override.as_ref().map(|(k, p)| (k, *p));
        let applied_f = (!self.applied_filter.is_empty()).then_some(&self.applied_filter);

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
        let overlay = OverlayContext {
            applied_filter: applied_f,
            picker_override: picker_ov,
            highlighted_prs: (!highlighted.is_empty()).then_some(&highlighted),
            feedback_message: feedback_msg.as_deref(),
            modal_stack: &self.modal_stack,
            in_flight: Some(&self.in_flight),
            osc8_hyperlinks: self.osc8_hyperlinks,
        };
        let res = render_dashboard_with_state(frame, snapshot, &ctx, &overlay, &mut self.hit_map);
        let layout = res.board;

        self.last_breakpoint = layout.breakpoint;
        self.last_layout = layout;
        self.last_area = area;
        self.last_osc8_links.clone_from(&res.osc8_links);
        self.last_cursor = res.cursor;
        self.auto_banner_fully_visible = res.auto_banner_fully_visible;

        let list_rendered = layout.breakpoint != LayoutBreakpoint::TooSmall
            && (layout.breakpoint != LayoutBreakpoint::Narrow
                || (self.phone_surface == PhoneSurface::List && self.modal_stack.is_empty()));
        let details_rendered = layout.breakpoint != LayoutBreakpoint::TooSmall
            && (layout.breakpoint != LayoutBreakpoint::Narrow
                || (self.phone_surface != PhoneSurface::List && self.modal_stack.is_empty()));
        if list_rendered {
            self.list_scroll = layout.scroll.list_scroll;
            self.max_list_scroll = layout.scroll.max_list_scroll;
            self.list_page_step = layout.scroll.list_page_step.max(1);
            self.list_bounds_valid = true;
            self.motion.record_rendered_prs(&res.rendered_list_prs);
        } else {
            let _ = self.motion.clear_hidden();
        }
        if details_rendered {
            self.details_scroll = layout.scroll.details_scroll;
            self.max_details_scroll = layout.scroll.max_details_scroll;
            self.details_page_step = layout.scroll.details_page_step.max(1);
            self.details_next_page = layout.scroll.details_next_page;
            self.details_prev_page = layout.scroll.details_prev_page;
            self.details_bounds_valid = true;
        }

        if let (Some(ms), Some(top)) = (res.modal_scroll, self.modal_stack.last_mut()) {
            top.scroll = ms.scroll;
            top.max_scroll = ms.max_scroll;
            top.page_step = ms.page_step.max(1);
            top.next_page = ms.next_page;
            top.prev_page = ms.prev_page;
            match &mut top.kind {
                ModalKind::GoAhead(ga) => {
                    if ms.reached_end && ga.verification.can_confirm() && ga.frozen.is_none() {
                        ga.seen_end = true;
                    }
                }
                ModalKind::DirectMerge(dm) => {
                    if ms.reached_end && dm.frozen_reason.is_none() {
                        dm.seen_end = true;
                    }
                }
                ModalKind::Notices(nt)
                    if ms.auto_scopes_reached_end
                        && nt.seen_exposure_id.is_some()
                        && nt.seen_exposure_id
                            == snapshot
                                .config
                                .auto_exposure
                                .as_ref()
                                .map(|e| e.exposure_id) =>
                {
                    nt.seen_auto_scopes_end = true;
                }
                ModalKind::Search(sr) => {
                    sr.reveal_preview = false;
                }
                _ => {}
            }
        }

        let surf = SurfaceSignature {
            phone_surface: self.phone_surface,
            active_team_index: self.active_team_index,
            modal_depth: self.modal_stack.len(),
            top_modal_tag: self.modal_stack.last().map_or(0, |m| m.kind.surface_tag()),
            notices_height: layout.notices.height,
        };
        self.pointer
            .record_rendered_hit_map(&self.hit_map, surf, now);

        res
    }

    /// Handles one Crossterm [`Event`] at the current Tokio instant.
    pub fn handle_event(
        &mut self,
        event: &Event,
        snapshot: &DashboardSnapshot,
    ) -> Option<PendingEffect> {
        self.handle_event_at(event, snapshot, Instant::now())
    }

    /// Handles one Crossterm [`Event`] at explicit monotonic instant `now`, mutating local state
    /// and marking `dirty` ONLY when visible state actually changes.
    pub fn handle_event_at(
        &mut self,
        event: &Event,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        if self.reply_filter.should_drop(event, now) {
            return None;
        }
        match event {
            Event::Resize(w, h) => {
                // Retain modal stack and drafts verbatim; discard active pointer capture and
                // restart incomplete scroll-gated progress if wrapping changes across reflow!
                self.pointer.cancel_capture();
                self.reset_incomplete_scroll_gates_on_reflow(Rect::new(0, 0, *w, *h));
                self.dirty = true;
                None
            }
            Event::FocusGained => Some(PendingEffect::Dispatch(UserAction::SetFocused {
                focused: true,
            })),
            Event::FocusLost => Some(PendingEffect::Dispatch(UserAction::SetFocused {
                focused: false,
            })),
            Event::Key(key_event) => self.handle_key_event_at(*key_event, snapshot, now),
            Event::Mouse(mouse_event) => self.handle_mouse_event_at(*mouse_event, snapshot, now),
            Event::Paste(raw) => {
                self.handle_paste(raw, snapshot);
                None
            }
        }
    }

    /// Handles bracketed paste strictly as sanitized plain text data inside Editor or Search only.
    fn handle_paste(&mut self, raw: &str, snapshot: &DashboardSnapshot) {
        if self.last_breakpoint == LayoutBreakpoint::TooSmall {
            return;
        }
        let Some(top) = self.modal_stack.last_mut() else {
            return;
        };
        match &mut top.kind {
            ModalKind::Question(q) => {
                if !q.is_frozen()
                    && let Some(ed) = &mut q.editor
                    && ed.insert_sanitized(raw)
                {
                    self.dirty = true;
                }
            }
            ModalKind::NotYet(ny) => {
                if ny.frozen_reason.is_none()
                    && let Some(ed) = &mut ny.editor
                    && ed.insert_sanitized(raw)
                {
                    self.dirty = true;
                }
            }
            ModalKind::Search(sr) => {
                if sr.editor.insert_sanitized(raw) {
                    let filter = FindFilter::parse(sr.editor.text());
                    let (matches, _) = visible_board_items_filtered(
                        snapshot,
                        self.active_team_index,
                        true,
                        Some(&filter),
                    );
                    sr.preview_selected_pr = matches.first().map(|m| m.key.clone());
                    top.scroll = 0;
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    /// Handles one pointer/mouse event through press-release capture, drag/scroll cancellation,
    /// 500 ms stability guard, and 500 ms cross-layer double-tap guard.
    pub fn handle_mouse_event_at(
        &mut self,
        mouse: MouseEvent,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        if self.last_breakpoint == LayoutBreakpoint::TooSmall {
            self.pointer.cancel_capture();
            return None;
        }

        let (col, row) = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.pointer.on_press(col, row, &self.hit_map, now);
                None
            }
            MouseEventKind::Drag(_) => {
                self.pointer.on_drag(col, row, &self.hit_map);
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                match self
                    .pointer
                    .on_release(col, row, &self.hit_map, now, self.tap_only_host)
                {
                    PointerActivation::Activate { target, rect } => {
                        self.activate_hit_target(target, rect, snapshot, now)
                    }
                    PointerActivation::BlockedLayoutChanged => {
                        self.show_feedback("Layout changed. Tap again.", now);
                        None
                    }
                    PointerActivation::Ignored => None,
                }
            }
            MouseEventKind::ScrollUp => {
                self.pointer.cancel_capture();
                self.handle_wheel_scroll(col, row, -WHEEL_SCROLL_LINES.cast_signed());
                None
            }
            MouseEventKind::ScrollDown => {
                self.pointer.cancel_capture();
                self.handle_wheel_scroll(col, row, WHEEL_SCROLL_LINES.cast_signed());
                None
            }
            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => {
                self.pointer.cancel_capture();
                None
            }
            _ => None,
        }
    }

    /// Handles a normalized single-tap activation for tap-only terminal hosts.
    pub fn handle_single_tap_at(
        &mut self,
        col: u16,
        row: u16,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        if self.last_breakpoint == LayoutBreakpoint::TooSmall {
            return None;
        }
        match self.pointer.on_single_tap(col, row, &self.hit_map, now) {
            PointerActivation::Activate { target, rect } => {
                self.activate_hit_target(target, rect, snapshot, now)
            }
            PointerActivation::BlockedLayoutChanged => {
                self.show_feedback("Layout changed. Tap again.", now);
                None
            }
            PointerActivation::Ignored => None,
        }
    }

    fn handle_wheel_scroll(&mut self, col: u16, row: u16, delta: isize) {
        if let Some(top) = self.modal_stack.last_mut() {
            if let ModalKind::Search(sr) = &mut top.kind {
                sr.reveal_preview = false;
            }
            if top.scroll_by(delta) {
                self.dirty = true;
            }
            return;
        }
        if self.last_breakpoint == LayoutBreakpoint::Narrow {
            match self.phone_surface {
                PhoneSurface::List => self.scroll_list_by(delta),
                PhoneSurface::Details | PhoneSurface::History => self.scroll_details_by(delta),
            }
            return;
        }
        if rect_contains(self.last_layout.details, col, row) {
            self.scroll_details_by(delta);
        } else if rect_contains(self.last_layout.list, col, row) {
            self.scroll_list_by(delta);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn activate_hit_target(
        &mut self,
        target: HitTarget,
        rect: Rect,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        match target {
            HitTarget::Notice { .. } => {
                if !matches!(
                    self.modal_stack.last().map(|m| &m.kind),
                    Some(ModalKind::Notices(_))
                ) {
                    self.open_notices(snapshot, None);
                }
                None
            }
            HitTarget::FeedbackBanner => {
                let full_fb = self.feedback.current(now).map(str::to_owned);
                self.open_notices(snapshot, full_fb);
                None
            }
            HitTarget::TeamTab { index } => {
                self.jump_team(index, snapshot, now);
                None
            }
            HitTarget::TeamTabPrev => {
                self.cycle_team(-1, snapshot, now);
                None
            }
            HitTarget::TeamTabNext => {
                self.cycle_team(1, snapshot, now);
                None
            }
            HitTarget::PrRow { pr_key } => {
                self.select_pr_key(&pr_key, snapshot);
                // Desktop click selects without launching; phone tap opens Details!
                if self.last_breakpoint == LayoutBreakpoint::Narrow {
                    self.phone_surface = PhoneSurface::Details;
                    self.reset_details_scroll();
                }
                self.dirty = true;
                None
            }
            HitTarget::ToggleDoneToday => {
                self.toggle_done_today(snapshot, now);
                None
            }
            HitTarget::FocusDetails => {
                self.focused_pane = FocusedPane::Details;
                self.dirty = true;
                None
            }
            HitTarget::FilterClear => {
                self.clear_applied_filter(snapshot, now);
                None
            }
            HitTarget::DetailsAction { pr_key, action } => {
                self.select_pr_key(&pr_key, snapshot);
                match action {
                    DetailsActionKind::GoAhead { .. } => {
                        self.open_go_ahead_for_selected(snapshot, now);
                        None
                    }
                    DetailsActionKind::NotYet { .. } => {
                        self.open_not_yet_for_selected(snapshot, now);
                        None
                    }
                    DetailsActionKind::AnswerQuestion { .. } => {
                        self.open_question_for_selected(snapshot, now);
                        None
                    }
                    DetailsActionKind::OpenAgent { session_id } => {
                        Some(PendingEffect::AttachSession(SessionTarget {
                            session_id,
                            pr_key,
                        }))
                    }
                    DetailsActionKind::OpenBrowser => {
                        Some(PendingEffect::Dispatch(UserAction::OpenBrowser { pr_key }))
                    }
                    DetailsActionKind::StopSession { .. } => {
                        self.open_stop_for_selected(snapshot, now);
                        None
                    }
                    DetailsActionKind::StartWorkflow { workflow, finish } => {
                        self.dispatch_start_workflow(&pr_key, workflow, Some(finish), snapshot, now)
                    }
                    DetailsActionKind::PickAgent => {
                        self.open_picker_for_selected(Some(rect), snapshot, now);
                        None
                    }
                    DetailsActionKind::DirectMerge => {
                        self.open_direct_merge_for_selected(snapshot, now)
                    }
                }
            }
            HitTarget::FooterAction { action } => {
                if action == KeyAction::Help
                    && matches!(
                        self.modal_stack.last().map(|m| &m.kind),
                        Some(ModalKind::Week(_))
                    )
                {
                    self.open_help("week");
                    None
                } else {
                    self.execute_board_action(action, None, Some(rect), snapshot, now)
                }
            }
            HitTarget::PhoneBack => self.handle_board_back(snapshot, now),
            HitTarget::PhoneHistory => {
                if self.selected_pr.is_some() {
                    self.phone_surface = PhoneSurface::History;
                    self.reset_details_scroll();
                    self.dirty = true;
                }
                None
            }
            HitTarget::PhonePageUp => {
                self.page_active_surface(false, snapshot);
                None
            }
            HitTarget::PhonePageDown => {
                self.page_active_surface(true, snapshot);
                None
            }
            HitTarget::PhoneFind => {
                self.open_search(snapshot);
                None
            }
            HitTarget::PhoneMenu => {
                self.push_modal(ModalKind::PhoneMenu);
                None
            }
            HitTarget::ModalBack => {
                self.handle_modal_back(snapshot, now);
                None
            }
            HitTarget::ModalPageUp => {
                self.page_top_modal(false);
                None
            }
            HitTarget::ModalPageDown => {
                self.page_top_modal(true);
                None
            }
            HitTarget::ModalOption { index } => self.handle_modal_option(index, snapshot, now),
            HitTarget::ModalReply | HitTarget::ModalEditorField => {
                self.open_modal_editor();
                None
            }
            HitTarget::ModalDelegate => self.handle_question_delegate(now),
            HitTarget::ModalOpenAgent { session_id, pr_key } => {
                Some(PendingEffect::AttachSession(SessionTarget {
                    session_id,
                    pr_key,
                }))
            }
            HitTarget::ModalSend => self.submit_modal_editor(now),
            HitTarget::ModalConfirmGoAhead {
                hold_id,
                revision,
                session_id,
                pr_key,
                head_sha,
            } => self.confirm_go_ahead_exact(hold_id, revision, session_id, pr_key, head_sha, now),
            HitTarget::ModalConfirmDirectMerge {
                pr_key,
                head_sha,
                base_branch,
                method,
            } => self.confirm_direct_merge_exact(
                pr_key,
                head_sha,
                base_branch,
                method,
                snapshot,
                now,
            ),
            HitTarget::ModalSelectMergeMethod { method } => {
                self.select_direct_merge_method(method);
                None
            }
            HitTarget::ModalMergeFallbackDefend { pr_key } => {
                self.fallback_defend_from_direct_merge(&pr_key, snapshot, now)
            }
            HitTarget::ModalConfirmStop { session_id, pr_key } => {
                self.confirm_stop_exact(session_id, pr_key, now)
            }
            HitTarget::PickerReset => {
                self.reset_picker_override(now);
                None
            }
            HitTarget::SearchApply => {
                self.apply_search_modal(snapshot, now);
                None
            }
            HitTarget::SearchClear => {
                self.clear_search_modal(snapshot);
                None
            }
            HitTarget::SearchPreviewRow { pr_key } => {
                if let Some(ModalFrame {
                    kind: ModalKind::Search(sr),
                    ..
                }) = self.modal_stack.last_mut()
                {
                    sr.preview_selected_pr = Some(pr_key);
                    self.dirty = true;
                }
                None
            }
            HitTarget::NoticeAcknowledge { exposure_id } => {
                self.acknowledge_auto_in_notices(exposure_id, snapshot, now)
            }
            HitTarget::PhoneMenuItem { action } => {
                // Pop PhoneMenu before invoking the selected top-level tool/action.
                self.pop_modal(snapshot, now);
                match action {
                    PhoneMenuAction::Find => {
                        self.open_search(snapshot);
                        None
                    }
                    PhoneMenuAction::Week => {
                        self.push_modal(ModalKind::Week(WeekModalState));
                        Some(PendingEffect::Dispatch(UserAction::LoadWeek {
                            iso_week: None,
                        }))
                    }
                    PhoneMenuAction::Help => {
                        self.open_help("board");
                        None
                    }
                    PhoneMenuAction::Refresh => {
                        Some(PendingEffect::Dispatch(UserAction::Refresh {
                            force_pr: None,
                        }))
                    }
                    PhoneMenuAction::ToggleDoneToday => {
                        self.toggle_done_today(snapshot, now);
                        None
                    }
                    PhoneMenuAction::Notices => {
                        self.open_notices(snapshot, None);
                        None
                    }
                    PhoneMenuAction::Quit => {
                        self.request_quit(now);
                        None
                    }
                }
            }
            HitTarget::WeekOlder => Some(PendingEffect::Dispatch(UserAction::LoadWeek {
                iso_week: Some(shift_iso_week(&snapshot.week.iso_week, -1)),
            })),
            HitTarget::WeekNewer => Some(PendingEffect::Dispatch(UserAction::LoadWeek {
                iso_week: Some(shift_iso_week(&snapshot.week.iso_week, 1)),
            })),
            HitTarget::WeekWriteReport => {
                if matches!(
                    snapshot.report.status,
                    riposte_app::backend::ReportStatus::Writing
                ) {
                    self.show_feedback("Already writing this report.", now);
                    None
                } else {
                    Some(PendingEffect::Dispatch(UserAction::WriteReport {
                        iso_week: snapshot.week.iso_week.clone(),
                    }))
                }
            }
            HitTarget::WeekOpenReport => self.open_week_report_effect(snapshot, now),
        }
    }

    fn open_week_report_effect(
        &mut self,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let resolved_path = if snapshot.report.can_open {
            snapshot
                .report
                .local_path
                .clone()
                .or_else(|| snapshot.is_demo.then(std::path::PathBuf::new))
        } else {
            None
        };
        resolved_path.map_or_else(
            || {
                self.show_feedback("No saved report for this week.", now);
                None
            },
            |path| {
                Some(PendingEffect::Dispatch(UserAction::OpenReport {
                    iso_week: snapshot.week.iso_week.clone(),
                    path,
                }))
            },
        )
    }

    /// Handles one keyboard event at the current Tokio instant.
    pub fn handle_key_event(
        &mut self,
        key: KeyEvent,
        snapshot: &DashboardSnapshot,
    ) -> Option<PendingEffect> {
        self.handle_key_event_at(key, snapshot, Instant::now())
    }

    /// Handles one keyboard event at explicit monotonic instant `now`, enforcing active focus
    /// exclusivity, `snapshot.config.keymap`, repeat/release guards, and Escape priority.
    #[allow(clippy::too_many_lines)]
    pub fn handle_key_event_at(
        &mut self,
        key: KeyEvent,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        if key.kind == KeyEventKind::Release {
            return None;
        }

        // Ctrl-C always routes through graceful Quit (enforcing the 2 s decision flush window even
        // on a too-small terminal).
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, CtKeyCode::Char('c' | 'C'))
        {
            if key.kind != KeyEventKind::Repeat {
                self.request_quit(now);
            }
            return None;
        }

        // Too-small screen suspends all board and modal actions while keeping clean Quit accessible.
        if self.last_breakpoint == LayoutBreakpoint::TooSmall {
            if let Some(mapped) = map_crossterm_key(key)
                && key.kind != KeyEventKind::Repeat
                && snapshot
                    .config
                    .keymap
                    .action_for(FocusContext::Board, mapped)
                    == Some(KeyAction::Quit)
            {
                self.request_quit(now);
            }
            return None;
        }

        // Route strictly to the topmost active focus owner (modal/editor/search vs board).
        if !self.modal_stack.is_empty() {
            return self.handle_modal_key_event(key, snapshot, now);
        }

        let mapped = map_crossterm_key(key)?;
        let action = snapshot
            .config
            .keymap
            .action_for(FocusContext::Board, mapped)?;

        // Ignore key repeat for decisions, confirmations, workflow starts, and quit!
        if key.kind == KeyEventKind::Repeat && !is_repeatable_navigation(action) {
            return None;
        }

        self.execute_board_action(action, Some(mapped), None, snapshot, now)
    }

    #[allow(clippy::too_many_lines)]
    fn handle_modal_key_event(
        &mut self,
        key: KeyEvent,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let keymap = &snapshot.config.keymap;
        let top_is_editor = matches!(
            self.modal_stack.last().map(|m| &m.kind),
            Some(
                ModalKind::Question(QuestionModalState {
                    editor: Some(_),
                    ..
                }) | ModalKind::NotYet(NotYetModalState {
                    editor: Some(_),
                    ..
                })
            )
        );
        if top_is_editor {
            return self.handle_editor_key_event(key, keymap, now);
        }

        let top_is_search = matches!(
            self.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::Search(_))
        );
        if top_is_search {
            return self.handle_search_key_event(key, snapshot, now);
        }

        let mapped = map_crossterm_key(key)?;
        let is_repeat = key.kind == KeyEventKind::Repeat;

        let kind_tag = self.modal_stack.last().map_or(0, |m| m.kind.surface_tag());

        match kind_tag {
            1 => {
                // Question (not editing).
                let is_prompt_only = matches!(
                    self.modal_stack.last().map(|m| &m.kind),
                    Some(ModalKind::Question(q)) if q.is_terminal_prompt_only()
                );
                if is_prompt_only {
                    if keymap.action_for(FocusContext::Question, mapped) == Some(KeyAction::Back) {
                        self.pop_modal(snapshot, now);
                        return None;
                    }
                    if !is_repeat
                        && keymap.action_for(FocusContext::Board, mapped) == Some(KeyAction::Agent)
                        && let Some(ModalFrame {
                            kind: ModalKind::Question(q),
                            ..
                        }) = self.modal_stack.last()
                    {
                        return Some(PendingEffect::AttachSession(SessionTarget {
                            session_id: q.session_id.clone(),
                            pr_key: q.pr_key.clone(),
                        }));
                    }
                    return None;
                }

                let action = keymap.action_for(FocusContext::Question, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    KeyAction::Option1 => self.handle_modal_option(0, snapshot, now),
                    KeyAction::Option2 => self.handle_modal_option(1, snapshot, now),
                    KeyAction::Option3 => self.handle_modal_option(2, snapshot, now),
                    KeyAction::Option4 => self.handle_modal_option(3, snapshot, now),
                    KeyAction::Reply => {
                        self.open_modal_editor();
                        None
                    }
                    KeyAction::Delegate => self.handle_question_delegate(now),
                    _ => None,
                }
            }
            2 => {
                // GoAhead confirmation (`Enter` is STRICTLY INERT!).
                let action = keymap.action_for(FocusContext::GoAhead, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    KeyAction::Confirm => self.confirm_top_go_ahead(now),
                    _ => None,
                }
            }
            14 => {
                // DirectMerge confirmation (`Enter` is STRICTLY INERT!).
                if let Some(action) = keymap.action_for(FocusContext::GoAhead, mapped) {
                    if is_repeat && !is_repeatable_navigation(action) {
                        return None;
                    }
                    return match action {
                        KeyAction::Back => {
                            self.pop_modal(snapshot, now);
                            None
                        }
                        KeyAction::ScrollUp => {
                            self.scroll_top_modal(-1);
                            None
                        }
                        KeyAction::ScrollDown => {
                            self.scroll_top_modal(1);
                            None
                        }
                        KeyAction::PageUp => {
                            self.page_top_modal(false);
                            None
                        }
                        KeyAction::PageDown => {
                            self.page_top_modal(true);
                            None
                        }
                        KeyAction::Confirm => self.confirm_top_direct_merge(snapshot, now),
                        _ => None,
                    };
                }
                if is_repeat {
                    return None;
                }
                if let Some(ModalFrame {
                    kind: ModalKind::DirectMerge(dm),
                    ..
                }) = self.modal_stack.last().cloned()
                {
                    if dm.frozen_reason.is_none()
                        && !dm.merge_queue
                        && let Some(opt_action) = keymap.action_for(FocusContext::Picker, mapped)
                    {
                        let idx = match opt_action {
                            KeyAction::Option1 => Some(0),
                            KeyAction::Option2 => Some(1),
                            KeyAction::Option3 => Some(2),
                            _ => None,
                        };
                        if let Some(method) = idx.and_then(|i| dm.allowed_methods.get(i).copied()) {
                            self.select_direct_merge_method(method);
                            return None;
                        }
                    }
                    if dm.error_fallback.is_some()
                        && let Some(wf) =
                            crate::dialogs::direct_merge_fallback_workflow(snapshot, &dm.pr_key)
                        && crate::dialogs::direct_merge_fallback_key(keymap, wf) == Some(mapped)
                    {
                        return self.fallback_defend_from_direct_merge(&dm.pr_key, snapshot, now);
                    }
                }
                None
            }
            3 => {
                // NotYet (not editing; `Enter` is STRICTLY INERT!).
                let action = keymap.action_for(FocusContext::NotYet, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    KeyAction::Option1 => self.handle_modal_option(0, snapshot, now),
                    KeyAction::Option2 => self.handle_modal_option(1, snapshot, now),
                    KeyAction::Option3 => self.handle_modal_option(2, snapshot, now),
                    KeyAction::Note => {
                        self.open_modal_editor();
                        None
                    }
                    _ => None,
                }
            }
            4 => {
                // Agent Picker (`Enter` is STRICTLY INERT!).
                let action = keymap.action_for(FocusContext::Picker, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    KeyAction::Option1 => self.handle_modal_option(0, snapshot, now),
                    KeyAction::Option2 => self.handle_modal_option(1, snapshot, now),
                    KeyAction::Option3 => self.handle_modal_option(2, snapshot, now),
                    KeyAction::Option4 => self.handle_modal_option(3, snapshot, now),
                    KeyAction::ResetAgent => {
                        self.reset_picker_override(now);
                        None
                    }
                    _ => None,
                }
            }
            6 | 9 => {
                // Help or PhoneMenu (Dialog context).
                let action = keymap.action_for(FocusContext::Dialog, mapped)?;
                match action {
                    KeyAction::Back => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    _ => None,
                }
            }
            7 => {
                // Stop confirmation (`Enter` is STRICTLY INERT!).
                let action = keymap.action_for(FocusContext::Stop, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    KeyAction::ConfirmStop => self.confirm_top_stop(now),
                    _ => None,
                }
            }
            8 => {
                // Notices sheet (`AutoNotice` context).
                let action = keymap.action_for(FocusContext::AutoNotice, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back => {
                        // Back closes Notices WITHOUT acknowledging!
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    KeyAction::Acknowledge => {
                        snapshot.config.auto_exposure.as_ref().and_then(|exp| {
                            self.acknowledge_auto_in_notices(exp.exposure_id, snapshot, now)
                        })
                    }
                    _ => None,
                }
            }
            10 => {
                // Week surface (`Week` context).
                let action = keymap.action_for(FocusContext::Week, mapped)?;
                if is_repeat && !is_repeatable_navigation(action) {
                    return None;
                }
                match action {
                    KeyAction::Back | KeyAction::Week => {
                        self.pop_modal(snapshot, now);
                        None
                    }
                    KeyAction::Help => {
                        self.open_help("week");
                        None
                    }
                    KeyAction::Notices => {
                        self.open_notices(snapshot, None);
                        None
                    }
                    KeyAction::Quit => {
                        self.request_quit(now);
                        None
                    }
                    KeyAction::PreviousWeek => {
                        Some(PendingEffect::Dispatch(UserAction::LoadWeek {
                            iso_week: Some(shift_iso_week(&snapshot.week.iso_week, -1)),
                        }))
                    }
                    KeyAction::NextWeek => Some(PendingEffect::Dispatch(UserAction::LoadWeek {
                        iso_week: Some(shift_iso_week(&snapshot.week.iso_week, 1)),
                    })),
                    KeyAction::WriteReport => {
                        if matches!(
                            snapshot.report.status,
                            riposte_app::backend::ReportStatus::Writing
                        ) {
                            self.show_feedback("Already writing this report.", now);
                            None
                        } else {
                            Some(PendingEffect::Dispatch(UserAction::WriteReport {
                                iso_week: snapshot.week.iso_week.clone(),
                            }))
                        }
                    }
                    KeyAction::OpenReport => self.open_week_report_effect(snapshot, now),
                    KeyAction::ScrollUp => {
                        self.scroll_top_modal(-1);
                        None
                    }
                    KeyAction::ScrollDown => {
                        self.scroll_top_modal(1);
                        None
                    }
                    KeyAction::PageUp => {
                        self.page_top_modal(false);
                        None
                    }
                    KeyAction::PageDown => {
                        self.page_top_modal(true);
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn handle_editor_key_event(
        &mut self,
        key: KeyEvent,
        keymap: &riposte_app::config::Keymap,
        now: Instant,
    ) -> Option<PendingEffect> {
        if let Some(mapped) = map_crossterm_key(key)
            && let Some(action) = keymap.action_for(FocusContext::Editor, mapped)
        {
            match action {
                KeyAction::Back => {
                    // Cancel ONLY the innermost editor, revealing its parent modal!
                    if let Some(top) = self.modal_stack.last_mut() {
                        match &mut top.kind {
                            ModalKind::Question(q) => q.editor = None,
                            ModalKind::NotYet(ny) => ny.editor = None,
                            _ => {}
                        }
                        self.dirty = true;
                    }
                    return None;
                }
                KeyAction::Send => {
                    if key.kind == KeyEventKind::Repeat {
                        return None;
                    }
                    return self.submit_modal_editor(now);
                }
                KeyAction::PageUp => {
                    self.page_top_modal(false);
                    return None;
                }
                KeyAction::PageDown => {
                    self.page_top_modal(true);
                    return None;
                }
                _ => {}
            }
        }

        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return None;
        }

        let top = self.modal_stack.last_mut()?;
        let (is_frozen, editor) = match &mut top.kind {
            ModalKind::Question(q) => (q.is_frozen(), q.editor.as_mut()),
            ModalKind::NotYet(ny) => (ny.frozen_reason.is_some(), ny.editor.as_mut()),
            _ => (true, None),
        };
        if is_frozen {
            return None;
        }
        let ed = editor?;
        let changed = match key.code {
            CtKeyCode::Backspace => ed.backspace(),
            CtKeyCode::Char(c) => ed.push_char(c),
            _ => false,
        };
        if changed {
            self.dirty = true;
        }
        None
    }

    fn handle_search_key_event(
        &mut self,
        key: KeyEvent,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let keymap = &snapshot.config.keymap;
        if let Some(mapped) = map_crossterm_key(key)
            && let Some(action) = keymap.action_for(FocusContext::Search, mapped)
        {
            match action {
                KeyAction::Back => {
                    self.cancel_search_modal(snapshot, now);
                    return None;
                }
                KeyAction::ApplyFilter => {
                    if key.kind == KeyEventKind::Repeat {
                        return None;
                    }
                    self.apply_search_modal(snapshot, now);
                    return None;
                }
                KeyAction::PreviousResult => {
                    self.move_search_preview(-1, snapshot);
                    return None;
                }
                KeyAction::NextResult => {
                    self.move_search_preview(1, snapshot);
                    return None;
                }
                KeyAction::PageUp => {
                    self.page_top_modal(false);
                    return None;
                }
                KeyAction::PageDown => {
                    self.page_top_modal(true);
                    return None;
                }
                _ => {}
            }
        }

        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return None;
        }

        let changed = if let Some(ModalFrame {
            kind: ModalKind::Search(sr),
            scroll,
            ..
        }) = self.modal_stack.last_mut()
        {
            let edited = match key.code {
                CtKeyCode::Backspace => sr.editor.backspace(),
                CtKeyCode::Char(c) => sr.editor.push_char(c),
                _ => false,
            };
            if edited {
                let filter = FindFilter::parse(sr.editor.text());
                let (matches, _) = visible_board_items_filtered(
                    snapshot,
                    self.active_team_index,
                    true,
                    Some(&filter),
                );
                if sr
                    .preview_selected_pr
                    .as_ref()
                    .is_none_or(|k| !matches.iter().any(|m| &m.key == k))
                {
                    sr.preview_selected_pr = matches.first().map(|m| m.key.clone());
                }
                *scroll = 0;
            }
            edited
        } else {
            false
        };
        if changed {
            self.dirty = true;
        }
        None
    }

    #[allow(clippy::too_many_lines)]
    fn execute_board_action(
        &mut self,
        action: KeyAction,
        raw_key: Option<KeyCode>,
        trigger_rect: Option<Rect>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        match action {
            KeyAction::Quit => {
                self.request_quit(now);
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
                self.cycle_team(-1, snapshot, now);
                None
            }
            KeyAction::NextTeam => {
                self.cycle_team(1, snapshot, now);
                None
            }
            KeyAction::Team0 => {
                self.jump_team(0, snapshot, now);
                None
            }
            KeyAction::Team1 => {
                self.jump_team(1, snapshot, now);
                None
            }
            KeyAction::Team2 => {
                self.jump_team(2, snapshot, now);
                None
            }
            KeyAction::Team3 => {
                self.jump_team(3, snapshot, now);
                None
            }
            KeyAction::Team4 => {
                self.jump_team(4, snapshot, now);
                None
            }
            KeyAction::Team5 => {
                self.jump_team(5, snapshot, now);
                None
            }
            KeyAction::Team6 => {
                self.jump_team(6, snapshot, now);
                None
            }
            KeyAction::Team7 => {
                self.jump_team(7, snapshot, now);
                None
            }
            KeyAction::Team8 => {
                self.jump_team(8, snapshot, now);
                None
            }
            KeyAction::Team9 => {
                self.jump_team(9, snapshot, now);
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
            KeyAction::Main => self.execute_main_context_action(snapshot, now),
            KeyAction::Start => self.execute_start_key(raw_key, FinishMode::Hold, snapshot, now),
            KeyAction::StartAuto => {
                self.execute_start_key(raw_key, FinishMode::Auto, snapshot, now)
            }
            KeyAction::Fleche => self.execute_fleche_key(FinishMode::Hold, snapshot, now),
            KeyAction::FlecheAuto => self.execute_fleche_key(FinishMode::Auto, snapshot, now),
            KeyAction::GoAhead => {
                self.open_go_ahead_for_selected(snapshot, now);
                None
            }
            KeyAction::Merge => self.open_direct_merge_for_selected(snapshot, now),
            KeyAction::NotYet => {
                self.open_not_yet_for_selected(snapshot, now);
                None
            }
            KeyAction::Stop => {
                self.open_stop_for_selected(snapshot, now);
                None
            }
            KeyAction::PickAgent => {
                self.open_picker_for_selected(trigger_rect, snapshot, now);
                None
            }
            KeyAction::Agent => self.selected_attach_target(snapshot).map_or_else(
                || {
                    self.show_feedback("No active agent session on this PR.", now);
                    None
                },
                |target| Some(PendingEffect::AttachSession(target)),
            ),
            KeyAction::Browser => self.selected_pr.clone().map_or_else(
                || {
                    self.show_feedback("No pull request selected.", now);
                    None
                },
                |pr_key| Some(PendingEffect::Dispatch(UserAction::OpenBrowser { pr_key })),
            ),
            KeyAction::Find => {
                self.open_search(snapshot);
                None
            }
            KeyAction::More => {
                self.toggle_done_today(snapshot, now);
                None
            }
            KeyAction::Refresh => Some(PendingEffect::Dispatch(UserAction::Refresh {
                force_pr: None,
            })),
            KeyAction::Week => {
                self.push_modal(ModalKind::Week(WeekModalState));
                Some(PendingEffect::Dispatch(UserAction::LoadWeek {
                    iso_week: None,
                }))
            }
            KeyAction::Notices => {
                self.open_notices(snapshot, None);
                None
            }
            KeyAction::Help => {
                self.open_help("board");
                None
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
            KeyAction::Back => self.handle_board_back(snapshot, now),
            _ => None,
        }
    }

    /// Resolves `Enter` (`KeyAction::Main`) per `docs/design.md#default-keymap`:
    /// Phone List -> Details; otherwise in strict order:
    /// 1. Pending question -> Question modal
    /// 2. Terminal prompt or stopped session -> focus/attach session (or prompt modal if unattachable)
    /// 3. Active hold or merged PR -> inspect in Details (read-only; NEVER opens Go ahead!)
    /// 4. Active session -> focus/attach session
    /// 5. Otherwise -> launch applicable workflow with displayed effective finish (flèche for bots).
    fn execute_main_context_action(
        &mut self,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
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

        let pr_key = self.selected_pr.clone()?;
        let item = snapshot.board.items.iter().find(|it| it.key == pr_key)?;
        let detail = snapshot.pr_details.get(&pr_key);

        if let Some(d) = detail {
            // 1. Open pending question -> Question modal directly.
            if d.open_question
                .as_ref()
                .is_some_and(riposte_core::agent::QuestionRecord::is_open)
            {
                self.open_question_for_selected(snapshot, now);
                return None;
            }
            // 2. Terminal permission/sign-in prompt or stopped session -> attach session if
            //    attachable, otherwise inspect recovery options (never silently spawn replacement).
            if let Some(sess) = &d.session
                && matches!(
                    sess.signal,
                    SessionSignal::PermissionRequired { .. }
                        | SessionSignal::SignInRequired { .. }
                        | SessionSignal::Stopped { .. }
                )
            {
                if sess.can_attach {
                    return Some(PendingEffect::AttachSession(SessionTarget {
                        session_id: sess.session.session_id.clone(),
                        pr_key,
                    }));
                }
                self.open_question_for_selected(snapshot, now);
                return None;
            }
            // 3. Active hold, merged PR, or direct-merge-ready idle PR -> inspect in Details
            //    (read-only; NEVER opens Go ahead / Merge or auto-launches Defend!).
            let maintainer_repos = snapshot.config.maintainer_repos();
            if d.open_hold.is_some()
                || item.group == AttentionGroup::DoneToday
                || can_direct_merge(item, Some(d), &maintainer_repos, snapshot.captured_at)
            {
                if self.last_breakpoint != LayoutBreakpoint::Narrow
                    && self.focused_pane != FocusedPane::Details
                {
                    self.focused_pane = FocusedPane::Details;
                    self.dirty = true;
                }
                return None;
            }
            // 4. Active / unconfirmed linked session -> attach if possible, else inspect Details
            //    (never silently spawn a duplicate session while uncertain!).
            if let Some(sess) = &d.session {
                if sess.can_attach {
                    return Some(PendingEffect::AttachSession(SessionTarget {
                        session_id: sess.session.session_id.clone(),
                        pr_key,
                    }));
                }
                if self.last_breakpoint != LayoutBreakpoint::Narrow
                    && self.focused_pane != FocusedPane::Details
                {
                    self.focused_pane = FocusedPane::Details;
                    self.dirty = true;
                }
                return None;
            }
            // 5. Open PR without session -> launch applicable workflow with displayed effective finish!
            if item.group != AttentionGroup::DoneToday
                && let Some(&workflow) = item.eligible_workflows.first()
            {
                return self.dispatch_start_workflow(
                    &pr_key,
                    workflow,
                    Some(d.next_launch.effective_finish),
                    snapshot,
                    now,
                );
            }
        }
        None
    }

    fn execute_start_key(
        &mut self,
        raw_key: Option<KeyCode>,
        finish: FinishMode,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No pull request selected.", now);
            return None;
        };
        let item = snapshot.board.items.iter().find(|it| it.key == pr_key)?;
        if item.group == AttentionGroup::DoneToday {
            self.show_feedback("This PR is already merged.", now);
            return None;
        }

        // Default letters (`a`/`d`, `A`/`D`) are role-specific; a single override uses the
        // applicable role (`docs/design.md#default-keymap`).
        let action = if finish == FinishMode::Hold {
            KeyAction::Start
        } else {
            KeyAction::StartAuto
        };
        let bound_keys = snapshot.config.keymap.keys_for(action);
        let is_default_dual = bound_keys.len() >= 2;

        let requested_wf = if is_default_dual {
            match raw_key {
                Some(k) if k == bound_keys[0] => {
                    if item.role == Role::Author {
                        self.show_feedback("Attack is for teammates' PRs.", now);
                        return None;
                    }
                    WorkflowKind::Attack
                }
                Some(k) if k == bound_keys[1] => {
                    if item.role != Role::Author {
                        self.show_feedback("Defend is for your own PRs.", now);
                        return None;
                    }
                    WorkflowKind::Defend
                }
                _ => {
                    let Some(wf) = item.eligible_workflows.first().copied() else {
                        self.show_feedback("No workflow available for this PR.", now);
                        return None;
                    };
                    wf
                }
            }
        } else {
            let Some(wf) = item.eligible_workflows.first().copied() else {
                self.show_feedback("No workflow available for this PR.", now);
                return None;
            };
            wf
        };

        self.dispatch_start_workflow(&pr_key, requested_wf, Some(finish), snapshot, now)
    }

    fn execute_fleche_key(
        &mut self,
        finish: FinishMode,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No pull request selected.", now);
            return None;
        };
        let item = snapshot.board.items.iter().find(|it| it.key == pr_key)?;
        if !item.eligible_workflows.contains(&WorkflowKind::Fleche) {
            self.show_feedback("Fl\u{00E8}che is for bot updates.", now);
            return None;
        }
        self.dispatch_start_workflow(&pr_key, WorkflowKind::Fleche, Some(finish), snapshot, now)
    }

    fn dispatch_start_workflow(
        &mut self,
        pr_key: &PrKey,
        workflow: WorkflowKind,
        finish_override: Option<FinishMode>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let key = InFlightActionKey::StartWorkflow {
            pr_key: pr_key.clone(),
        };
        if self.in_flight.is_key_in_flight(&key) {
            return None;
        }

        // Surface missing repo folder / unavailable provider diagnostic cleanly if known.
        let provider_override = self
            .picker_override
            .as_ref()
            .and_then(|(k, p)| (k == pr_key).then_some(*p));

        if let Some(detail) = snapshot.pr_details.get(pr_key)
            && detail.session.is_none()
            && let Some(remedy) = detail.repo_diagnostic.remedy()
        {
            self.show_feedback(remedy, now);
            return None;
        }

        Some(PendingEffect::Dispatch(UserAction::StartWorkflow {
            pr_key: pr_key.clone(),
            workflow,
            provider_override,
            finish_override,
        }))
    }

    // --- Modal opening helpers ---

    fn current_caller(&self) -> ModalCaller {
        ModalCaller {
            selected_pr: self.selected_pr.clone(),
            focused_pane: self.focused_pane,
            phone_surface: self.phone_surface,
            list_scroll: self.list_scroll,
            details_scroll: self.details_scroll,
        }
    }

    /// Pushes a new modal layer capturing caller state and discarding active pointer capture.
    pub fn push_modal(&mut self, kind: ModalKind) {
        let caller = self.current_caller();
        self.pointer.cancel_capture();
        self.modal_stack.push(ModalFrame::new(caller, kind));
        self.dirty = true;
    }

    /// Pops the topmost modal layer, restoring caller surface/selection/scroll if still visible.
    pub fn pop_modal(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(frame) = self.modal_stack.pop() else {
            return;
        };
        self.pointer.cancel_capture();
        if self.modal_stack.is_empty() {
            self.focused_pane = frame.caller.focused_pane;
            self.phone_surface = frame.caller.phone_surface;
            self.list_scroll = frame.caller.list_scroll;
            self.details_scroll = frame.caller.details_scroll;
            if let Some(prev_pr) = frame.caller.selected_pr {
                let active_filter =
                    (!self.applied_filter.is_empty()).then_some(&self.applied_filter);
                let (vis, _) = visible_board_items_filtered(
                    snapshot,
                    self.active_team_index,
                    self.done_today_expanded,
                    active_filter,
                );
                if vis.iter().any(|it| it.key == prev_pr) {
                    self.selected_pr = Some(prev_pr);
                }
            }
            self.sync_with_snapshot_at(snapshot, now);
        }
        self.dirty = true;
    }

    /// Opens the calling-you-in Question modal for the currently selected PR (or terminal prompt
    /// / stopped session view if applicable).
    pub fn open_question_for_selected(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No question on this PR.", now);
            return;
        };
        let Some(detail) = snapshot.pr_details.get(&pr_key) else {
            self.show_feedback("No question on this PR.", now);
            return;
        };

        let recovery_workflow = snapshot
            .board
            .items
            .iter()
            .find(|it| it.key == pr_key)
            .and_then(|it| it.eligible_workflows.first().copied());

        // Check terminal permission / sign-in prompt first!
        if let Some(sess) = &detail.session {
            match sess.signal {
                SessionSignal::PermissionRequired { provider, .. } => {
                    self.push_modal(ModalKind::Question(QuestionModalState {
                        pr_key,
                        provider,
                        session_id: sess.session.session_id.clone(),
                        question: None,
                        terminal_prompt: Some(TerminalPrompt::Permission),
                        session_stopped: false,
                        can_attach: sess.can_attach,
                        recovery_workflow,
                        frozen_reason: None,
                        editor: None,
                    }));
                    return;
                }
                SessionSignal::SignInRequired { provider, .. } => {
                    self.push_modal(ModalKind::Question(QuestionModalState {
                        pr_key,
                        provider,
                        session_id: sess.session.session_id.clone(),
                        question: None,
                        terminal_prompt: Some(TerminalPrompt::SignIn),
                        session_stopped: false,
                        can_attach: sess.can_attach,
                        recovery_workflow,
                        frozen_reason: None,
                        editor: None,
                    }));
                    return;
                }
                SessionSignal::Stopped { provider, .. } => {
                    self.push_modal(ModalKind::Question(QuestionModalState {
                        pr_key,
                        provider,
                        session_id: sess.session.session_id.clone(),
                        question: None,
                        terminal_prompt: None,
                        session_stopped: true,
                        can_attach: sess.can_attach,
                        recovery_workflow,
                        frozen_reason: None,
                        editor: None,
                    }));
                    return;
                }
                _ => {}
            }
        }

        let Some(question) = detail.open_question.clone() else {
            self.show_feedback("No question on this PR.", now);
            return;
        };
        let provider = detail
            .session
            .as_ref()
            .map_or(detail.next_launch.provider, |s| s.session.provider);
        let can_attach = detail.session.as_ref().is_some_and(|s| s.can_attach);
        let frozen_reason =
            (!question.is_open()).then(|| "Already answered. Close to return.".to_owned());
        self.push_modal(ModalKind::Question(QuestionModalState {
            pr_key,
            provider,
            session_id: question.session_id.clone(),
            question: Some(question),
            terminal_prompt: None,
            session_stopped: false,
            can_attach,
            recovery_workflow,
            frozen_reason,
            editor: None,
        }));
    }

    /// Opens the commit-pinned Go-ahead confirmation modal for the currently selected PR.
    pub fn open_go_ahead_for_selected(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No go-ahead pending.", now);
            return;
        };
        let Some(detail) = snapshot.pr_details.get(&pr_key) else {
            self.show_feedback("No go-ahead pending.", now);
            return;
        };
        let Some(hold) = detail.open_hold.clone() else {
            self.show_feedback("No go-ahead pending.", now);
            return;
        };
        let provider = detail
            .session
            .as_ref()
            .map_or(detail.next_launch.provider, |s| s.session.provider);
        let verification = detail
            .hold_verification
            .clone()
            .unwrap_or_else(|| hold.verification.clone());
        let pr_sha = clean_single_line(&detail.pull_request.head_sha);

        let frozen = if !hold.is_heartbeat_fresh(snapshot.captured_at) {
            Some(FrozenHoldInfo {
                sentence: "Hold expired. Nothing sent.".to_owned(),
                latest_sha: None,
            })
        } else if let HoldVerification::Superseded { reason } = &verification {
            let latest_sha = match reason {
                StaleReason::NewCommit { latest_head_sha } => latest_head_sha
                    .clone()
                    .or_else(|| (!pr_sha.is_empty() && pr_sha != hold.head_sha).then_some(pr_sha)),
                _ => None,
            };
            Some(FrozenHoldInfo {
                sentence: reason.sentence().to_owned(),
                latest_sha,
            })
        } else if !pr_sha.is_empty() && pr_sha != hold.head_sha {
            Some(FrozenHoldInfo {
                sentence: StaleReason::NewCommit {
                    latest_head_sha: Some(pr_sha.clone()),
                }
                .sentence()
                .to_owned(),
                latest_sha: Some(pr_sha),
            })
        } else {
            None
        };

        self.push_modal(ModalKind::GoAhead(GoAheadModalState {
            pr_key,
            provider,
            hold,
            verification,
            frozen,
            seen_end: false,
            cancel_underlined: true,
            wrap_layout: None,
        }));
    }

    fn open_direct_merge_for_selected(
        &mut self,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No pull request selected.", now);
            return None;
        };
        let Some(item) = snapshot.board.items.iter().find(|it| it.key == pr_key) else {
            self.show_feedback("No pull request selected.", now);
            return None;
        };
        if item.group == AttentionGroup::DoneToday {
            self.show_feedback("This PR is already merged.", now);
            return None;
        }
        let Some(detail) = snapshot.pr_details.get(&pr_key) else {
            self.show_feedback("Pull request details are still loading.", now);
            return None;
        };
        let maintainer_repos = snapshot.config.maintainer_repos();
        if !can_direct_merge(item, Some(detail), &maintainer_repos, snapshot.captured_at) {
            if detail.session.as_ref().is_some_and(|s| !s.session.stopped) {
                self.show_feedback("An active agent session is already handling this PR.", now);
            } else if item.role == Role::Lander {
                self.show_feedback("Use Flèche to review and merge bot updates.", now);
            } else if !item.viewer_can_land {
                self.show_feedback(
                    "Direct merge is only available when you can merge this PR.",
                    now,
                );
            } else {
                self.show_feedback("This PR is not ready to merge yet.", now);
            }
            return None;
        }

        let pr = &detail.pull_request;
        let allowed_methods = pr
            .repo_merge_methods
            .map_or_default(RepoMergeMethods::allowed_methods);
        let method = if pr.merge_queue_enabled {
            None
        } else {
            pr.repo_merge_methods
                .and_then(RepoMergeMethods::preferred_method)
        };
        self.push_modal(ModalKind::DirectMerge(DirectMergeModalState {
            pr_key: pr_key.clone(),
            head_sha: pr.head_sha.clone(),
            base_branch: pr.base_branch.clone(),
            merge_queue: pr.merge_queue_enabled,
            method,
            allowed_methods,
            frozen_reason: None,
            latest_sha: None,
            error_fallback: None,
            seen_end: false,
            cancel_underlined: true,
            wrap_layout: None,
        }));
        if snapshot.is_demo {
            None
        } else {
            Some(PendingEffect::Dispatch(UserAction::Refresh {
                force_pr: Some(pr_key),
            }))
        }
    }

    fn select_direct_merge_method(&mut self, chosen: MergeMethod) {
        let pr_key = match self.modal_stack.last() {
            Some(ModalFrame {
                kind: ModalKind::DirectMerge(dm),
                ..
            }) if dm.frozen_reason.is_none()
                && !dm.merge_queue
                && dm.allowed_methods.contains(&chosen) =>
            {
                dm.pr_key.clone()
            }
            _ => return,
        };
        if self
            .in_flight
            .is_key_in_flight(&InFlightActionKey::DirectMerge { pr_key })
        {
            return;
        }
        if let Some(ModalFrame {
            kind: ModalKind::DirectMerge(dm),
            ..
        }) = self.modal_stack.last_mut()
        {
            dm.method = Some(chosen);
            self.dirty = true;
        }
    }

    fn confirm_top_direct_merge(
        &mut self,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let Some(ModalFrame {
            kind: ModalKind::DirectMerge(dm),
            ..
        }) = self.modal_stack.last().cloned()
        else {
            return None;
        };
        if let Some(reason) = dm.frozen_reason {
            self.show_feedback(reason, now);
            return None;
        }
        if !dm.seen_end {
            self.show_feedback("Scroll to review the merge details first.", now);
            return None;
        }
        self.confirm_direct_merge_exact(
            dm.pr_key,
            dm.head_sha,
            dm.base_branch,
            dm.method,
            snapshot,
            now,
        )
    }

    fn confirm_direct_merge_exact(
        &mut self,
        pr_key: PrKey,
        head_sha: String,
        base_branch: String,
        method: Option<MergeMethod>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let (mismatch_or_blocked, frozen_msg, seen_end) = match self.modal_stack.last() {
            Some(ModalFrame {
                kind: ModalKind::DirectMerge(dm),
                ..
            }) => {
                let blocked = dm.pr_key != pr_key
                    || dm.head_sha != head_sha
                    || dm.base_branch != base_branch
                    || dm.method != method
                    || !dm.can_confirm_now()
                    || snapshot.refresh.signed_out
                    || snapshot.refresh.offline_since.is_some();
                (blocked, dm.frozen_reason.clone(), dm.seen_end)
            }
            _ => return None,
        };
        if mismatch_or_blocked {
            if let Some(msg) = frozen_msg {
                self.show_feedback(msg, now);
            } else if !seen_end {
                self.show_feedback("Scroll to review the merge details first.", now);
            }
            return None;
        }
        let key = InFlightActionKey::DirectMerge {
            pr_key: pr_key.clone(),
        };
        if self.in_flight.is_key_in_flight(&key) {
            return None;
        }
        Some(PendingEffect::Dispatch(UserAction::MergePullRequest {
            request: DirectMergeRequest {
                pr_key,
                head_sha,
                base_branch,
                method,
            },
        }))
    }

    fn fallback_defend_from_direct_merge(
        &mut self,
        pr_key: &PrKey,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let Some(wf) = crate::dialogs::direct_merge_fallback_workflow(snapshot, pr_key) else {
            self.show_feedback(
                "No fallback workflow is available for this pull request.",
                now,
            );
            return None;
        };
        self.pop_modal(snapshot, now);
        self.dispatch_start_workflow(pr_key, wf, Some(FinishMode::Hold), snapshot, now)
    }

    /// Opens the Not-yet deferral modal for the currently selected PR.
    pub fn open_not_yet_for_selected(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No go-ahead pending.", now);
            return;
        };
        let Some(detail) = snapshot.pr_details.get(&pr_key) else {
            self.show_feedback("No go-ahead pending.", now);
            return;
        };
        let Some(hold) = detail.open_hold.as_ref() else {
            self.show_feedback("No go-ahead pending.", now);
            return;
        };
        let provider = detail
            .session
            .as_ref()
            .map_or(detail.next_launch.provider, |s| s.session.provider);
        let verification = detail
            .hold_verification
            .clone()
            .unwrap_or_else(|| hold.verification.clone());
        let pr_sha = clean_single_line(&detail.pull_request.head_sha);
        let session_alive = detail
            .session
            .as_ref()
            .is_some_and(|s| s.session.session_id == hold.session_id && !s.session.stopped);

        let frozen_reason = if !session_alive {
            Some(StaleReason::SessionEnded.sentence().to_owned())
        } else if !hold.is_heartbeat_fresh(snapshot.captured_at) {
            Some("Hold expired. Nothing sent.".to_owned())
        } else if let HoldVerification::Superseded { reason } = &verification {
            Some(reason.sentence().to_owned())
        } else if !pr_sha.is_empty() && pr_sha != hold.head_sha {
            Some(
                StaleReason::NewCommit {
                    latest_head_sha: Some(pr_sha),
                }
                .sentence()
                .to_owned(),
            )
        } else if !hold.is_open() {
            let sentence = match &hold.state {
                HoldState::Stale { reason } => reason.sentence(),
                _ => StaleReason::PlanChanged.sentence(),
            };
            Some(sentence.to_owned())
        } else {
            None
        };

        self.push_modal(ModalKind::NotYet(NotYetModalState {
            pr_key,
            provider,
            hold_id: hold.id.clone(),
            revision: hold.revision,
            session_id: hold.session_id.clone(),
            head_sha: hold.head_sha.clone(),
            verification,
            readiness_evidence: hold.readiness_evidence.clone(),
            frozen_reason,
            editor: None,
        }));
    }

    /// Opens the Stop-session confirmation modal for the currently selected PR.
    pub fn open_stop_for_selected(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("No session to stop.", now);
            return;
        };
        let Some(detail) = snapshot.pr_details.get(&pr_key) else {
            self.show_feedback("No session to stop.", now);
            return;
        };
        let Some(sess) = detail.session.as_ref().filter(|s| s.can_stop) else {
            self.show_feedback("No session to stop.", now);
            return;
        };
        let title = snapshot
            .board
            .items
            .iter()
            .find(|it| it.key == pr_key)
            .map_or_else(|| pr_key.slug(), |it| clean_single_line(&it.title));
        let activity_phrase = describe_session_stop_activity(sess);
        self.push_modal(ModalKind::Stop(StopModalState {
            pr_key,
            title,
            provider: sess.session.provider,
            session_id: sess.session.session_id.clone(),
            activity_phrase,
            frozen_reason: None,
            cancel_underlined: true,
        }));
    }

    /// Opens the Coding Agent Picker modal for the currently selected PR.
    pub fn open_picker_for_selected(
        &mut self,
        anchor_rect: Option<Rect>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) {
        let Some(pr_key) = self.selected_pr.clone() else {
            self.show_feedback("Select an open PR to pick an agent.", now);
            return;
        };
        let is_done = snapshot
            .board
            .items
            .iter()
            .find(|it| it.key == pr_key)
            .is_some_and(|it| it.group == AttentionGroup::DoneToday);
        if is_done {
            self.show_feedback("Select an open PR to pick an agent.", now);
            return;
        }
        self.push_modal(ModalKind::Picker(PickerModalState {
            pr_key,
            anchor_rect,
            remedy_notice: None,
        }));
    }

    /// Opens the live Find modal pre-populated with any active filter query.
    pub fn open_search(&mut self, snapshot: &DashboardSnapshot) {
        let prior_query = self.applied_filter.query().to_owned();
        let filter = FindFilter::parse(&prior_query);
        let (matches, _) =
            visible_board_items_filtered(snapshot, self.active_team_index, true, Some(&filter));
        let preview_selected = self
            .selected_pr
            .clone()
            .filter(|k| matches.iter().any(|m| &m.key == k))
            .or_else(|| matches.first().map(|m| m.key.clone()));
        self.push_modal(ModalKind::Search(SearchModalState {
            editor: TextEditorState::with_text(&prior_query),
            prior_query,
            prior_selected_pr: self.selected_pr.clone(),
            preview_selected_pr: preview_selected,
            reveal_preview: false,
        }));
    }

    /// Opens the dynamic Keybinding Help modal for `origin_label` (`"board"` or `"week"`).
    pub fn open_help(&mut self, origin_label: &str) {
        self.push_modal(ModalKind::Help(HelpModalState {
            origin_label: origin_label.to_owned(),
        }));
    }

    /// Opens the complete Notices sheet.
    pub fn open_notices(
        &mut self,
        snapshot: &DashboardSnapshot,
        full_feedback_text: Option<String>,
    ) {
        let seen_exposure_id = snapshot
            .config
            .auto_exposure
            .as_ref()
            .map(|e| e.exposure_id);
        self.push_modal(ModalKind::Notices(NoticesModalState {
            seen_exposure_id,
            seen_auto_scopes_end: false,
            full_feedback_text,
            wrap_layout: None,
        }));
    }

    // --- Modal action handlers ---

    fn handle_modal_back(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        // Editor -> parent modal; Search -> cancel restoring prior filter/selection; other -> pop 1 layer!
        let has_editor = matches!(
            self.modal_stack.last().map(|m| &m.kind),
            Some(
                ModalKind::Question(QuestionModalState {
                    editor: Some(_),
                    ..
                }) | ModalKind::NotYet(NotYetModalState {
                    editor: Some(_),
                    ..
                })
            )
        );
        if has_editor {
            if let Some(top) = self.modal_stack.last_mut() {
                match &mut top.kind {
                    ModalKind::Question(q) => q.editor = None,
                    ModalKind::NotYet(ny) => ny.editor = None,
                    _ => {}
                }
                self.dirty = true;
            }
            return;
        }
        if matches!(
            self.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::Search(_))
        ) {
            self.cancel_search_modal(snapshot, now);
            return;
        }
        self.pop_modal(snapshot, now);
    }

    fn open_modal_editor(&mut self) {
        let Some(top) = self.modal_stack.last_mut() else {
            return;
        };
        match &mut top.kind {
            ModalKind::Question(q) => {
                if !q.is_frozen() && !q.is_terminal_prompt_only() && q.editor.is_none() {
                    q.editor = Some(TextEditorState::new());
                    top.scroll = 0;
                    self.dirty = true;
                }
            }
            ModalKind::NotYet(ny) if ny.frozen_reason.is_none() && ny.editor.is_none() => {
                ny.editor = Some(TextEditorState::new());
                top.scroll = 0;
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn handle_modal_option(
        &mut self,
        idx: usize,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let top = self.modal_stack.last()?.kind.clone();
        match top {
            ModalKind::Question(q) => {
                if q.is_frozen() || q.editor.is_some() || q.is_terminal_prompt_only() {
                    return None;
                }
                let rec = q.question?;
                let opt = rec.options.get(idx)?;
                let key = InFlightActionKey::AnswerQuestion {
                    question_id: rec.id.clone(),
                    revision: rec.revision,
                };
                if self.in_flight.is_key_in_flight(&key) {
                    return None;
                }
                Some(PendingEffect::Dispatch(UserAction::AnswerQuestion {
                    request: QuestionAnswerRequest {
                        question_id: rec.id,
                        revision: rec.revision,
                        session_id: rec.session_id,
                        answer: QuestionAnswer::Option {
                            option_id: opt.id.clone(),
                        },
                    },
                }))
            }
            ModalKind::NotYet(ny) => {
                if ny.frozen_reason.is_some() || ny.editor.is_some() {
                    return None;
                }
                let preset = NOT_YET_PRESETS.get(idx)?;
                let key = InFlightActionKey::DecideHold {
                    hold_id: ny.hold_id.clone(),
                    revision: ny.revision,
                };
                if self.in_flight.is_key_in_flight(&key) {
                    return None;
                }
                Some(PendingEffect::Dispatch(UserAction::DecideHold {
                    request: HoldDecisionRequest {
                        hold_id: ny.hold_id,
                        revision: ny.revision,
                        session_id: ny.session_id,
                        pr_key: ny.pr_key,
                        head_sha: ny.head_sha,
                        decision: HoldDecision::NotYet {
                            note: Some((*preset).to_owned()),
                        },
                    },
                }))
            }
            ModalKind::Picker(pk) => {
                let provider = *AgentProvider::ALL.get(idx)?;
                let readiness = snapshot
                    .provider_readiness
                    .iter()
                    .find(|r| r.provider == provider);
                let is_ready =
                    readiness.is_none_or(riposte_app::agent::ProviderReadiness::is_ready);
                if is_ready {
                    self.picker_override = Some((pk.pr_key, provider));
                    self.pop_modal(snapshot, now);
                    self.show_feedback(
                        format!(
                            "{} will start the next workflow on this PR.",
                            provider.display_name()
                        ),
                        now,
                    );
                } else if let Some(r) = readiness {
                    let remedy = clean_single_line(&r.remedy);
                    if let Some(ModalFrame {
                        kind: ModalKind::Picker(p),
                        ..
                    }) = self.modal_stack.last_mut()
                    {
                        p.remedy_notice = Some(remedy.clone());
                    }
                    self.show_feedback(remedy, now);
                }
                None
            }
            _ => None,
        }
    }

    fn handle_question_delegate(&self, _now: Instant) -> Option<PendingEffect> {
        let Some(ModalFrame {
            kind: ModalKind::Question(q),
            ..
        }) = self.modal_stack.last()
        else {
            return None;
        };
        if q.is_frozen() || q.editor.is_some() || q.is_terminal_prompt_only() {
            return None;
        }
        let rec = q.question.as_ref()?;
        let key = InFlightActionKey::AnswerQuestion {
            question_id: rec.id.clone(),
            revision: rec.revision,
        };
        if self.in_flight.is_key_in_flight(&key) {
            return None;
        }
        Some(PendingEffect::Dispatch(UserAction::AnswerQuestion {
            request: QuestionAnswerRequest {
                question_id: rec.id.clone(),
                revision: rec.revision,
                session_id: rec.session_id.clone(),
                answer: QuestionAnswer::Delegated,
            },
        }))
    }

    fn submit_modal_editor(&mut self, now: Instant) -> Option<PendingEffect> {
        let top = self.modal_stack.last()?.kind.clone();
        match top {
            ModalKind::Question(q) => {
                if let Some(reason) = q.frozen_reason {
                    self.show_feedback(reason, now);
                    return None;
                }
                let rec = q.question?;
                let ed = q.editor?;
                let cleaned = ed.cleaned_submission();
                if cleaned.is_empty() {
                    self.show_feedback("Reply cannot be empty.", now);
                    return None;
                }
                let key = InFlightActionKey::AnswerQuestion {
                    question_id: rec.id.clone(),
                    revision: rec.revision,
                };
                if self.in_flight.is_key_in_flight(&key) {
                    return None;
                }
                Some(PendingEffect::Dispatch(UserAction::AnswerQuestion {
                    request: QuestionAnswerRequest {
                        question_id: rec.id,
                        revision: rec.revision,
                        session_id: rec.session_id,
                        answer: QuestionAnswer::CustomReply { text: cleaned },
                    },
                }))
            }
            ModalKind::NotYet(ny) => {
                if let Some(reason) = ny.frozen_reason {
                    self.show_feedback(reason, now);
                    return None;
                }
                let ed = ny.editor?;
                let cleaned = ed.cleaned_submission();
                if cleaned.is_empty() {
                    self.show_feedback("Note cannot be empty.", now);
                    return None;
                }
                let key = InFlightActionKey::DecideHold {
                    hold_id: ny.hold_id.clone(),
                    revision: ny.revision,
                };
                if self.in_flight.is_key_in_flight(&key) {
                    return None;
                }
                Some(PendingEffect::Dispatch(UserAction::DecideHold {
                    request: HoldDecisionRequest {
                        hold_id: ny.hold_id,
                        revision: ny.revision,
                        session_id: ny.session_id,
                        pr_key: ny.pr_key,
                        head_sha: ny.head_sha,
                        decision: HoldDecision::NotYet {
                            note: Some(cleaned),
                        },
                    },
                }))
            }
            _ => None,
        }
    }

    fn confirm_top_go_ahead(&mut self, now: Instant) -> Option<PendingEffect> {
        let Some(ModalFrame {
            kind: ModalKind::GoAhead(ga),
            ..
        }) = self.modal_stack.last().cloned()
        else {
            return None;
        };
        if let Some(frozen) = &ga.frozen {
            self.show_feedback(&frozen.sentence, now);
            return None;
        }
        if !ga.verification.can_confirm() {
            self.show_feedback(hold_verification_notice(&ga.verification), now);
            return None;
        }
        if !ga.seen_end {
            self.show_feedback("Scroll to review the full plan first.", now);
            return None;
        }
        self.confirm_go_ahead_exact(
            ga.hold.id,
            ga.hold.revision,
            ga.hold.session_id,
            ga.pr_key,
            ga.hold.head_sha,
            now,
        )
    }

    fn confirm_go_ahead_exact(
        &mut self,
        hold_id: String,
        revision: u64,
        session_id: String,
        pr_key: PrKey,
        head_sha: String,
        now: Instant,
    ) -> Option<PendingEffect> {
        // Re-verify exact modal state before dispatching so stale clicks/races never submit!
        let (mismatch_or_blocked, frozen_msg, seen_end) = match self.modal_stack.last() {
            Some(ModalFrame {
                kind: ModalKind::GoAhead(ga),
                ..
            }) => {
                let blocked = ga.hold.id != hold_id
                    || ga.hold.revision != revision
                    || ga.hold.session_id != session_id
                    || ga.pr_key != pr_key
                    || ga.hold.head_sha != head_sha
                    || !ga.can_confirm_now();
                (
                    blocked,
                    ga.frozen.as_ref().map(|f| f.sentence.clone()),
                    ga.seen_end,
                )
            }
            _ => return None,
        };
        if mismatch_or_blocked {
            if let Some(msg) = frozen_msg {
                self.show_feedback(msg, now);
            } else if !seen_end {
                self.show_feedback("Scroll to review the full plan first.", now);
            }
            return None;
        }
        let key = InFlightActionKey::DecideHold {
            hold_id: hold_id.clone(),
            revision,
        };
        if self.in_flight.is_key_in_flight(&key) {
            return None;
        }
        Some(PendingEffect::Dispatch(UserAction::DecideHold {
            request: HoldDecisionRequest {
                hold_id,
                revision,
                session_id,
                pr_key,
                head_sha,
                decision: HoldDecision::Go,
            },
        }))
    }

    fn confirm_top_stop(&mut self, now: Instant) -> Option<PendingEffect> {
        let Some(ModalFrame {
            kind: ModalKind::Stop(st),
            ..
        }) = self.modal_stack.last().cloned()
        else {
            return None;
        };
        if let Some(reason) = st.frozen_reason {
            self.show_feedback(reason, now);
            return None;
        }
        self.confirm_stop_exact(st.session_id, st.pr_key, now)
    }

    fn confirm_stop_exact(
        &mut self,
        session_id: String,
        pr_key: PrKey,
        now: Instant,
    ) -> Option<PendingEffect> {
        let (blocked, frozen_msg) = match self.modal_stack.last() {
            Some(ModalFrame {
                kind: ModalKind::Stop(st),
                ..
            }) => (
                st.session_id != session_id || st.pr_key != pr_key || st.frozen_reason.is_some(),
                st.frozen_reason.clone(),
            ),
            _ => return None,
        };
        if blocked {
            if let Some(msg) = frozen_msg {
                self.show_feedback(msg, now);
            }
            return None;
        }
        let key = InFlightActionKey::StopSession {
            session_id: session_id.clone(),
        };
        if self.in_flight.is_key_in_flight(&key) {
            return None;
        }
        Some(PendingEffect::Dispatch(UserAction::StopSession {
            target: SessionTarget { session_id, pr_key },
        }))
    }

    fn reset_picker_override(&mut self, now: Instant) {
        self.picker_override = None;
        if matches!(
            self.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::Picker(_))
        ) {
            self.modal_stack.pop();
            self.pointer.cancel_capture();
        }
        self.show_feedback("Using configured agent.", now);
    }

    fn move_search_preview(&mut self, delta: isize, snapshot: &DashboardSnapshot) {
        let Some(ModalFrame {
            kind: ModalKind::Search(sr),
            ..
        }) = self.modal_stack.last_mut()
        else {
            return;
        };
        let filter = FindFilter::parse(sr.editor.text());
        let (matches, _) =
            visible_board_items_filtered(snapshot, self.active_team_index, true, Some(&filter));
        if matches.is_empty() {
            sr.preview_selected_pr = None;
            return;
        }
        let cur = sr
            .preview_selected_pr
            .as_ref()
            .and_then(|sel| matches.iter().position(|m| &m.key == sel))
            .unwrap_or(0);
        let next = if delta < 0 {
            cur.saturating_sub(delta.unsigned_abs())
        } else {
            cur.saturating_add(delta.unsigned_abs())
                .min(matches.len().saturating_sub(1))
        };
        let next_key = matches[next].key.clone();
        if sr.preview_selected_pr.as_ref() != Some(&next_key) {
            sr.preview_selected_pr = Some(next_key);
            sr.reveal_preview = true;
            self.dirty = true;
        }
    }

    fn apply_search_modal(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(ModalFrame {
            kind: ModalKind::Search(sr),
            ..
        }) = self.modal_stack.pop()
        else {
            return;
        };
        self.pointer.cancel_capture();
        self.applied_filter = FindFilter::parse(sr.editor.text());
        self.motion.suppress_next();
        self.list_scroll = 0;
        self.list_bounds_valid = false;
        self.focused_pane = FocusedPane::List;
        self.phone_surface = PhoneSurface::List;
        if let Some(preview) = sr.preview_selected_pr {
            self.select_pr_key(&preview, snapshot);
        }
        self.sync_with_snapshot_mode(snapshot, true, now);
        self.dirty = true;
    }

    fn cancel_search_modal(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        let Some(ModalFrame {
            kind: ModalKind::Search(sr),
            caller,
            ..
        }) = self.modal_stack.pop()
        else {
            return;
        };
        self.pointer.cancel_capture();
        self.applied_filter = FindFilter::parse(&sr.prior_query);
        self.motion.suppress_next();
        self.selected_pr = sr.prior_selected_pr;
        self.focused_pane = caller.focused_pane;
        self.phone_surface = caller.phone_surface;
        self.list_scroll = caller.list_scroll;
        self.details_scroll = caller.details_scroll;
        self.sync_with_snapshot_mode(snapshot, false, now);
        self.dirty = true;
    }

    fn clear_search_modal(&mut self, snapshot: &DashboardSnapshot) {
        if let Some(ModalFrame {
            kind: ModalKind::Search(sr),
            scroll,
            ..
        }) = self.modal_stack.last_mut()
        {
            sr.editor.clear();
            let (matches, _) =
                visible_board_items_filtered(snapshot, self.active_team_index, true, None);
            sr.preview_selected_pr = matches.first().map(|m| m.key.clone());
            *scroll = 0;
            self.dirty = true;
        }
    }

    fn clear_applied_filter(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        if self.applied_filter.is_empty() {
            return;
        }
        self.applied_filter = FindFilter::default();
        self.motion.suppress_next();
        self.list_scroll = 0;
        self.list_bounds_valid = false;
        self.sync_with_snapshot_mode(snapshot, true, now);
        self.dirty = true;
    }

    fn acknowledge_auto_in_notices(
        &mut self,
        exposure_id: u64,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        let Some(ModalFrame {
            kind: ModalKind::Notices(nt),
            ..
        }) = self.modal_stack.last()
        else {
            return None;
        };
        let Some(exp) = &snapshot.config.auto_exposure else {
            return None;
        };
        if exp.exposure_id != exposure_id || nt.seen_exposure_id != Some(exposure_id) {
            return None;
        }
        if !nt.seen_auto_scopes_end {
            self.show_feedback("Scroll through the full list first.", now);
            return None;
        }
        let key = InFlightActionKey::AcknowledgeAutoExposure { exposure_id };
        if self.in_flight.is_key_in_flight(&key) {
            return None;
        }
        Some(PendingEffect::Dispatch(
            UserAction::AcknowledgeAutoExposure { exposure_id },
        ))
    }

    /// Implements board-level Escape priority after modals/editors/search/Week:
    /// Details -> applied filter -> fully-visible pinned auto warning (or open Notices if collapsed).
    fn handle_board_back(
        &mut self,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<PendingEffect> {
        if self.last_breakpoint == LayoutBreakpoint::Narrow {
            let next = match self.phone_surface {
                PhoneSurface::History => PhoneSurface::Details,
                PhoneSurface::Details | PhoneSurface::List => PhoneSurface::List,
            };
            if next != self.phone_surface {
                self.phone_surface = next;
                self.reset_details_scroll();
                self.dirty = true;
                return None;
            }
        } else if self.focused_pane == FocusedPane::Details {
            self.focused_pane = FocusedPane::List;
            self.dirty = true;
            return None;
        }

        if !self.applied_filter.is_empty() {
            self.clear_applied_filter(snapshot, now);
            return None;
        }

        if let Some(exp) = &snapshot.config.auto_exposure {
            if self.auto_banner_fully_visible {
                let key = InFlightActionKey::AcknowledgeAutoExposure {
                    exposure_id: exp.exposure_id,
                };
                if !self.in_flight.is_key_in_flight(&key) {
                    return Some(PendingEffect::Dispatch(
                        UserAction::AcknowledgeAutoExposure {
                            exposure_id: exp.exposure_id,
                        },
                    ));
                }
            } else {
                self.open_notices(snapshot, None);
            }
        }

        None
    }

    /// Requests graceful Quit at `now`, deferring up to 2 seconds if a decision/answer dispatch is
    /// currently awaiting local acknowledgement.
    pub fn request_quit(&mut self, now: Instant) {
        if self.in_flight.request_quit(now) {
            self.should_quit = true;
        } else {
            self.show_feedback("Waiting for confirmation...", now);
        }
    }

    /// Allocates an [`InFlightActionKey`] for `action` and registers it in `in_flight`.
    /// Returns `None` if an identical action is already in flight (deduplicating duplicate submits).
    pub fn begin_dispatch(&mut self, action: &UserAction) -> Option<u64> {
        self.begin_dispatch_tagged(action).map(|(id, _)| id)
    }

    fn begin_dispatch_tagged(&mut self, action: &UserAction) -> Option<(u64, InFlightActionKey)> {
        let key = match action {
            UserAction::AnswerQuestion { request } => InFlightActionKey::AnswerQuestion {
                question_id: request.question_id.clone(),
                revision: request.revision,
            },
            UserAction::DecideHold { request } => InFlightActionKey::DecideHold {
                hold_id: request.hold_id.clone(),
                revision: request.revision,
            },
            UserAction::MergePullRequest { request } => InFlightActionKey::DirectMerge {
                pr_key: request.pr_key.clone(),
            },
            UserAction::StopSession { target } => InFlightActionKey::StopSession {
                session_id: target.session_id.clone(),
            },
            UserAction::StartWorkflow { pr_key, .. } => InFlightActionKey::StartWorkflow {
                pr_key: pr_key.clone(),
            },
            UserAction::AcknowledgeAutoExposure { exposure_id } => {
                InFlightActionKey::AcknowledgeAutoExposure {
                    exposure_id: *exposure_id,
                }
            }
            _ => {
                let seq = self.next_other_dispatch_seq;
                self.next_other_dispatch_seq = self.next_other_dispatch_seq.saturating_add(1);
                InFlightActionKey::Other(seq)
            }
        };
        let id = self.in_flight.begin(key.clone())?;
        self.dirty = true;
        Some((id, key))
    }

    /// Applies the completed outcome of an async `UserAction` dispatch at `now`.
    pub fn complete_dispatch(
        &mut self,
        id: u64,
        action: &UserAction,
        result: Result<ActionOutcome, BackendError>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<riposte_app::program::ProgramSpec> {
        self.complete_dispatch_with_key(id, None, action, result, snapshot, now)
    }

    #[allow(clippy::too_many_lines)]
    fn complete_dispatch_with_key(
        &mut self,
        id: u64,
        tagged_key: Option<&InFlightActionKey>,
        action: &UserAction,
        result: Result<ActionOutcome, BackendError>,
        snapshot: &DashboardSnapshot,
        now: Instant,
    ) -> Option<riposte_app::program::ProgramSpec> {
        let (finished_key, can_complete_quit) = self.in_flight.finish(id);
        let target_key = finished_key.as_ref().or(tagged_key);
        let mut handoff_spec = None;

        match result {
            Ok(ActionOutcome::Accepted { message }) => {
                // Close the top modal ONLY if it still targets this exact action identity!
                if self
                    .modal_stack
                    .last()
                    .is_some_and(|top| modal_matches_action(&top.kind, action, target_key))
                {
                    self.pop_modal(snapshot, now);
                }
                if let UserAction::StartWorkflow { pr_key, .. } = action
                    && self
                        .picker_override
                        .as_ref()
                        .is_some_and(|(k, _)| k == pr_key)
                {
                    // Clear transient picker override ONLY on successful launch!
                    self.picker_override = None;
                }
                // Silence noisy focus/refresh acknowledgements if needed, show actionable feedback.
                if !matches!(action, UserAction::SetFocused { .. }) {
                    self.show_feedback(message, now);
                }
            }
            Ok(ActionOutcome::FocusedExternal { message }) => {
                if let UserAction::StartWorkflow { pr_key, .. } = action
                    && self
                        .picker_override
                        .as_ref()
                        .is_some_and(|(k, _)| k == pr_key)
                {
                    self.picker_override = None;
                }
                self.show_feedback(message, now);
            }
            Ok(ActionOutcome::Refused { message }) => {
                for frame in &mut self.modal_stack {
                    if modal_matches_action(&frame.kind, action, target_key)
                        && let ModalKind::DirectMerge(dm) = &mut frame.kind
                    {
                        dm.error_fallback = Some(message.clone());
                    }
                }
                self.show_feedback(message, now);
            }
            Ok(ActionOutcome::Stale { message }) => {
                // Freeze ONLY an open modal whose exact target identity matches this action
                // (never auto-close, and never freeze an unrelated modal opened after dismissal!).
                for frame in &mut self.modal_stack {
                    if !modal_matches_action(&frame.kind, action, target_key) {
                        continue;
                    }
                    match &mut frame.kind {
                        ModalKind::Question(q) => q.frozen_reason = Some(message.clone()),
                        ModalKind::GoAhead(ga) => {
                            ga.frozen = Some(FrozenHoldInfo {
                                sentence: message.clone(),
                                latest_sha: None,
                            });
                        }
                        ModalKind::DirectMerge(dm) => {
                            dm.frozen_reason = Some(message.clone());
                            dm.error_fallback = Some(message.clone());
                        }
                        ModalKind::NotYet(ny) => ny.frozen_reason = Some(message.clone()),
                        ModalKind::Stop(st) => st.frozen_reason = Some(message.clone()),
                        _ => {}
                    }
                }
                self.show_feedback(message, now);
            }
            Ok(ActionOutcome::InteractiveHandoff { spec, .. }) => {
                handoff_spec = Some(spec);
            }
            Err(err) => {
                let clean_err = clean_single_line(&err.to_string());
                for frame in &mut self.modal_stack {
                    if modal_matches_action(&frame.kind, action, target_key)
                        && let ModalKind::DirectMerge(dm) = &mut frame.kind
                    {
                        dm.error_fallback = Some(clean_err.clone());
                    }
                }
                self.show_feedback(clean_err, now);
            }
        }

        if can_complete_quit {
            self.should_quit = true;
        }
        self.dirty = true;
        handoff_spec
    }

    // --- Scroll, selection, team, and title helpers ---

    fn sync_motion_with_visible(
        &mut self,
        visible: &[&riposte_core::board::BoardItem],
        motion_enabled: bool,
        now: Instant,
    ) {
        if self.is_list_visible() {
            let visible_groups: Vec<(PrKey, AttentionGroup)> = visible
                .iter()
                .map(|item| (item.key.clone(), item.group))
                .collect();
            if self
                .motion
                .update_from_visible(&visible_groups, motion_enabled, now)
            {
                self.dirty = true;
            }
        } else if self.motion.clear_hidden() {
            self.dirty = true;
        }
    }

    fn is_list_visible(&self) -> bool {
        self.last_breakpoint != LayoutBreakpoint::TooSmall
            && (self.last_breakpoint != LayoutBreakpoint::Narrow
                || (self.phone_surface == PhoneSurface::List && self.modal_stack.is_empty()))
    }

    const fn reset_details_scroll(&mut self) {
        self.details_scroll = 0;
        self.details_next_page = None;
        self.details_prev_page = None;
        self.details_bounds_valid = false;
    }

    fn modal_wrap_layout_for_area(&self, area: Rect) -> Option<ModalWrapLayout> {
        if area.width < 38 || area.height < 16 {
            return None;
        }
        let is_phone = area.width < 70;
        let content_width = if is_phone {
            area.width.saturating_sub(4)
        } else {
            64u16.min(area.width.saturating_sub(2)).saturating_sub(4)
        };
        Some(ModalWrapLayout {
            content_width,
            is_phone,
            emoji: self.theme.emoji_enabled(),
            ambiguous_wide: self.theme.ambiguous_wide(),
        })
    }

    fn reset_incomplete_scroll_gates_on_reflow(&mut self, area: Rect) {
        let Some(layout) = self.modal_wrap_layout_for_area(area) else {
            return;
        };
        for frame in &mut self.modal_stack {
            match &mut frame.kind {
                ModalKind::Notices(nt) => {
                    let changed = nt.wrap_layout.is_some_and(|prev| prev != layout);
                    nt.wrap_layout = Some(layout);
                    if changed && !nt.seen_auto_scopes_end {
                        frame.scroll = 0;
                        frame.max_scroll = 0;
                        frame.next_page = None;
                        frame.prev_page = None;
                        self.dirty = true;
                    }
                }
                ModalKind::GoAhead(ga) => {
                    let changed = ga.wrap_layout.is_some_and(|prev| prev != layout);
                    ga.wrap_layout = Some(layout);
                    if changed && !ga.seen_end {
                        frame.scroll = 0;
                        frame.max_scroll = 0;
                        frame.next_page = None;
                        frame.prev_page = None;
                        self.dirty = true;
                    }
                }
                ModalKind::DirectMerge(dm) => {
                    let changed = dm.wrap_layout.is_some_and(|prev| prev != layout);
                    dm.wrap_layout = Some(layout);
                    if changed && !dm.seen_end {
                        frame.scroll = 0;
                        frame.max_scroll = 0;
                        frame.next_page = None;
                        frame.prev_page = None;
                        self.dirty = true;
                    }
                }
                _ => {}
            }
        }
    }

    fn scroll_top_modal(&mut self, delta: isize) {
        if let Some(top) = self.modal_stack.last_mut() {
            if let ModalKind::Search(sr) = &mut top.kind {
                sr.reveal_preview = false;
            }
            if top.scroll_by(delta) {
                self.dirty = true;
            }
        }
    }

    fn page_top_modal(&mut self, forward: bool) {
        if let Some(top) = self.modal_stack.last_mut() {
            if let ModalKind::Search(sr) = &mut top.kind {
                sr.reveal_preview = false;
            }
            if top.page(forward) {
                self.dirty = true;
            }
        }
    }

    fn select_pr_key(&mut self, pr_key: &PrKey, snapshot: &DashboardSnapshot) {
        let changed = self.selected_pr.as_ref() != Some(pr_key);
        if changed {
            self.selected_pr = Some(pr_key.clone());
            self.selected_was_done = snapshot
                .board
                .items
                .iter()
                .find(|it| &it.key == pr_key)
                .is_some_and(|it| it.group == AttentionGroup::DoneToday);
            self.reset_details_scroll();
            self.dirty = true;
        }
        if self
            .picker_override
            .as_ref()
            .is_some_and(|(k, _)| k != pr_key)
        {
            self.picker_override = None;
            self.dirty = true;
        }
    }

    fn toggle_done_today(&mut self, snapshot: &DashboardSnapshot, now: Instant) {
        self.done_today_expanded = !self.done_today_expanded;
        self.list_bounds_valid = false;
        self.sync_with_snapshot_at(snapshot, now);
        self.dirty = true;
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
                let active_filter =
                    (!self.applied_filter.is_empty()).then_some(&self.applied_filter);
                let (visible, _) = visible_board_items_filtered(
                    snapshot,
                    self.active_team_index,
                    self.done_today_expanded,
                    active_filter,
                );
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
                let target_key = phone_list_pr_at_scroll(snapshot, &ctx, self.last_area, next)
                    .or_else(|| visible.get(next).map(|item| item.key.clone()));
                if let Some(target_key) = target_key
                    && self.selected_pr.as_ref() != Some(&target_key)
                {
                    self.select_pr_key(&target_key, snapshot);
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

    fn scroll_list_by(&mut self, delta: isize) {
        let next = if delta < 0 {
            self.list_scroll.saturating_sub(delta.unsigned_abs())
        } else {
            let raw = self.list_scroll.saturating_add(delta.unsigned_abs());
            if self.list_bounds_valid {
                raw.min(self.max_list_scroll)
            } else {
                raw
            }
        };
        if next != self.list_scroll {
            self.list_scroll = next;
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
        let active_filter = (!self.applied_filter.is_empty()).then_some(&self.applied_filter);
        let (visible, _) = visible_board_items_filtered(
            snapshot,
            self.active_team_index,
            self.done_today_expanded,
            active_filter,
        );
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
        self.select_pr_key(&next_key, snapshot);
    }

    fn cycle_team(&mut self, delta: isize, snapshot: &DashboardSnapshot, now: Instant) {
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
        self.jump_team(next, snapshot, now);
    }

    fn jump_team(&mut self, idx: usize, snapshot: &DashboardSnapshot, now: Instant) {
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
        self.motion.suppress_next();
        self.sync_with_snapshot_mode(snapshot, true, now);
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

fn describe_session_stop_activity(sess: &riposte_app::backend::SessionSnapshot) -> String {
    match &sess.signal {
        SessionSignal::Active { activity, .. } => {
            let full = activity.status_sentence(sess.session.provider);
            let prefix = format!("{} is ", sess.session.provider.display_name());
            full.strip_prefix(&prefix).unwrap_or("working").to_owned()
        }
        SessionSignal::Watching { .. } => "watching".to_owned(),
        SessionSignal::Hold { .. } => "waiting for your go-ahead".to_owned(),
        SessionSignal::Question { .. } => "waiting for your reply".to_owned(),
        SessionSignal::PermissionRequired { .. } => "waiting for permission".to_owned(),
        SessionSignal::SignInRequired { .. } => "waiting for sign-in".to_owned(),
        SessionSignal::Unconfirmed { .. } => "running with unconfirmed activity".to_owned(),
        SessionSignal::Stopped { .. } => "stopped".to_owned(),
    }
}

fn classify_evidence_change(
    old: Option<&riposte_core::agent::HoldReadinessEvidence>,
    new: Option<&riposte_core::agent::HoldReadinessEvidence>,
) -> StaleReason {
    let (Some(a), Some(b)) = (old, new) else {
        return StaleReason::PlanChanged;
    };
    if a.head_sha != b.head_sha {
        return StaleReason::NewCommit {
            latest_head_sha: Some(b.head_sha.clone()),
        };
    }
    if a.checks_passing != b.checks_passing
        || a.checks_pending != b.checks_pending
        || a.checks_summary != b.checks_summary
    {
        return StaleReason::ChecksChanged;
    }
    if a.approvers != b.approvers || a.unresolved_points != b.unresolved_points {
        return StaleReason::ReviewsChanged;
    }
    StaleReason::PlanChanged
}

/// Returns `true` strictly when `modal` targets the exact same resource identity as `action`
/// (and its optional tagged `InFlightActionKey`), preventing late async outcomes from freezing or
/// closing an unrelated dialog.
fn modal_matches_action(
    modal: &ModalKind,
    action: &UserAction,
    target_key: Option<&InFlightActionKey>,
) -> bool {
    match (modal, action) {
        (
            ModalKind::Question(QuestionModalState {
                question: Some(q), ..
            }),
            UserAction::AnswerQuestion { request },
        ) => {
            let key_ok = target_key.is_none_or(|k| {
                matches!(
                    k,
                    InFlightActionKey::AnswerQuestion {
                        question_id,
                        revision,
                    } if *question_id == request.question_id && *revision == request.revision
                )
            });
            key_ok
                && q.id == request.question_id
                && q.revision == request.revision
                && q.session_id == request.session_id
        }
        (ModalKind::GoAhead(ga), UserAction::DecideHold { request }) => {
            let key_ok = target_key.is_none_or(|k| {
                matches!(
                    k,
                    InFlightActionKey::DecideHold { hold_id, revision }
                        if *hold_id == request.hold_id && *revision == request.revision
                )
            });
            key_ok
                && ga.hold.id == request.hold_id
                && ga.hold.revision == request.revision
                && ga.hold.session_id == request.session_id
                && ga.pr_key == request.pr_key
                && ga.hold.head_sha == request.head_sha
        }
        (ModalKind::DirectMerge(dm), UserAction::MergePullRequest { request }) => {
            let key_ok = target_key.is_none_or(|k| {
                matches!(
                    k,
                    InFlightActionKey::DirectMerge { pr_key } if *pr_key == request.pr_key
                )
            });
            key_ok
                && dm.pr_key == request.pr_key
                && dm.head_sha == request.head_sha
                && dm.base_branch == request.base_branch
        }
        (ModalKind::NotYet(ny), UserAction::DecideHold { request }) => {
            let key_ok = target_key.is_none_or(|k| {
                matches!(
                    k,
                    InFlightActionKey::DecideHold { hold_id, revision }
                        if *hold_id == request.hold_id && *revision == request.revision
                )
            });
            key_ok
                && ny.hold_id == request.hold_id
                && ny.revision == request.revision
                && ny.session_id == request.session_id
                && ny.pr_key == request.pr_key
                && ny.head_sha == request.head_sha
        }
        (ModalKind::Stop(st), UserAction::StopSession { target }) => {
            let key_ok = target_key.is_none_or(|k| {
                matches!(
                    k,
                    InFlightActionKey::StopSession { session_id }
                        if *session_id == target.session_id
                )
            });
            key_ok && st.session_id == target.session_id && st.pr_key == target.pr_key
        }
        (ModalKind::Notices(nt), UserAction::AcknowledgeAutoExposure { exposure_id }) => {
            let key_ok = target_key.is_none_or(|k| {
                matches!(
                    k,
                    InFlightActionKey::AcknowledgeAutoExposure { exposure_id: k_id }
                        if k_id == exposure_id
                )
            });
            key_ok && nt.seen_exposure_id == Some(*exposure_id)
        }
        _ => false,
    }
}

/// Shifts an ISO 8601 week string (`YYYY-Www`) by `delta` weeks using exact ISO week-date calendar
/// arithmetic so 53-week years such as `2026-W53` navigate accurately.
pub fn shift_iso_week(current: &str, delta: i32) -> String {
    riposte_core::week::IsoWeek::parse(current)
        .ok()
        .and_then(|iw| iw.shift(delta))
        .map_or_else(|| current.to_owned(), |iw| iw.to_string())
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
        if let Some(next_open) = old_order[old_pos + 1..].iter().find(|k| is_visible_open(k)) {
            return Some(next_open.clone());
        }
        if let Some(prev_open) = old_order[..old_pos]
            .iter()
            .rev()
            .find(|k| is_visible_open(k))
        {
            return Some(prev_open.clone());
        }
    }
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
            | KeyAction::PreviousResult
            | KeyAction::NextResult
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
// Async EventSource & Zero-CPU Idle Interactive TuiApp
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

/// Interactive dashboard application driving zero-CPU idle rendering, async decision dispatch,
/// one-shot timers, verified-host `OSC 8` hyperlinks, and clean attach handoff.
pub struct TuiApp {
    backend: Arc<dyn UiBackend>,
    host: Arc<dyn TerminalHost>,
    runner: Arc<dyn ProgramRunner>,
    snapshot_rx: watch::Receiver<Arc<DashboardSnapshot>>,
    dispatch_tx: mpsc::UnboundedSender<CompletedDispatch>,
    dispatch_rx: mpsc::UnboundedReceiver<CompletedDispatch>,
    /// Observable local UI state (active tab, selection, modal stack, hit map, render counter).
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
        let mut app = Self::with_theme_input(backend, host, runner, theme_input, time_zone);
        app.state.tap_only_host = detect_tap_only_from_env();
        app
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
        state.osc8_hyperlinks = host.capabilities().osc8_hyperlinks;
        let initial_snap = snapshot_rx.borrow().clone();
        state.sync_with_snapshot_at(&initial_snap, Instant::now());
        let (dispatch_tx, dispatch_rx) = mpsc::unbounded_channel();
        Self {
            backend,
            host,
            runner,
            snapshot_rx,
            dispatch_tx,
            dispatch_rx,
            state,
        }
    }

    /// Runs the zero-CPU idle event loop strictly via `tokio::select!` until user quit, `cancel`,
    /// or terminal/stream error, ALWAYS invoking `backend.shutdown().await` before returning.
    ///
    /// Arms a one-shot `sleep_until` timer ONLY when a feedback banner, motion highlight, or 2 s
    /// Quit flush timer is active — guaranteeing **0 idle redraws**.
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
        self.backend.shutdown().await;
        result
    }

    #[allow(clippy::too_many_lines)]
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
                let now = Instant::now();
                let snap = self.snapshot_rx.borrow_and_update().clone();
                self.state.sync_tab_title(&snap, self.host.as_ref());
                self.state.sync_with_snapshot_at(&snap, now);
                terminal
                    .draw(|frame| {
                        let _ = self.state.render_at(frame, &snap, now);
                    })
                    .map_err(|err| io::Error::other(err.to_string()))?;

                // Emit OSC 8 PR hyperlinks strictly on verified hosts using PrKey::github_url(),
                // clipped to each span's rendered width with cursor position/visibility restored!
                if self.host.capabilities().osc8_hyperlinks {
                    let _ = emit_osc8_links(
                        guard.ops_mut(),
                        &self.state.last_osc8_links,
                        self.state.last_cursor,
                    );
                }

                self.state.dirty = false;
                self.state.render_count = self.state.render_count.saturating_add(1);
            }

            if self.state.should_quit {
                break;
            }

            let next_deadline = self.state.next_timer_deadline();

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    self.state.should_quit = true;
                }
                Some(completed) = self.dispatch_rx.recv() => {
                    let now = Instant::now();
                    let snap = self.snapshot_rx.borrow_and_update().clone();
                    if let Some(spec) = self.state.complete_dispatch_with_key(
                        completed.id,
                        Some(&completed.target_key),
                        &completed.action,
                        completed.result,
                        &snap,
                        now,
                    ) {
                        self.run_handoff(
                            &spec,
                            guard,
                            &mut event_source,
                            terminal,
                            &mut make_stream,
                        )
                        .await?;
                    }
                }
                () = wait_optional_deadline(next_deadline) => {
                    self.state.expire_timers(Instant::now());
                }
                changed = self.snapshot_rx.changed() => {
                    if changed.is_ok() {
                        let now = Instant::now();
                        let snap = self.snapshot_rx.borrow_and_update().clone();
                        self.state.sync_with_snapshot_at(&snap, now);
                        self.state.dirty = true;
                    } else {
                        self.state.should_quit = true;
                    }
                }
                maybe_ev = next_optional_event(&mut event_source) => {
                    match maybe_ev {
                        Some(Ok(ev)) => {
                            let now = Instant::now();
                            let snap = self.snapshot_rx.borrow().clone();
                            if let Some(effect) = self.state.handle_event_at(&ev, &snap, now) {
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
                // Spawn async dispatch so duplicate submits stay disabled and Quit observes
                // pending decisions for up to 2 seconds!
                let Some((id, target_key)) = self.state.begin_dispatch_tagged(&action) else {
                    return Ok(());
                };
                let backend = self.backend.clone();
                let tx = self.dispatch_tx.clone();
                tokio::spawn(async move {
                    let result = backend.dispatch(action.clone()).await;
                    let _ = tx.send(CompletedDispatch {
                        id,
                        target_key,
                        action,
                        result,
                    });
                });
            }
            PendingEffect::AttachSession(target) => {
                match self.backend.attach_handoff(&target).await {
                    Ok(AttachOutcome::InteractiveHandoff { spec, .. }) => {
                        self.run_handoff(&spec, guard, event_source, terminal, make_stream)
                            .await?;
                    }
                    Ok(AttachOutcome::FocusedRex { destination, .. }) => {
                        self.state
                            .show_feedback(format!("Focused {destination}."), Instant::now());
                    }
                    Ok(AttachOutcome::FallbackHint { hint, .. }) => {
                        self.state.show_feedback(hint, Instant::now());
                    }
                    Err(err) => {
                        self.state
                            .show_feedback(clean_single_line(&err.to_string()), Instant::now());
                    }
                }
            }
        }
        Ok(())
    }

    async fn run_handoff<O, B, S, MkStream>(
        &mut self,
        spec: &riposte_app::program::ProgramSpec,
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
        let backend = self.backend.clone();
        let _ = suspend_for_handoff(
            guard,
            event_source,
            terminal,
            self.runner.as_ref(),
            spec,
            make_stream,
            move || async move {
                let _ = backend
                    .dispatch(UserAction::Refresh { force_pr: None })
                    .await;
            },
        )
        .await?;
        self.state.dirty = true;
        Ok(())
    }
}

async fn next_optional_event<S: EventSource>(source: &mut Option<S>) -> Option<io::Result<Event>> {
    match source.as_mut() {
        Some(stream) => stream.next_event().await,
        None => std::future::pending().await,
    }
}

async fn wait_optional_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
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
    run_tui_with_reply_guard(
        backend,
        host,
        runner,
        capabilities,
        time_zone,
        PendingOscState::None,
        cancel,
    )
    .await
}

/// Variant of [`run_tui`] that additionally arms the startup terminal reply filter from residual
/// [`PendingOscState`] left by startup capability probing.
///
/// # Errors
/// Returns [`TuiError`] if stdin/stdout is not a TTY or terminal lifecycle operations fail.
#[allow(clippy::too_many_arguments)]
pub async fn run_tui_with_reply_guard(
    backend: Arc<dyn UiBackend>,
    host: Arc<dyn TerminalHost>,
    runner: Arc<dyn ProgramRunner>,
    capabilities: HostCapabilities,
    time_zone: TimeZone,
    pending_osc: PendingOscState,
    cancel: CancellationToken,
) -> Result<(), TuiError> {
    let result = async {
        if !capabilities.interactive_tty {
            return Err(TuiError::NotATty);
        }

        install_panic_hook();

        let mut guard = TerminalGuard::enter(CrosstermOps::stdout())?;
        let mut terminal =
            Terminal::new(CrosstermBackend::new(io::stdout())).map_err(TuiError::Io)?;
        clear_without_cursor_query(&mut terminal)?;

        let mut app = TuiApp::new(backend.clone(), host, runner, capabilities, time_zone);
        app.state.arm_pending_osc(pending_osc, Instant::now());
        let event_source = Some(CrosstermEventSource::new());

        let loop_result = app
            .run_loop_inner(
                &mut guard,
                &mut terminal,
                event_source,
                CrosstermEventSource::new,
                cancel,
            )
            .await;

        guard.restore();
        loop_result
    }
    .await;

    backend.shutdown().await;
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
    use crate::views::visible_board_items;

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

        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/web-app#95")
        );

        state.handle_key_event(KeyEvent::new(CtKeyCode::Down, KeyModifiers::NONE), &snap);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/api#121")
        );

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
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/api#121")
        );

        state.handle_key_event(
            KeyEvent::new(CtKeyCode::Char('1'), KeyModifiers::NONE),
            &snap,
        );
        assert_eq!(state.active_team_index, 1);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/web-app#95")
        );

        state.handle_key_event(
            KeyEvent::new(CtKeyCode::Char('0'), KeyModifiers::NONE),
            &snap,
        );
        assert_eq!(state.active_team_index, 0);
        assert_eq!(
            state.selected_pr.as_ref().map(PrKey::slug).as_deref(),
            Some("acme/web-app#95")
        );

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

        let host = RecordingHost::new(dark_caps());
        state.sync_tab_title(&snap, &host);
        state.sync_tab_title(&snap, &host);
        assert_eq!(host.recorded_tab_titles().len(), 1);

        let mut emoji_off = (*snap).clone();
        emoji_off.config.emoji = false;
        state.sync_tab_title(&emoji_off, &host);
        assert_eq!(host.recorded_tab_titles().len(), 2);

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
        let stacked_status = format!("Targets {long_branch} (stacked)");
        snap.board.items[0]
            .status_sentence
            .clone_from(&stacked_status);
        snap.board.items[0].row_status.primary.text = stacked_status;
        snap.board.items[0].row_status.primary.compact_text = None;
        snap.board.items[0].row_status.secondary = None;
        snap.board.items[0].row_status.activity = None;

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
                .map(|line| line.trim_matches(['│', '▏', ' ']))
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

    #[test]
    fn late_osc11_and_osc7501_replies_are_swallowed_without_triggering_dialogs_or_dispatches() {
        let backend = DemoBackend::new();
        let snap = backend.current_snapshot();
        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        let mut now = Instant::now();
        ui.sync_with_snapshot_at(&snap, now);

        let feed_chars = |ui: &mut UiState, text: &str, t: &mut Instant| {
            for ch in text.chars() {
                let mods = if ch.is_ascii_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                let eff = ui.handle_event_at(
                    &Event::Key(KeyEvent::new(CtKeyCode::Char(ch), mods)),
                    &snap,
                    *t,
                );
                assert!(eff.is_none(), "OSC payload char {ch:?} must not dispatch");
                *t += Duration::from_micros(200);
            }
        };

        // 1. Late BEL-terminated OSC 11 containing `a`, `d`, `f`, `g`, `/`.
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char(']'), KeyModifiers::ALT)),
                &snap,
                now,
            )
            .is_none()
        );
        feed_chars(&mut ui, "11;rgb:1a1a/2d2d/3f3f", &mut now);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('g'), KeyModifiers::CONTROL)),
                &snap,
                now,
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 0);
        assert!(!ui.should_quit);

        // 2. Late ST-terminated Rex OSC 7501 reply (Alt+\) and split ESC + '\'.
        now += Duration::from_millis(2);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char(']'), KeyModifiers::ALT)),
                &snap,
                now,
            )
            .is_none()
        );
        feed_chars(
            &mut ui,
            "7501;version=1:states=idle,working,done,blocked,error:kinds=permission,question,auth",
            &mut now,
        );
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('\\'), KeyModifiers::ALT)),
                &snap,
                now,
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 0);

        now += Duration::from_millis(2);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char(']'), KeyModifiers::ALT)),
                &snap,
                now,
            )
            .is_none()
        );
        feed_chars(&mut ui, "11;rgb:aaaa/dddd/ffff", &mut now);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Esc, KeyModifiers::NONE)),
                &snap,
                now,
            )
            .is_none()
        );
        now += Duration::from_millis(1);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('\\'), KeyModifiers::NONE)),
                &snap,
                now,
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 0);
    }

    #[test]
    fn terminal_reply_filter_handles_armed_tail_burst_expiry_and_ctrl_c() {
        let backend = DemoBackend::new();
        let snap = backend.current_snapshot();
        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        let mut now = Instant::now();
        ui.sync_with_snapshot_at(&snap, now);

        // 1. Armed mid-OSC startup tail swallows payload (including non-ASCII UTF-8 like `é`) up to BEL.
        ui.arm_pending_osc(PendingOscState::InOsc { pending_esc: false }, now);
        now += Duration::from_millis(10);
        for ch in "é;rgb:aaaa/dddd/ffff".chars() {
            assert!(
                ui.handle_event_at(
                    &Event::Key(KeyEvent::new(CtKeyCode::Char(ch), KeyModifiers::NONE)),
                    &snap,
                    now,
                )
                .is_none()
            );
            now += Duration::from_micros(200);
        }
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('g'), KeyModifiers::CONTROL)),
                &snap,
                now,
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 0);

        // 2. Real user keypress right after OSC completes works normally (`g` opens Go ahead).
        now += Duration::from_millis(5);
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('g'), KeyModifiers::NONE)),
            &snap,
            now,
        );
        assert_eq!(ui.modal_stack.len(), 1);
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Esc, KeyModifiers::NONE)),
            &snap,
            now + Duration::from_millis(5),
        );
        assert_eq!(ui.modal_stack.len(), 0);

        // 3. Stray unterminated Alt+] expires after 50 ms, and Ctrl+C works even mid-OSC.
        now += Duration::from_millis(10);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char(']'), KeyModifiers::ALT)),
                &snap,
                now,
            )
            .is_none()
        );
        now += Duration::from_millis(60);
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('g'), KeyModifiers::NONE)),
            &snap,
            now,
        );
        assert_eq!(ui.modal_stack.len(), 1);

        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char(']'), KeyModifiers::ALT)),
                &snap,
                now,
            )
            .is_none()
        );
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('c'), KeyModifiers::CONTROL)),
            &snap,
            now + Duration::from_millis(1),
        );
        assert!(ui.should_quit);
    }

    #[test]
    fn terminal_reply_filter_handles_pending_esc_split_st_and_split_csi() {
        let backend = DemoBackend::new();
        let snap = backend.current_snapshot();
        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        let mut now = Instant::now();
        ui.sync_with_snapshot_at(&snap, now);

        // Bare-ESC startup tail swallows split `]11;é;rgb:...` up to BEL without opening modals.
        ui.arm_pending_osc(PendingOscState::PendingEsc, now);
        now += Duration::from_millis(5);
        for ch in "]11;é;rgb:1a1a/2d2d/3f3f".chars() {
            assert!(
                ui.handle_event_at(
                    &Event::Key(KeyEvent::new(CtKeyCode::Char(ch), KeyModifiers::NONE)),
                    &snap,
                    now,
                )
                .is_none()
            );
            now += Duration::from_micros(200);
        }
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('g'), KeyModifiers::CONTROL)),
                &snap,
                now,
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 0);

        // Split-ST startup tail (`InOsc { pending_esc: true }`) swallows trailing `\` cleanly.
        now += Duration::from_millis(5);
        ui.arm_pending_osc(PendingOscState::InOsc { pending_esc: true }, now);
        now += Duration::from_millis(2);
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('\\'), KeyModifiers::NONE)),
                &snap,
                now,
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 0);

        // Bare-ESC startup tail also swallows a split DA1 CSI reply (`[?62;22c`).
        now += Duration::from_millis(5);
        ui.arm_pending_osc(PendingOscState::PendingEsc, now);
        now += Duration::from_millis(2);
        for ch in "[?62;22c".chars() {
            assert!(
                ui.handle_event_at(
                    &Event::Key(KeyEvent::new(CtKeyCode::Char(ch), KeyModifiers::NONE)),
                    &snap,
                    now,
                )
                .is_none()
            );
            now += Duration::from_micros(200);
        }
        assert_eq!(ui.modal_stack.len(), 0);
    }

    #[test]
    fn approve_go_ahead_modal_allows_pending_checks_and_updates_without_freezing_when_green() {
        let backend = DemoBackend::new();
        let mut snap = (*backend.current_snapshot()).clone();
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");
        let head = "3f9c2ab49786adc0a21b56c0a556ea2193eb5d10".to_owned();
        {
            let detail = snap.pr_details.get_mut(&pr_key).expect("detail");
            let hold = detail.open_hold.as_mut().expect("hold");
            hold.action_kind = riposte_core::agent::HoldActionKind::Approve;
            hold.merge_plan = None;
            hold.review_lines = vec!["Local tests pass; approving while CI finishes.".to_owned()];
            hold.head_sha = head.clone();
            hold.verification = HoldVerification::Verified;
            hold.readiness_evidence = Some(riposte_core::agent::HoldReadinessEvidence {
                head_sha: head.clone(),
                checks_summary: "Required checks running (1 pending)".to_owned(),
                checks_passing: false,
                checks_pending: true,
                approvers: vec![],
                unresolved_points: 0,
                mergeable_clean: false,
                mergeability: Some(riposte_core::pull::Mergeability::Blocked),
            });
            detail.hold_verification = Some(HoldVerification::Verified);
            detail.pull_request.head_sha = head;
        }

        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        let now = Instant::now();
        ui.sync_with_snapshot_at(&snap, now);
        ui.open_go_ahead_for_selected(&snap, now);

        let modal = ui.modal_stack.last_mut().expect("go-ahead modal");
        assert!(matches!(modal.kind, ModalKind::GoAhead(_)));
        if let ModalKind::GoAhead(ga) = &mut modal.kind {
            ga.seen_end = true;
            assert!(ga.frozen.is_none());
            assert!(ga.can_confirm_now());
        }

        // Pending checks finish green while the modal is open: Approve modal updates in place
        // without freezing!
        let mut green_snap = snap;
        {
            let detail = green_snap.pr_details.get_mut(&pr_key).expect("detail");
            let ev = detail
                .open_hold
                .as_mut()
                .expect("hold")
                .readiness_evidence
                .as_mut()
                .expect("ev");
            ev.checks_summary = "Required checks passing".to_owned();
            ev.checks_passing = true;
            ev.checks_pending = false;
            ev.mergeable_clean = true;
            ev.mergeability = Some(riposte_core::pull::Mergeability::Mergeable);
        }
        ui.sync_with_snapshot_at(&green_snap, now + Duration::from_secs(2));
        let modal_after = ui.modal_stack.last().expect("modal");
        assert!(matches!(modal_after.kind, ModalKind::GoAhead(_)));
        if let ModalKind::GoAhead(ga_after) = &modal_after.kind {
            assert!(
                ga_after.frozen.is_none(),
                "Approve modal must not freeze when pending checks finish green"
            );
            assert_eq!(
                ga_after
                    .hold
                    .readiness_evidence
                    .as_ref()
                    .map(|e| e.checks_summary.as_str()),
                Some("Required checks passing")
            );
            assert!(ga_after.can_confirm_now());
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn direct_merge_modal_supports_method_choice_inert_enter_stale_freeze_and_defend_fallback()
     {
        let demo = riposte_app::demo::DemoBackend::new();
        let rx = demo.subscribe();
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");

        // Stop the linked session on #95 so it becomes an idle ready-to-merge author PR.
        let sess_id = rx
            .borrow()
            .pr_details
            .get(&pr_key)
            .and_then(|d| d.session.as_ref())
            .expect("session")
            .session
            .session_id
            .clone();
        let _ = demo
            .dispatch(UserAction::StopSession {
                target: SessionTarget {
                    pr_key: pr_key.clone(),
                    session_id: sess_id,
                },
            })
            .await
            .expect("stop");

        let snap = (*rx.borrow()).clone();
        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        let now = Instant::now();
        ui.sync_with_snapshot_at(&snap, now);
        ui.select_pr_key(&pr_key, &snap);

        // Render wide board & verify DirectMerge hit target exists.
        let mut wide_term =
            Terminal::new(ratatui::backend::TestBackend::new(120, 36)).expect("wide terminal");
        let _ = wide_term
            .draw(|f| {
                let _ = ui.render_at(f, &snap, now);
            })
            .expect("draw");
        assert!(ui.hit_map.entries().iter().any(|r| matches!(
            &r.target,
            HitTarget::DetailsAction {
                pr_key: k,
                action: DetailsActionKind::DirectMerge
            } if *k == pr_key
        )));

        // Plain Enter focuses Details read-only (never launches Defend or opens Merge).
        let enter_eff = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Enter, KeyModifiers::NONE)),
            &snap,
            now,
        );
        assert!(enter_eff.is_none());
        assert_eq!(ui.modal_stack.len(), 0);
        assert_eq!(ui.focused_pane, FocusedPane::Details);

        // Pressing `M` opens the DirectMerge confirmation modal.
        let open_eff = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('M'), KeyModifiers::SHIFT)),
            &snap,
            now,
        );
        assert!(open_eff.is_none());
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(dm)) if dm.pr_key == pr_key && dm.method == Some(MergeMethod::Squash)
        ));

        // Render desktop and phone DirectMerge modals cleanly (also sets `seen_end = true`).
        let _ = wide_term
            .draw(|f| {
                let _ = ui.render_at(f, &snap, now);
            })
            .expect("draw desktop modal");
        let mut phone_term =
            Terminal::new(ratatui::backend::TestBackend::new(42, 24)).expect("phone terminal");
        let _ = phone_term
            .draw(|f| {
                let _ = ui.render_at(f, &snap, now);
            })
            .expect("draw phone modal");
        let _ = wide_term
            .draw(|f| {
                let _ = ui.render_at(f, &snap, now);
            })
            .expect("restore wide modal");

        // Plain Enter is strictly inert inside DirectMerge.
        let inert = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Enter, KeyModifiers::NONE)),
            &snap,
            now,
        );
        assert!(inert.is_none());
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(_))
        ));

        // Pressing `2` switches method from Squash to Merge.
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('2'), KeyModifiers::NONE)),
            &snap,
            now,
        );
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(dm)) if dm.method == Some(MergeMethod::Merge)
        ));

        // Pressing `y` dispatches UserAction::MergePullRequest with exact SHA, base, and Merge method.
        let confirm = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('y'), KeyModifiers::NONE)),
            &snap,
            now,
        );
        let expected_sha = snap
            .pr_details
            .get(&pr_key)
            .expect("detail")
            .pull_request
            .head_sha
            .clone();
        assert!(matches!(
            confirm,
            Some(PendingEffect::Dispatch(UserAction::MergePullRequest { ref request }))
                if request.pr_key == pr_key
                    && request.head_sha == expected_sha
                    && request.base_branch == "main"
                    && request.method == Some(MergeMethod::Merge)
        ));

        // Refused merge populates error_fallback and enables `d` Start Defend fallback.
        let merge_action = UserAction::MergePullRequest {
            request: DirectMergeRequest {
                pr_key: pr_key.clone(),
                head_sha: expected_sha,
                base_branch: "main".to_owned(),
                method: Some(MergeMethod::Merge),
            },
        };
        let dispatch_id = ui.begin_dispatch(&merge_action).expect("begin");
        let _ = ui.complete_dispatch(
            dispatch_id,
            &merge_action,
            Ok(ActionOutcome::Refused {
                message: "Branch is out of date with main.".to_owned(),
            }),
            &snap,
            now,
        );
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(dm)) if dm.error_fallback.as_deref() == Some("Branch is out of date with main.")
        ));

        // New commit freezes modal without auto-closing and blocks confirmation while keeping `d` fallback working.
        let mut stale_snap = (*snap).clone();
        stale_snap
            .pr_details
            .get_mut(&pr_key)
            .expect("detail")
            .pull_request
            .head_sha = "ffffffffffffffffffffffffffffffffffffffff".to_owned();
        ui.sync_with_snapshot_at(&stale_snap, now + Duration::from_secs(1));
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(dm))
                if dm.frozen_reason.is_some()
                    && dm.latest_sha.as_deref() == Some("ffffffffffffffffffffffffffffffffffffffff")
        ));
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('y'), KeyModifiers::NONE)),
                &stale_snap,
                now + Duration::from_secs(1),
            )
            .is_none()
        );

        let fallback = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('d'), KeyModifiers::NONE)),
            &stale_snap,
            now + Duration::from_secs(1),
        );
        assert!(matches!(
            fallback,
            Some(PendingEffect::Dispatch(UserAction::StartWorkflow {
                pr_key: k,
                workflow: WorkflowKind::Defend,
                finish_override: Some(FinishMode::Hold),
                ..
            })) if k == pr_key
        ));
        assert_eq!(ui.modal_stack.len(), 0);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn direct_merge_modal_handles_rebound_fallback_stale_in_flight_lock_and_phone_overflow() {
        let demo = DemoBackend::new();
        let rx = demo.subscribe();
        let pr_key = PrKey::parse("acme/web-app#95").expect("key");
        let now = Instant::now();

        let base_snap = rx.borrow().clone();
        let mut snap = (*base_snap).clone();
        if let Some(detail) = snap.pr_details.get_mut(&pr_key) {
            detail.session = None;
            detail.open_hold = None;
            detail.hold_verification = None;
            // Start with legacy cache (`repo_merge_methods: None`) to test async population reset.
            detail.pull_request.repo_merge_methods = None;
        }
        if let Some(item) = snap.board.items.iter_mut().find(|i| i.key == pr_key) {
            item.row_status.activity = None;
        }
        // Rebind `[keys].start` to `["s"]` so fallback key must follow `s` (not hardcoded `d`).
        let mut key_overrides = std::collections::BTreeMap::new();
        key_overrides.insert(
            KeyAction::Start,
            (vec![riposte_app::config::KeyCode::Char('s')], 1),
        );
        snap.config.keymap = riposte_app::config::Keymap::from_overrides(
            &key_overrides,
            std::path::Path::new("config.toml"),
        )
        .expect("rebound keymap");

        // Verify collision suppression when `[keys].start` binds `y` (which is Confirm in GoAhead).
        let mut colliding_overrides = std::collections::BTreeMap::new();
        colliding_overrides.insert(
            KeyAction::Start,
            (
                vec![
                    riposte_app::config::KeyCode::Char('a'),
                    riposte_app::config::KeyCode::Char('y'),
                ],
                1,
            ),
        );
        let colliding_keymap = riposte_app::config::Keymap::from_overrides(
            &colliding_overrides,
            std::path::Path::new("config.toml"),
        )
        .expect("colliding keymap");
        assert_eq!(
            crate::dialogs::direct_merge_fallback_key(&colliding_keymap, WorkflowKind::Defend),
            None
        );

        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        ui.sync_with_snapshot_at(&snap, now);
        ui.selected_pr = Some(pr_key.clone());
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('M'), KeyModifiers::SHIFT)),
            &snap,
            now,
        );
        if let Some(frame) = ui.modal_stack.last_mut()
            && let ModalKind::DirectMerge(dm) = &mut frame.kind
        {
            dm.seen_end = true;
            frame.scroll = 3;
        }

        // 1. Async population of `repo_merge_methods` resets `seen_end` and `scroll`.
        let mut loaded_snap = snap.clone();
        loaded_snap
            .pr_details
            .get_mut(&pr_key)
            .expect("detail")
            .pull_request
            .repo_merge_methods = Some(riposte_core::pull::RepoMergeMethods::all_allowed(Some(
            MergeMethod::Squash,
        )));
        ui.sync_with_snapshot_at(&loaded_snap, now + Duration::from_secs(1));
        assert!(matches!(
            ui.modal_stack.last(),
            Some(ModalFrame {
                scroll: 0,
                kind: ModalKind::DirectMerge(dm),
                ..
            }) if !dm.seen_end && dm.allowed_methods.len() == 3 && dm.method == Some(MergeMethod::Squash)
        ));

        // 2. Method switching is blocked while `InFlightActionKey::DirectMerge` is in flight.
        let sha = loaded_snap
            .pr_details
            .get(&pr_key)
            .expect("detail")
            .pull_request
            .head_sha
            .clone();
        let merge_action = UserAction::MergePullRequest {
            request: DirectMergeRequest {
                pr_key: pr_key.clone(),
                head_sha: sha,
                base_branch: "main".to_owned(),
                method: Some(MergeMethod::Squash),
            },
        };
        let dispatch_id = ui.begin_dispatch(&merge_action).expect("begin");
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('2'), KeyModifiers::NONE)),
            &loaded_snap,
            now + Duration::from_secs(1),
        );
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(dm)) if dm.method == Some(MergeMethod::Squash)
        ));

        // 3. Stale outcome sets BOTH `frozen_reason` and `error_fallback` for Start Defend fallback.
        let _ = ui.complete_dispatch(
            dispatch_id,
            &merge_action,
            Ok(ActionOutcome::Stale {
                message: "Pull request is no longer ready to merge. Nothing merged.".to_owned(),
            }),
            &loaded_snap,
            now + Duration::from_secs(2),
        );
        assert!(matches!(
            ui.modal_stack.last().map(|m| &m.kind),
            Some(ModalKind::DirectMerge(dm))
                if dm.frozen_reason.is_some()
                    && dm.error_fallback.as_deref()
                        == Some("Pull request is no longer ready to merge. Nothing merged.")
        ));

        // Render desktop and narrow phone sheet with fallback & offline reason without panic,
        // confirming dynamic `[ s Start Defend ]` on desktop and slug prepending on overflowing phone.
        let mut wide_term =
            Terminal::new(ratatui::backend::TestBackend::new(120, 36)).expect("wide");
        let _ = wide_term
            .draw(|f| {
                let _ = ui.render_at(f, &loaded_snap, now + Duration::from_secs(2));
            })
            .expect("draw wide");
        let wide_text: String = wide_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            wide_text.contains("[ s Start Defend ]"),
            "expected dynamic rebound fallback keycap, got: {wide_text}"
        );

        let mut phone_term =
            Terminal::new(ratatui::backend::TestBackend::new(42, 16)).expect("phone");
        let _ = phone_term
            .draw(|f| {
                let _ = ui.render_at(f, &loaded_snap, now + Duration::from_secs(2));
            })
            .expect("draw phone");
        let phone_text: String = phone_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            phone_text.contains("acme/web-app#95"),
            "overflowing phone DirectMerge sheet must prepend PR slug"
        );

        // Hardcoded `d` MUST NOT trigger fallback when `[keys].start` is rebound to `s`.
        assert!(
            ui.handle_event_at(
                &Event::Key(KeyEvent::new(CtKeyCode::Char('d'), KeyModifiers::NONE)),
                &loaded_snap,
                now + Duration::from_secs(2),
            )
            .is_none()
        );
        assert_eq!(ui.modal_stack.len(), 1);

        // Rebound `s` triggers Start Defend cleanly.
        let eff = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('s'), KeyModifiers::NONE)),
            &loaded_snap,
            now + Duration::from_secs(2),
        );
        assert!(matches!(
            eff,
            Some(PendingEffect::Dispatch(UserAction::StartWorkflow {
                pr_key: k,
                workflow: WorkflowKind::Defend,
                ..
            })) if k == pr_key
        ));
        assert_eq!(ui.modal_stack.len(), 0);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn direct_merge_modal_supports_maintainer_landed_pr_with_attack_fallback_and_hides_read_only_author()
     {
        use riposte_core::pull::{AuthorAssociation, ViewerPermission};

        let demo = DemoBackend::new();
        let base_snap = (**demo.subscribe().borrow()).clone();
        let now = Instant::now();

        // Pick an idle teammate PR (`acme/api#118`) and configure it as an approved, green,
        // maintainer-landed external fork PR with Admin permission.
        let pr_key = PrKey::parse("acme/api#118").expect("key");
        let mut snap = base_snap.clone();
        let detail = snap.pr_details.get_mut(&pr_key).expect("detail 118");
        detail.session = None;
        detail.open_hold = None;
        detail.open_question = None;
        detail.pull_request.mergeability = riposte_core::pull::Mergeability::Mergeable;
        detail.pull_request.resolved_threads = detail.pull_request.total_threads;
        for thread in &mut detail.pull_request.review_threads {
            thread.is_resolved = true;
        }
        detail.pull_request.reviews = vec![riposte_core::pull::Review {
            author: "jonas".to_owned(),
            verdict: riposte_core::pull::ReviewVerdict::Approved,
            submitted_at: snap.captured_at,
            is_bot: false,
            commit_sha: Some(detail.pull_request.head_sha.clone()),
        }];
        detail.pull_request.viewer_permission = Some(ViewerPermission::Admin);
        detail.pull_request.author_association = Some(AuthorAssociation::FirstTimeContributor);
        detail.pull_request.is_cross_repository = true;
        detail.pull_request.repo_merge_methods =
            Some(RepoMergeMethods::all_allowed(Some(MergeMethod::Squash)));
        if let Some(item) = snap.board.items.iter_mut().find(|i| i.key == pr_key) {
            item.viewer_can_land = true;
            item.is_external_contributor = true;
        }

        let mut ui = UiState::new(
            ThemeInput::from_capabilities(dark_caps(), true),
            TimeZone::UTC,
        );
        ui.sync_with_snapshot_at(&snap, now);
        ui.selected_pr = Some(pr_key.clone());

        // Opening M opens DirectMerge modal cleanly.
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('M'), KeyModifiers::SHIFT)),
            &snap,
            now,
        );
        assert!(matches!(
            ui.modal_stack.last(),
            Some(ModalFrame {
                kind: ModalKind::DirectMerge(dm),
                ..
            }) if dm.pr_key == pr_key
        ));

        // Simulate a refused merge error -> modal renders `[ a Start Attack ]` and `a` dispatches Attack.
        if let Some(frame) = ui.modal_stack.last_mut()
            && let ModalKind::DirectMerge(dm) = &mut frame.kind
        {
            dm.error_fallback = Some("Pull request is out of date with main.".to_owned());
        }
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(120, 36)).expect("term");
        let _ = term
            .draw(|f| {
                let _ = ui.render_at(f, &snap, now + Duration::from_secs(1));
            })
            .expect("draw");
        let rendered: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(
            rendered.contains("[ a Start Attack ]"),
            "expected Start Attack fallback for maintainer-landed PR, got: {rendered}"
        );

        let eff = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('a'), KeyModifiers::NONE)),
            &snap,
            now + Duration::from_secs(1),
        );
        assert!(matches!(
            eff,
            Some(PendingEffect::Dispatch(UserAction::StartWorkflow {
                pr_key: k,
                workflow: WorkflowKind::Attack,
                ..
            })) if k == pr_key
        ));

        // Read-only authored PR MUST hide/refuse M Merge.
        let own_key = PrKey::parse("acme/web-app#95").expect("own key");
        let mut ro_snap = base_snap;
        let own_detail = ro_snap.pr_details.get_mut(&own_key).expect("detail 95");
        own_detail.session = None;
        own_detail.open_hold = None;
        own_detail.open_question = None;
        own_detail.pull_request.viewer_permission = Some(ViewerPermission::Read);
        if let Some(item) = ro_snap.board.items.iter_mut().find(|i| i.key == own_key) {
            item.viewer_can_land = false;
        }
        ui.selected_pr = Some(own_key);
        let _ = ui.handle_event_at(
            &Event::Key(KeyEvent::new(CtKeyCode::Char('M'), KeyModifiers::SHIFT)),
            &ro_snap,
            now + Duration::from_secs(2),
        );
        assert!(
            ui.modal_stack.is_empty(),
            "read-only authored PR must not open DirectMerge modal"
        );
    }
}
