# Proposal

## Why

Issue #3 requires a human-editable, XDG-aware TOML configuration file with span-accurate validation diagnostics, spelling suggestions, live reload detection, safe custom keybinding validation, automatic-finish exposure tracking, and configuration CLI subcommands before workflows and the TUI dashboard can rely on user settings.

## What Changes

- Add XDG-aware configuration path resolution (`$XDG_CONFIG_HOME/riposte/config.toml` or `~/.config/riposte/config.toml`) with explicit override support.
- Implement full TOML parsing and validation matching `docs/configuration.md`, including `[agent]` provider defaults and overrides (`claude`, `antigravity`, `codex`, `grok`), `[me]` working schedule and response target, `[[team]]` tabs, `[[repo]]` local checkouts, `[alerts]`, `[look]`, and `[keys]`.
- Add span-aware unknown-key diagnostics reporting exact file path, 1-based line number, message, and Levenshtein fuzzy spelling suggestions.
- Add focus-context keymap resolution enforcing per-context uniqueness, Enter-key reservation, and non-printable bindings for Editor and Search contexts.
- Add live reload tracking that retains the last valid configuration on reload errors and assigns a stable monotonic exposure identity whenever newly exposed `finish = "auto"` teams or repositories appear.
- Add `riposte config docs`, `riposte config path`, and `riposte config check` CLI commands using `clap` with injectable writers and deterministic exit codes.

## Capabilities

### New Capabilities

- `configuration`: Parses, validates, reloads, and inspects Riposte's TOML configuration, custom keybindings, automatic-finish exposures, and configuration CLI commands.

### Modified Capabilities

None.

## Impact

- Adds `toml_edit` and `clap` dependencies and updates `deny.toml` and `docs/architecture.md`.
- Implements `crates/riposte-app/src/config.rs` and `crates/riposte/src/main.rs` CLI wiring.
- Enables downstream local store, GitHub refresh, multi-agent adapters, and TUI handoff (`#19`) to consume validated configuration and keymaps.
