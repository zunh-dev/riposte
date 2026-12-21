//! Terminal user interface frontend for Riposte.
//!
//! Renders against the frontend-agnostic [`riposte_app::backend::UiBackend`] contract and pure
//! rules in `riposte-core`, confining `ratatui` and `crossterm` strictly to this crate.

pub mod app;
pub mod terminal;
pub mod theme;
pub mod views;

pub use app::{CrosstermEventSource, EventSource, PendingEffect, TuiApp, UiState, run_tui};
pub use terminal::{
    CrosstermOps, TerminalGuard, TerminalOps, TuiError, install_panic_hook, suspend_for_handoff,
};
pub use theme::{ChromeGlyphs, Theme, ThemeInput, ThemeMode, ThemeRole};
pub use views::{
    BoardLayout, DetailsActionKind, FocusedPane, HitLayer, HitMap, HitRect, HitTarget,
    LayoutBreakpoint, PhoneSurface, ViewContext, render_dashboard,
};
