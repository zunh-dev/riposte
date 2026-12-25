# Design

## Context

See `proposal.md` for motivation and [`docs/architecture.md`](../../../../docs/architecture.md) plus [`docs/gui-architecture.md`](../../../../docs/gui-architecture.md) for the workspace boundaries and desktop architecture. This design covers the cross-cutting decisions for Stage 1 standalone desktop capabilities while preserving `riposte-core` purity, `unsafe_code = "forbid"`, zero new dependencies, and Riposte's strict URL and subprocess invariants.

## Goals / Non-Goals

**Goals:**

- Make `Riposte.app` self-contained without requiring a separate global `riposte` CLI install.
- Provide frictionless first-run onboarding inside the desktop window by reusing `riposte setup` in an embedded Ghostty pane.
- Surface live Doctor diagnostics and managed Skills inspect/install inside Settings while keeping demo mode strictly in memory.
- Provide an opt-out, 24-hour throttled, read-only release version check with zero new HTTP dependencies and strictly validated release URLs.

**Non-Goals:**

- Packaged `.dmg`, Linux AppImage/`.deb`, or Windows installer release jobs (Stage 2 and Stage 3).
- In-app self-replacing binary auto-updater (deferred until signed/notarized packages exist).
- Reimplementing `riposte setup`'s interactive repository/team discovery wizard as custom GPUI forms.

## Decisions

### 1. Bundle the companion `riposte` binary alongside `Riposte`

- **Choice:** Copy the workspace `riposte` binary into `Riposte.app/Contents/MacOS/riposte` in `scripts/gui-dev.sh` and `scripts/gui-install.sh`. In `crates/riposte-gui/src/env.rs`, check the directory containing `std::env::current_exe()` for a sibling `riposte` executable and prepend that directory ahead of inherited `PATH` when present.
- **Rationale:** Guarantees embedded agents always run the exact version-matched `riposte` CLI even when no global CLI is installed, avoids coupling `crates/riposte-gui` to Ratatui, and extends cleanly to Linux (`$APPDIR/usr/bin/riposte`) and Windows (`riposte.exe` next to `Riposte.exe`, where a GUI-subsystem binary cannot cleanly serve console CLI output).
- **Alternative considered:** Folding CLI subcommands into a single multi-call `riposte-gui` binary — rejected because of Windows subsystem console attachment constraints and larger crate coupling.

### 2. Embedded Ghostty terminal for first-run `riposte setup`

- **Choice:** Extend `AppShell`'s `Startup` state to launch `ProgramSpec::new(bundled_riposte).arg("setup")` inside a `TerminalState::local` pane, honoring the same OSC 52 disablement, `OSC7577_TOKEN` scrub, and `ShellIntegration::None` options as agent sessions. On `TerminalEvent::Exited(status)` with `status.code() == Some(0)`, automatically trigger `retry_live()` to transition into `Inbox`. On quit while setup is active, `AppShell::close_panes` explicitly calls `TerminalState::close` to avoid orphaned child processes.
- **Rationale:** Reuses every single safety check, symlink handling, and interactive prompt already verified in `riposte setup` with minimal UI surface.

### 3. Pure SemVer + validated release URL in `riposte-core`, read-only `gh api` check + `0600` cache in `riposte-app`

- **Choice:**
  - Add `crates/riposte-core/src/version.rs` defining `ReleaseVersion` (strict `major.minor.patch[-rc.N]` parser, SemVer ordering where stable `0.7.0 > 0.7.0-rc.1`, and `github_release_url()` returning `https://github.com/zunh-dev/riposte/releases/tag/v<version>`).
  - Add `[updates]` (`UpdatesConfig { check: bool }`, default `true`) to `crates/riposte-app/src/config.rs`, `ConfigSnapshot`, and `docs/configuration.md`.
  - Add `crates/riposte-app/src/updates.rs` that executes read-only `gh api repos/zunh-dev/riposte/releases/latest` exclusively through `ProgramRunner` (short 5s timeout, `kill_on_drop(true)`), parses only `tag_name` via `ReleaseVersion::parse` (ignoring untrusted `html_url` and rejecting pre-releases unless already running a pre-release or comparing cleanly — specifically comparing against `latest` stable release), and caches `{ checked_at_epoch_secs, latest_version }` atomically with `0600` permissions in the Riposte data directory (`update-check.json`) so automatic checks run at most once per 24 hours.
  - Add `open_release_url(&ReleaseVersion)` on `TerminalHost` (reusing the same platform/WSL/Rex browser launcher as `open_pr_url`) so no arbitrary URL string can ever reach the OS browser launcher.
- **Rationale:** Zero new crate dependencies, strictly read-only through the existing sanctioned `ProgramRunner` boundary, deterministic testing with `FakeClock` and mock `ProgramRunner`, and zero SQLite schema migration or WAL contention.

### 4. In-app Settings Health page (Doctor + Skills)

- **Choice:** Add a `Health` page to desktop Settings (`crates/riposte-gui/src/settings.rs`) that runs `run_doctor` and `inspect_skills` asynchronously on the Tokio runtime using `DesktopProgramRunner` and `DesktopAgentEnvProbe`. Provide an explicit **Install / update skills** button running `install_skills(..., yes: false, |_, _| Ok(false))` so missing/outdated managed skills install cleanly while hand-edited files are preserved untouched and clearly reported. In demo mode, return deterministic in-memory Health & Skills data without touching disk or running subprocesses.
- **Rationale:** Prevents blocking GPUI's main thread during `gh`/`agent` auth probes, protects user hand-edits by default, and guarantees demo mode performs zero disk or subprocess I/O.

## Risks / Trade-offs

- **[Risk] `gh` not installed or not authenticated yet when automatic update check fires** → Mitigation: Failures during background automatic checks are silently ignored without disrupting the Inbox or overwriting the last successful version; manual **Check for updates** surfaces a clean sanitized message.
- **[Risk] Setup terminal left running if user quits mid-setup** → Mitigation: `AppShell::close_panes` explicitly calls `TerminalState::close(cx)` on any active setup terminal during shutdown/quit.
- **[Risk] Hand-edited skill files could be overwritten from GUI without a diff prompt** → Mitigation: GUI skill installation passes `yes: false` and a conservative callback returning `Ok(false)` for hand-edited files, updating only missing or outdated managed files and listing any preserved hand-edited paths.
- **[Risk] Outbound release check conflicts with earlier `docs/security.md` wording** → Mitigation: Update `docs/security.md` explicitly to document the opt-out 24-hour read-only release-tag check and `[updates].check = false`.
