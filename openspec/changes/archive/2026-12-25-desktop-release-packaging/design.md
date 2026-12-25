# Design

## Context

See `proposal.md` for motivation and [`docs/gui-architecture.md`](../../../../docs/gui-architecture.md) plus [`docs/security.md`](../../../../docs/security.md) for existing desktop and release security invariants. Stage 1 made `riposte-gui` self-contained by prepending its sibling `riposte` binary ahead of inherited `PATH`. Stage 2 packages that standalone layout cleanly for macOS and Linux.

## Goals / Non-Goals

**Goals:**

- Package macOS Apple Silicon `Riposte-darwin-arm64.dmg` with drag-to-Applications UX and zero extra build tools beyond macOS Xcode CLT (`swift`, `iconutil`, `codesign`, `hdiutil`).
- Package Linux `amd64` and `arm64` `.AppImage` and `.deb` artifacts using SHA-256-pinned Zig `0.17.1` and `appimagetool` `1.9.1`, with built-in `dpkg-deb` (zero extra Cargo tools).
- Prove both macOS and Linux desktop packaging inside `.github/workflows/release.yml` PR dry-run jobs before merging.
- Document unsigned macOS Gatekeeper clearance (`xattr -cr /Applications/Riposte.app`) prominently on the promo page and docs.

**Non-Goals:**

- Apple Developer ID signing and notarization (deferred until an Apple Developer account is configured; the `.dmg` packaging step is structured so signing/notarization plugs in cleanly later).
- Windows GUI Prove-First spike and Windows `.exe`/`.zip` packaging (Stage 3).
- Flatpak or Snap distribution (sandboxing conflicts with spawning host `git`, `gh`, and coding agent CLIs).

## Decisions

### 1. Keep `.deb` desktop binaries under `/usr/lib/riposte/`

- **Choice:** Install `riposte-gui` and its companion `riposte` binary into `/usr/lib/riposte/` inside `Riposte-linux-<arch>.deb` and symlink only `/usr/bin/riposte-gui -> /usr/lib/riposte/riposte-gui`.
- **Rationale:** On Linux, `std::env::current_exe()` resolves `/proc/self/exe` to `/usr/lib/riposte/riposte-gui`, so `bundled_cli_dir()` automatically discovers `/usr/lib/riposte/riposte` ahead of inherited `PATH` while `/usr/bin/riposte` stays untouched for users who install or upgrade the CLI/TUI independently.

### 2. Pin Zig `0.17.1` and `appimagetool` `1.9.1` by exact SHA-256

- **Choice:** Download official `ziglang.org` Zig `0.17.1` tarballs and `AppImage/appimagetool` immutable release `1.9.1` binaries, verifying exact SHA-256 digests before extraction or execution, and run `appimagetool` with `--appimage-extract-and-run` (avoiding FUSE requirements inside CI runners).
- **Rationale:** Preserves Riposte's supply-chain verification invariant (`docs/security.md`), avoids rolling `continuous` tags that can silently break checksums, and keeps root `mise.toml` free of Zig for macOS and CLI-only contributors.

### 3. Build Linux desktop artifacts on `ubuntu-24.04` and `ubuntu-24.04-arm`

- **Choice:** Reuse the same Ubuntu 24.04 (`glibc 2.39+`) GitHub runners already used by CLI release builds, installing only the minimal GPUI Wayland/X11/Vulkan/fontconfig/xkbcommon dev packages (`libfontconfig1-dev`, `libfreetype-dev`, `libwayland-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libxcb1-dev`, `libx11-dev`, `libx11-xcb-dev`, `libvulkan-dev`).
- **Rationale:** Keeps runner images consistent across CLI and GUI, passes `zizmor --offline .github` without unpinned container tags, and builds both `amd64` and `arm64` natively in parallel.

### 4. Highlight `xattr -cr /Applications/Riposte.app` clearly without breaking `v0.6.4` release links

- **Choice:** Document the standalone desktop packages (macOS `.dmg` with prominent `xattr -cr /Applications/Riposte.app` command and Linux `.AppImage` / `.deb`) in `README.md`, `docs/gui-architecture.md`, `site/src/home.html`, and `site/src/docs.html` while keeping existing `v0.6.4` CLI archive links intact and avoiding dead download URLs before the first desktop release tag is cut.

## Risks / Trade-offs

- **[Risk] First Linux `ghostty-vt` + GPUI compile on GitHub Actions could uncover a missing native `-dev` header** → Mitigation: Run `try-desktop-linux` on real `ubuntu-24.04` directly inside this PR so any missing header is caught and fixed before merging.
- **[Risk] `publish` checksum count mismatch if a matrix entry changes** → Mitigation: Explicitly assert 8 checksums (`3` CLI `.tar.gz` + `1` macOS `.dmg` + `2` Linux `.AppImage` + `2` Linux `.deb`) in `publish`.
