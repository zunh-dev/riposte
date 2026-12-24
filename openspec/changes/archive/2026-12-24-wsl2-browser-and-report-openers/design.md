# Design

## Context

See `proposal.md` for motivation and [`docs/architecture.md`](../../../../docs/architecture.md) for the workspace boundaries, sanctioned `ProgramRunner`, and `TerminalHost` / `HostEnv` abstractions.

Today, `SystemTerminalHost::open_pr_url` (`crates/riposte-app/src/host.rs`) and `open_saved_report` (`crates/riposte-app/src/report.rs`) hardcode `xdg-open` for `HostPlatform::Linux`. On fresh Ubuntu 24.04/26.04 WSL 2 installations, neither `xdg-utils` nor `wslu` (`wslview`) is installed by default, so opening PRs or saved reports fails without manual shell wrappers.

## Goals / Non-Goals

**Goals:**

- Open validated GitHub PR URLs and contained local weekly reports automatically in the Windows host browser/viewer from WSL 2 without requiring `xdg-utils`, `wslu`, or custom shell scripts.
- Respect explicit user overrides (`BROWSER` + `xdg-open`, `wslview`, or Rex `rex open`) when present.
- Preserve all security invariants (strict `PrKey::github_url()` URL construction, strict `validate_report_path_contained` before any subprocess, zero shell spawning, zero `unsafe`, 5 s command timeouts).
- Keep all behavior 100% deterministic in offline tests via `HostEnv` and `ProgramRunner`.

**Non-Goals:**

- Native Windows (`cfg(windows)`) openers or runtime paths (tracked separately outside this change).
- Replacing `xdg-open` on standard non-WSL Linux desktops.

## Decisions

1. **WSL detection on Linux (`HostCapabilities::in_wsl`):**
   - Detect WSL when `platform == HostPlatform::Linux` and either `WSL_DISTRO_NAME` or `WSL_INTEROP` is non-empty after `clean_single_line`.
   - Default `in_wsl: false` (`#[serde(default)]`) so existing serialized `HostCapabilities` payloads and non-WSL tests remain backward-compatible.
   - *Alternative considered:* reading `/proc/version` for `"microsoft"`. Rejected because env-based detection goes cleanly through `HostEnv` without filesystem I/O in `detect_env_capabilities` and both `WSL_DISTRO_NAME` and `WSL_INTEROP` are always set by WSL 2.

2. **Resolving Windows `explorer.exe` via `HostEnv::resolve_wsl_explorer`:**
   - Mirror `HostEnv::resolve_rex_binary`: check `has_binary_on_path("explorer.exe")` first (covers custom WSL automount roots when Windows `PATH` interop is enabled), then fall back to `/mnt/c/Windows/explorer.exe` when executable (covers shells with Windows `PATH` interop stripped).
   - *Alternative considered:* invoking `cmd.exe /c start`. Rejected because `cmd.exe` interprets shell metacharacters and violates our strict argv-only, zero-shell invariant.

3. **Normalizing `explorer.exe` exit status `0 | 1`:**
   - Windows `explorer.exe` exits with status `1` even on a successful URL or file handoff from WSL 2. Treat `status_code == 0 || status_code == 1` as success for `explorer.exe` only (spawn errors and timeouts still fail cleanly).

4. **Launcher fallback order on WSL 2:**
   - **PR URLs (`open_pr_url`):** (1) `rex open <url>` when in Rex, (2) `xdg-open <url>` when both `BROWSER` is non-empty and `xdg-open` is on `PATH`, (3) `wslview <url>` when on `PATH`, (4) `<explorer.exe> <url>`, (5) `xdg-open <url>` when on `PATH` (covers WSLg Linux browsers if Windows interop is disabled).
   - **Saved reports (`open_saved_report_with_env`):** after `validate_report_path_contained`, (1) `wslview <canon_path>` when on `PATH`, (2) `wslpath -w -- <canon_path>` + `<explorer.exe> <win_path>` when `wslpath` and `explorer.exe` are available (requiring `wslpath` exit `0` and non-empty single-line output), (3) `xdg-open <canon_path>` when on `PATH`.
   - `LiveBackend` routes `UserAction::OpenReport` through `self.host.open_local_file(&canon_target)` (or passes `self.host.host_env()` into `open_saved_report_with_env`) so `LiveBackend` unit tests remain isolated from host environment variables. Specifically, adding a small `open_local_file` method on `TerminalHost` (or calling `open_saved_report_with_env` using an injected `&dyn HostEnv` from `SystemTerminalHost`) keeps containment strictly inside `report.rs` while reusing the same WSL `explorer.exe` logic. Choosing `open_saved_report_with_env(..., env: &dyn HostEnv)` plus `TerminalHost::host_env(&self) -> Option<&dyn HostEnv>` keeps `report.rs` owning the entire opener flow and avoids adding a raw-path-opening method onto `TerminalHost` that could be called without containment.

5. **Rust subprocess & safety invariants:**
   - Every invocation (`xdg-open`, `wslview`, `wslpath`, `explorer.exe`) uses `ProgramSpec` + `ProgramRunner` with explicit 5 s timeout (`kill_on_drop` enforced by `SystemProgramRunner`), zero `unsafe`, and sanitized error messages via `clean_single_line`.

## Risks / Trade-offs

- **WSL interop disabled (`interop.enabled=false` in `/etc/wsl.conf`):** `explorer.exe` spawn fails → Mitigation: fall through cleanly to `xdg-open` if available, or return a clear plain-English error with the URL/path to open manually.
- **`wslpath -w` output contains trailing newline or unexpected empty output:** Mitigation: trim whitespace/newlines and reject empty output before invoking `explorer.exe`, falling back to `xdg-open`.
- **Non-WSL Linux regression:** Mitigation: gate the entire WSL launcher chain strictly on `platform == HostPlatform::Linux && in_wsl`; standard Linux continues invoking `xdg-open` directly.
