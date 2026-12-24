# Tasks

## 1. Host WSL 2 detection and browser launching (`riposte-app::host`)

- [x] 1.1 Add `HostCapabilities::in_wsl` (detected on Linux from `WSL_DISTRO_NAME` or `WSL_INTEROP`), `HostEnv::resolve_wsl_explorer`, and `TerminalHost::host_env` (updating `demo.rs` and `StubHostEnv`), verified by unit tests in `crates/riposte-app/src/host.rs`.
- [x] 1.2 Implement WSL 2 fallback in `SystemTerminalHost::open_pr_url` (`rex open` -> `BROWSER` + `xdg-open` -> `wslview` -> `explorer.exe` accepting exit `0` or `1` -> `xdg-open`) with offline unit tests covering every branch and non-WSL Linux preservation.

## 2. WSL 2 safe local report opening (`riposte-app::report` and `backend`)

- [x] 2.1 Implement `open_saved_report_with_env` in `crates/riposte-app/src/report.rs` (`wslview` -> `wslpath -w` + `explorer.exe` accepting exit `0` or `1` -> `xdg-open` strictly after canonical containment verification) and wire `LiveBackend` `UserAction::OpenReport` in `crates/riposte-app/src/backend.rs`, verified by unit tests covering WSL fallback, `explorer.exe` exit `1` success, and traversal/symlink rejection before spawning any opener.

## 3. Documentation and full verification

- [x] 3.1 Simplify WSL 2 browser opening guidance in `site/src/shared/install.html` and `README.md` (removing the manual `wsl-open-browser` wrapper script now that WSL 2 opens PRs and reports automatically) and verify `node site/build.mjs` + `node site/test.mjs` pass.
- [x] 3.2 Run `mise run check` across the workspace and verify all lint, tests, docs, OpenSpec, and site checks pass with zero warnings.

## Workflow follow-up

- Sync delta specs and archive `wsl2-browser-and-report-openers` into `openspec/specs/` before finalizing the pull request.
