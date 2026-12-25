# Proposal

## Why

Stage 1 made `riposte-gui` self-contained by bundling the companion `riposte` CLI, adding embedded setup onboarding, in-app Health/Skills diagnostics, and a 24-hour read-only update check. Stage 2 adds reproducible release packaging for macOS (`.dmg`) and Linux (`.AppImage` and `.deb`) so desktop users can install Riposte without building from source, while clearly documenting the unsigned macOS `xattr` step on the promo page and docs.

## What Changes

- **macOS `.dmg` packager (`scripts/package-macos-dmg.sh`):** Assemble an ad-hoc signed `Riposte.app` containing `Contents/MacOS/Riposte` and the bundled `Contents/Helpers/riposte` (preventing case-insensitive APFS filename collisions), `Info.plist`, and `Riposte.icns`, verify both `--version` outputs and `codesign --verify --deep --strict`, pack a drag-to-Applications compressed `.dmg` (`Riposte-darwin-arm64.dmg`), and verify it with `hdiutil verify`.
- **Pinned Linux Zig 0.17.1 helper (`scripts/install-zig.sh`):** Download and verify exact SHA-256 checksums for official Zig `0.17.1` Linux (`x86_64` and `aarch64`) tarballs so `ghostty-vt` compiles reproducibly in CI and locally on Linux.
- **Linux `.AppImage` and `.deb` packager (`scripts/package-linux-desktop.sh` + `crates/riposte-gui/assets/riposte.desktop`):** Build self-contained `Riposte-linux-{amd64,arm64}.AppImage` (using SHA-256-pinned `appimagetool` `1.9.1` with `--appimage-extract-and-run`) and `Riposte-linux-{amd64,arm64}.deb` (using `dpkg-deb --root-owner-group`, placing binaries under `/usr/lib/riposte/` and exposing only `/usr/bin/riposte-gui` so it never collides with a separate `riposte` CLI install).
- **Release workflow integration (`.github/workflows/release.yml`):** Add PR dry-run jobs (`try-desktop-macos`, `try-desktop-linux`) proving both macOS `.dmg` and Linux `.AppImage` / `.deb` packaging end-to-end on real GitHub runners, add `build-desktop` matrix jobs for release tags (`darwin-arm64`, `linux-amd64`, `linux-arm64`), and include all 8 CLI + desktop release artifacts in `checksums.txt`.
- **Docs and promo page updates:** Highlight the unsigned macOS `xattr -cr /Applications/Riposte.app` step and document macOS `.dmg` and Linux `.AppImage`/`.deb` desktop packages across `README.md`, `docs/gui-architecture.md`, `site/src/home.html`, and `site/src/docs.html`.

## Capabilities

### New Capabilities

None — extends existing desktop specification.

### Modified Capabilities

- `desktop-inbox`: Add release packaging behavior for macOS `.dmg` and Linux `.AppImage`/`.deb` artifacts with bundled companion CLI and SHA-256 verification.

## Impact

- `crates/riposte-gui/assets/riposte.desktop`: New Freedesktop launcher entry.
- `scripts/install-zig.sh`, `scripts/package-macos-dmg.sh`, `scripts/package-linux-desktop.sh`: New audited POSIX/bash packaging scripts (`shellcheck`-clean).
- `.github/workflows/release.yml`: Adds desktop dry-run checks on PRs and 5 desktop release artifacts alongside the 3 CLI archives in `publish` + `checksums.txt`.
- `README.md`, `docs/gui-architecture.md`, `site/src/home.html`, `site/src/docs.html`, `site/test.mjs`: Document desktop package formats and prominently highlight macOS `xattr -cr /Applications/Riposte.app`.
