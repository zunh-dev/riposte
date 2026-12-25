# Tasks

## 1. Pure Release Version Rules (`riposte-core`)

- [x] 1.1 Implement `riposte_core::version::ReleaseVersion` (strict `major.minor.patch[-rc.N]` parsing, SemVer comparison where stable beats pre-release, and validated `github_release_url()`), verified by unit tests in `crates/riposte-core/src/version.rs`.

## 2. Configuration, Host Release URL, and Update Checker (`riposte-app`)

- [x] 2.1 Add `[updates]` (`UpdatesConfig { check: bool }`, default `true`) to `crates/riposte-app/src/config.rs`, expose `updates_check` in `ConfigSnapshot`, document `[updates]` in `docs/configuration.md`, and verify with config parser, unknown-key suggestion, and invalid-type diagnostic tests.
- [x] 2.2 Add validated `open_release_url(&ReleaseVersion)` on `TerminalHost` (`crates/riposte-app/src/host.rs`) reusing the platform/WSL/Rex browser launcher, verified by `RecordingHost` and `SystemTerminalHost` tests.
- [x] 2.3 Implement read-only `crates/riposte-app/src/updates.rs` (`gh api repos/zunh-dev/riposte/releases/latest` via `ProgramRunner`, 24-hour atomic `0600` cache file, `FakeClock` + mock `ProgramRunner` unit tests covering throttling, newer stable detection, malformed tag rejection, and opt-out), and update `docs/security.md` Outbound Data Flows.

## 3. Standalone Desktop Bundle, Embedded Setup, Health Page, and Update UI (`riposte-gui` & scripts)

- [x] 3.1 Update `crates/riposte-gui/src/env.rs` to prepend the executable's bundled CLI directory ahead of inherited `PATH` and resolve the companion `riposte` binary; update `scripts/gui-dev.sh`, add `scripts/gui-install.sh` + `mise run gui-install` in `mise.toml`, update `docs/gui-architecture.md`, and verify bundled precedence with unit tests + `shellcheck`.
- [x] 3.2 Extend `AppShell` in `crates/riposte-gui/src/main.rs` to launch the companion `riposte setup` inside an embedded Ghostty terminal pane on **Run setup**, auto-enter live `Inbox` on exit code `0`, preserve failure output with recovery actions, close active setup terminals on quit, and verify with headless GPUI tests.
- [x] 3.3 Add a **Health** page to desktop Settings (`crates/riposte-gui/src/settings.rs`) displaying Doctor checks and per-provider skill statuses across all 4 providers with one-click **Install / update skills** (preserving hand-edited files; in-memory only in demo mode), plus the `[updates].check` toggle and manual **Check for updates** control; verify with headless GPUI tests.
- [x] 3.4 Wire the 24-hour live-only update check and dismissible update banner (with validated release URL open action) in `crates/riposte-gui/src/{main,board,intents}.rs`, verified by headless GPUI tests confirming banner rendering, dismissal, and zero network checks in demo mode.

## 4. Full Verification

- [x] 4.1 Verify `mise run gui-check`, `mise run check`, and `mise run audit` all pass cleanly across the workspace and desktop package.

## Workflow follow-up

- Sync delta specs into `openspec/specs/` and archive `standalone-desktop-gui` before opening the final pull request.
