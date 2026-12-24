# Proposal

## Why

On Windows under WSL 2 (such as Ubuntu 24.04 or 26.04 LTS), `xdg-open` and `wslu` (`wslview`) are not installed by default, so pressing `o` to open a pull request URL or a saved weekly report fails unless the user installs `xdg-utils` and writes a manual shell wrapper around Windows `explorer.exe`. Built-in WSL 2 opener fallback makes Riposte work out of the box on WSL 2 with zero manual browser configuration.

## What Changes

- Detect WSL on Linux hosts via `WSL_DISTRO_NAME` or `WSL_INTEROP` in `riposte-app::host` (`HostCapabilities::in_wsl`).
- Extend `SystemTerminalHost::open_pr_url` on WSL Linux hosts so that after Rex (`rex open`), Riposte respects an explicit `BROWSER` override via `xdg-open` when present, otherwise opens the validated canonical GitHub PR URL via `wslview` or Windows `explorer.exe` (treating `explorer.exe` exit status `0` or `1` as success), falling back to `xdg-open` if available when WSL interop is unavailable.
- Extend saved weekly report opening (`riposte-app::report` and `LiveBackend` `UserAction::OpenReport`) on WSL Linux hosts so that after strict canonical path containment verification, Riposte opens the contained local report via `wslview` or `wslpath -w` + Windows `explorer.exe` (accepting exit status `0` or `1`), falling back to `xdg-open` when needed.
- Simplify WSL 2 browser instructions in the website manual and `README.md` to reflect zero-config WSL 2 browser and report opening.

## Capabilities

### New Capabilities

### Modified Capabilities

- `alerts-and-terminals`: Extend validated pull request browser launching with built-in WSL 2 host fallback (`wslview` and Windows `explorer.exe` alongside `xdg-open`).
- `weekly-report`: Extend safe local report opening with built-in WSL 2 host fallback (`wslview` and `wslpath -w` + Windows `explorer.exe` alongside `xdg-open`) strictly after containment verification.

## Impact

- `crates/riposte-app/src/host.rs`: `HostCapabilities::in_wsl`, `HostEnv::resolve_wsl_explorer`, WSL-aware `open_pr_url`, and shared WSL `explorer.exe` helper + unit tests.
- `crates/riposte-app/src/report.rs` and `crates/riposte-app/src/backend.rs`: WSL-aware `open_saved_report_with_env` called from `LiveBackend` after strict containment verification + unit tests.
- `crates/riposte-app/src/demo.rs`: populate `in_wsl: false` on demo `HostCapabilities`.
- `site/src/shared/install.html` and `README.md`: replace manual `wsl-open-browser` wrapper instructions with built-in WSL 2 opener documentation.
- Zero new crate dependencies, zero `unsafe` code, and all subprocess invocations remain argv-only through `ProgramRunner`.
