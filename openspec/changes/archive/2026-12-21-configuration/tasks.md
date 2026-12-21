# Tasks

## 1. Dependencies and configuration schema

- [x] 1.1 Add `toml_edit` and `clap` to workspace dependencies, update `deny.toml` and `docs/architecture.md`, and verify `cargo deny check` passes.
- [x] 1.2 Implement XDG-aware path resolution, full TOML schema parsing (`owners`, `update_bots`, `[agent]`, `[me]`, `[[team]]`, `[[repo]]`, `[alerts]`, `[look]`), and span-accurate diagnostics with Levenshtein spelling suggestions in `crates/riposte-app/src/config.rs`.

## 2. Keymap validation and live reload tracking

- [x] 2.1 Implement focus-context keymap resolution and validation (per-context conflict detection, Enter-key reservation, and Editor/Search non-printable enforcement) in `crates/riposte-app/src/config.rs`.
- [x] 2.2 Implement `ConfigReloader` with live change detection, last-valid fallback on reload error, and monotonic `exposure_id` tracking for newly exposed `finish = "auto"` teams and repositories.
- [x] 2.3 Add unit tests covering the verbatim complete TOML example extracted from `docs/configuration.md`, typo suggestions, keymap rules, provider precedence, and live reload exposure diffs.

## 3. Configuration CLI commands and verification

- [x] 3.1 Implement `riposte config docs`, `riposte config path`, and `riposte config check` in `crates/riposte/src/main.rs` with `&mut dyn Write` testability and deterministic exit codes (`0`, `1`, `2`, `3`, `130`).
- [x] 3.2 Run `mise run check` and `mise run audit` and verify all workspace checks pass.
