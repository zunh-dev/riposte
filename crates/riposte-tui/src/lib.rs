//! Terminal user interface frontend for Riposte.
//!
//! Renders against the frontend-agnostic [`riposte_app::backend::UiBackend`] contract and pure
//! rules in `riposte-core`, confining `ratatui` and `crossterm` strictly to this crate.

pub mod app;
pub mod dialogs;
pub mod interaction;
pub mod terminal;
pub mod theme;
pub mod views;
pub mod week_view;

pub use app::{
    CrosstermEventSource, EventSource, PendingEffect, TuiApp, UiState, detect_tap_only_from_env,
    detect_tap_only_with_env, run_tui, run_tui_with_reply_guard, run_tui_with_streams,
    shift_iso_week,
};
pub use interaction::{
    DOUBLE_TAP_GUARD, FEEDBACK_BANNER_DURATION, FeedbackState, FindFilter, FrozenHoldInfo,
    GoAheadModalState, HelpModalState, InFlightActionKey, InFlightTracker,
    MOTION_HIGHLIGHT_DURATION, ModalCaller, ModalFrame, ModalKind, ModalWrapLayout,
    MotionHighlightTracker, NOT_YET_PRESETS, NotYetModalState, NoticesModalState,
    POINTER_STABILITY_GUARD, PhoneMenuAction, PickerModalState, PointerActivation, PointerCapture,
    PointerTracker, QUIT_FLUSH_TIMEOUT, QuestionModalState, SearchModalState, StopModalState,
    SurfaceSignature, TextEditorState, WHEEL_SCROLL_LINES, WeekModalState, is_grapheme_subsequence,
};
pub use terminal::{
    CrosstermOps, TerminalGuard, TerminalOps, TuiError, clear_without_cursor_query,
    clip_osc8_label, emit_osc8_links, format_osc8_pr_link, install_panic_hook, suspend_for_handoff,
};
pub use theme::{
    ChromeGlyphs, Theme, ThemeInput, ThemeMode, ThemeRole, detect_ambiguous_wide_from_env,
    detect_ambiguous_wide_with_env,
};
pub use views::{
    BoardLayout, DetailsActionKind, FocusedPane, HitLayer, HitMap, HitRect, HitTarget,
    InteractiveRenderResult, LayoutBreakpoint, ModalScrollUpdate, Osc8Link, OverlayContext,
    PhoneSurface, ScrollBounds, ViewContext, render_dashboard, render_dashboard_with_state,
    visible_board_items, visible_board_items_filtered,
};
