# Design

## Context

Issue #3 establishes Riposte's configuration system in `crates/riposte-app/src/config.rs` and exposes the first real CLI surface in `crates/riposte/src/main.rs` (`riposte config docs|path|check`). Shared crate boundaries and lint invariants live in `docs/architecture.md`; settings and keybinding rules live in `docs/configuration.md` and `docs/design.md`.

## Goals / Non-Goals

**Goals:**

- Parse TOML via `toml_edit::ImDocument` so every key and value carries exact byte spans converted cleanly to 1-based line numbers without dropping or silently defaulting unknown fields.
- Compute Levenshtein edit distance against the valid schema keys in the current scope to produce actionable `"Did you mean ...?"` hints.
- Model the complete focus-context keymap from `docs/design.md#default-keymap`, validating per-context conflicts, Enter-key reservation, and Editor/Search non-printable constraints before accepting any configuration.
- Provide `ConfigReloader` to check file mtime/content changes on a sub-second polling cadence (<= 1 s), preserve the last good configuration on error, and track newly exposed `finish = "auto"` teams and repositories with a monotonic `exposure_id: u64`.
- Keep all CLI command handlers writing to `&mut dyn std::io::Write` with injectable filesystem/binary checks so tests run without touching real `$HOME` or spawning real shells.

**Non-Goals:**

- Interactive `riposte setup` comment-preserving generation (belongs to #11).
- Terminal rendering of the pinned auto warning banner (belongs to `riposte-tui` #14/#15).

## Decisions

### Span-aware `toml_edit` validation over `serde::Deserialize`

Using `toml_edit::DocumentMut` / `ImDocument` gives direct byte spans for every dotted key, table header, array-of-tables entry, and value. Converting byte offsets to 1-based line numbers ensures unknown keys, duplicate team/repo definitions, malformed durations (`respond_within`), bad `work_hours` / `quiet` ranges, invalid `days_off` dates, and unsafe keybindings always point to the exact line in `config.toml`.

- **Alternative considered:** `serde` with `#[serde(deny_unknown_fields)]`. Rejected because `serde` errors do not provide Levenshtein suggestions across nested tables and lose exact spans for semantic cross-field checks (such as duplicate `[[team]]` keys or keymap collisions).

### Explicit `FocusContext` keymap table

Every action from `docs/design.md#default-keymap` maps to its exact set of active focus contexts (`Board`, `Week`, `Question`, `Picker`, `NotYet`, `GoAhead`, `Stop`, `Editor`, `Search`, `AutoNotice`, `Dialog`). Validation checks:

1. Each key string parses as a single case-sensitive printable character or one of the 11 named keys (`enter`, `space`, `tab`, `backtab`, `up`, `down`, `left`, `right`, `pageup`, `pagedown`, `esc`).
2. `KeyCode::Enter` is permitted only on `main`, `send`, `apply_filter`, and `write_report`.
3. Any action active in `Editor` or `Search` rejects single characters and `KeyCode::Space`, requiring named non-printable keys only.
4. For every `FocusContext`, no two distinct actions may share the same physical key chord.

### Monotonic `finish = "auto"` exposure tracking

`ConfigReloader` stores the last valid `Config`, a `next_exposure_id: u64` counter, and the latest `AutoExposure`. Whenever a valid reload introduces a team set to `finish = "auto"` that was not previously `auto`, or adds a repository to an `auto` team that was not previously covered by `auto`, the reloader increments `exposure_id` and records the newly exposed team keys and repository slugs. Even if an earlier exposure was acknowledged, a later reload adding another `auto` scope receives a strictly newer `exposure_id`.

### Rust-specific concerns

- **No `print_stdout`/`print_stderr`/`exit` lint violations:** `crates/riposte/src/main.rs` writes through `&mut dyn std::io::Write` in testable command functions and returns `std::process::ExitCode` from `main` (using `io::stdout().lock()` / `io::stderr().lock()` only at the binary edge).
- **Zero UI types in `riposte-app`:** `KeyBinding` and `FocusContext` are pure domain types in `riposte-app::config` with zero dependency on `crossterm` or `ratatui`, keeping `riposte-app` frontend-agnostic for both TUI and future GUI crates.

## Risks / Trade-offs

- **Polling-based file reloader vs OS notify crate (`notify`)** → Checking file metadata and content digest on a <= 1 s cadence avoids adding heavy platform-specific filesystem-watcher transitive crates (`notify`, `fsevent-sys`, `inotify`) while supporting symlinked dotfiles cleanly and meeting the 1-second reload requirement deterministically in tests.
