# Proposal

## Why

Issue #11 completes Milestone 0.2 by providing first-run discovery and comment-preserving configuration setup (`riposte setup`) plus comprehensive workstation, multi-agent, configuration, repository, and skill diagnostics (`riposte doctor`) so getting from install to a working setup stays under two minutes.

## What Changes

- Add read-only 90-day recent PR discovery to `GitHubReader` (`GhCliReader` + `FixtureReader`) in `crates/riposte-app/src/github.rs` guarded by `ReadOnlyQuery`.
- Implement `riposte setup` discovery, TOML generation, comment-preserving symlink-safe append, preview-and-confirm persistence (`0700`/`0600`), and embedded skill install offer in `crates/riposte-app/src/setup_doctor.rs` (re-exported via `riposte_app::flows`).
- Implement `riposte doctor` checks covering `gh` binary/auth, `git`, `rex` (PATH and bundled macOS path) + `REX_BLOCK`, all 4 agent CLIs (binary, auth, `tmux` gating for Grok, print-report capability), TOML config validity, local `[[repo]]` git folders, `finish = "auto"` highlights, and skill version alignment.
- Wire `riposte setup` and `riposte doctor` into `crates/riposte/src/main.rs` with deterministic exit codes (`0`, `1`, `3`).

## Capabilities

### New Capabilities

- `setup-and-doctor`: Read-only first-run discovery and comment-preserving symlink-safe setup plus comprehensive environment, agent, config, and skill diagnostics.

### Modified Capabilities

None.

## Impact

- Extends `crates/riposte-app/src/github.rs` with strictly read-only 90-day PR discovery.
- Adds `crates/riposte-app/src/setup_doctor.rs` re-exported from `crates/riposte-app/src/flows.rs`.
- Updates `crates/riposte/src/main.rs` with `setup` and `doctor` subcommands.
