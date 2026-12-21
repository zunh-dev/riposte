//! Terminal user interface frontend for Riposte.
//!
//! Renders against the frontend-agnostic [`riposte_app::backend::UiBackend`] contract and pure
//! rules in `riposte-core`, confining `ratatui` and `crossterm` strictly to this crate.

pub mod app;
pub mod terminal;
pub mod theme;
pub mod views;

pub use app::{
    CrosstermEventSource, EventSource, PendingEffect, TuiApp, UiState, run_tui,
    run_tui_with_streams,
};
pub use terminal::{
    CrosstermOps, TerminalGuard, TerminalOps, TuiError, clear_without_cursor_query,
    install_panic_hook, suspend_for_handoff,
};
pub use theme::{
    ChromeGlyphs, Theme, ThemeInput, ThemeMode, ThemeRole, detect_ambiguous_wide_from_env,
    detect_ambiguous_wide_with_env,
};
pub use views::{
    BoardLayout, DetailsActionKind, FocusedPane, HitLayer, HitMap, HitRect, HitTarget,
    LayoutBreakpoint, PhoneSurface, ScrollBounds, ViewContext, render_dashboard,
};
