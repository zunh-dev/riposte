//! Terminal user interface frontend for Riposte.
//!
//! Renders against the frontend-agnostic backend in `riposte-app` and pure rules in `riposte-core`.

use riposte_app as _;
use riposte_core as _;

pub mod app;
pub mod theme;
pub mod views;
