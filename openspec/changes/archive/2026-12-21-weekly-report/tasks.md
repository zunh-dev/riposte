# Tasks

## 1. Deterministic report facts, sandboxed runner, fact-checker, and local persistence (`riposte-app::report`)

- [x] 1.1 Implement `WeeklyReportFacts`, `build_weekly_report_facts`, and `render_facts_only_markdown` (`Shipped`, `Reviewed`, `Stuck`, `Next`) in `crates/riposte-app/src/report.rs`.
- [x] 1.2 Implement `verify_report_draft` verifying PR references, stripping unauthorized URLs, checking numeric and spelled-out English numbers, appending omitted source facts, and sanitizing output with `clean_multiline`.
- [x] 1.3 Implement `generate_weekly_report` enforcing spike `#8` tool-free isolation (`Claude` only, empty `0700` temp cwd, 45 s timeout, deterministic facts-only fallback for `Antigravity`/`Codex`/`Grok` or failures), `save_weekly_report_local` (`0700` dir, `0600` files, symlink rejection, sibling lock, SHA-256 hand-edit `-2.md` versioning), and containment-checked `open_saved_report`, backed by comprehensive unit tests.

## 2. Backend, CLI, and TUI integration (`riposte-app`, `riposte`, `riposte-tui`)

- [x] 2.1 Wire `LiveBackend` and `DemoBackend` for non-blocking `WriteReport` (`Writing` -> final status + reminder clearance), holiday-aware last-working-day reminder evaluation, and safe `OpenReport`.
- [x] 2.2 Add `riposte week [YYYY-WNN] --report [--json] [--demo]` in `crates/riposte/src/main.rs` saving locally and printing sanitized text or JSON.
- [x] 2.3 Render the Report band and all five report states (`Not written yet`, `Writing locally`, `Draft saved`, `Check marked claims`, `Agent unavailable. Facts saved.`), filename, Open report control, and Friday reminder in `crates/riposte-tui/src/week_view.rs`, verified by `crates/riposte-tui/tests/golden_week.rs`.

## 3. Verification

- [x] 3.1 Run `cargo fmt --all`, `mise run check`, and `mise run audit`, verifying strict isolation, zero GitHub writes, zero external report delivery, and zero private names.
