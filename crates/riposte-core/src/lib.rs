//! Pure domain rules for Riposte.
//!
//! This crate intentionally performs no I/O, spawns no processes, reads no wall-clock time,
//! and depends on no async runtime or UI framework. Every rule is a deterministic function
//! of its inputs so both the terminal interface and future frontends share identical behavior.

pub mod agent;
pub mod alert;
pub mod board;
pub mod clean;
pub mod pull;
pub mod version;
pub mod week;
