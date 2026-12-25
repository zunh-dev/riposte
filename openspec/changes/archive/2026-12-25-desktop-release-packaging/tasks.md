# Tasks

## 1. Desktop Packaging Assets and Scripts

- [x] 1.1 Add `crates/riposte-gui/assets/riposte.desktop` and SHA-256-pinned `scripts/install-zig.sh` (Zig `0.17.1` for Linux `x86_64` and `aarch64`), verified with `shellcheck`.
- [x] 1.2 Add `scripts/package-macos-dmg.sh` producing an ad-hoc signed `Riposte.app` (with bundled `riposte` CLI) inside a verified drag-to-Applications `.dmg`, verified locally on macOS and with `shellcheck`.
- [x] 1.3 Add `scripts/package-linux-desktop.sh` producing `Riposte-linux-<arch>.deb` (`/usr/lib/riposte/` + `/usr/bin/riposte-gui` symlink) and `Riposte-linux-<arch>.AppImage` (SHA-256-pinned `appimagetool` `1.9.1`), verified with `shellcheck` and Linux CI dry-run.

## 2. Release Pipeline Integration

- [x] 2.1 Update `.github/workflows/release.yml` with `try-desktop-macos` and `try-desktop-linux` PR dry-run jobs, `build-desktop` release matrix (`darwin-arm64`, `linux-amd64`, `linux-arm64`), and 8-artifact `checksums.txt` publishing, verified by `actionlint`, `zizmor --offline .github`, and live PR CI runs.

## 3. Documentation and Promo Page

- [x] 3.1 Highlight unsigned macOS `xattr -cr /Applications/Riposte.app` and document macOS `.dmg` and Linux `.AppImage`/`.deb` desktop packages in `README.md`, `docs/gui-architecture.md`, `site/src/home.html`, and `site/src/docs.html`, verified by `mise run docs` and `mise run site-test` (including new assertions in `site/test.mjs`).

## 4. Full Verification

- [x] 4.1 Verify `mise run check`, `mise run gui-check`, `mise run audit`, and all GitHub Actions PR jobs (`CI/Check`, `CI/GUI Check (macOS)`, `Audit`, `Release/Try`, `Release/Try Desktop (macOS)`, `Release/Try Desktop (Linux)`, `Workers Builds`) pass cleanly.

## Workflow follow-up

- Sync `specs/desktop-inbox/spec.md` into `openspec/specs/desktop-inbox/spec.md` and archive `desktop-release-packaging` before opening the final pull request.
