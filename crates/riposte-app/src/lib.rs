//! Frontend-agnostic application workflows and external edges for Riposte.
//!
//! Both `riposte-tui` and any future desktop GUI crate interact with Riposte through the
//! backend boundary in this crate, keeping business logic, persistence, multi-agent adapters,
//! and read-only GitHub access decoupled from presentation.

pub mod agent;
pub mod backend;
pub mod config;
pub mod demo;
pub mod flows;
pub mod github;
pub mod host;
pub mod merge;
pub mod program;
pub mod report;
pub mod settings;
mod setup_doctor;
pub mod skills;
pub mod store;
pub mod updates;
