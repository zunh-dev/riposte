# Desktop architecture

The [native Inbox](gui-design.md) is a separate Cargo package at [crates/riposte-gui](../crates/riposte-gui/Cargo.toml). Its lockfile, build directory and license policy are isolated from the root workspace. Root checks cover the shared Rust code. Run both suites when changing the boundary.

## Build and verification

Build from a checkout of `main` or install a desktop release artifact (macOS `.dmg`, Linux `.AppImage`, or Linux `.deb` from GitHub Releases, all verified in `checksums.txt`). On Apple Silicon macOS, install [mise](https://mise.jdx.dev) and the Xcode command line tools for Swift and the native build. Review the checkout before trusting its [tool configuration](../mise.toml). The first build needs network access unless dependencies are cached.

```sh
mise trust
mise install
mise run gui-dev -- --demo
mise run gui-dev
mise run gui-install
mise run gui-check
mise run check
```

Use `mise run gui-dev -- --help` for launch options or `mise run gui-dev -- --version` for the desktop package version. Both exit before opening a window.

On macOS, `gui-dev` builds a local `target/debug/Riposte.app` under the desktop package, `gui-install` installs a release `~/Applications/Riposte.app`, and `scripts/package-macos-dmg.sh` packs a verified drag-to-Applications `Riposte-darwin-arm64.dmg`. All three place the companion `riposte` CLI at `Contents/Helpers/riposte` (avoiding `Riposte` vs `riposte` case-insensitive APFS collisions) and prepend `Contents/Helpers` ahead of external `PATH` entries, render the vector icon with AppKit using the Swift toolchain, pack the sizes with `iconutil`, and ad-hoc sign inside-out (`Contents/Helpers/riposte` then `Riposte.app`). Because release `.dmg` builds are ad-hoc signed rather than notarized with an Apple Developer ID, macOS users clear Gatekeeper quarantine once after copying to `/Applications`: `xattr -cr /Applications/Riposte.app`.

On Linux (`x86_64` and `aarch64`, glibc 2.39+), `scripts/install-zig.sh` downloads and SHA-256-verifies official Zig `0.17.1` so `ghostty-vt-sys` compiles `libghostty-vt` reproducibly alongside the native Wayland/X11/Vulkan/FreeType/Fontconfig development headers. `scripts/package-linux-desktop.sh` produces both a portable `Riposte-linux-<arch>.AppImage` (using SHA-256-pinned `appimagetool` `1.9.1`) and a Debian/Ubuntu `Riposte-linux-<arch>.deb` placing both binaries under `/usr/lib/riposte/` and exposing only `/usr/bin/riposte-gui` so it never collides with a separate standalone `/usr/bin/riposte` CLI installation.

Live mode shares the CLI's configuration and SQLite paths. When `config.toml` is missing or cannot be loaded, the desktop window offers **Run setup** inside an embedded Ghostty terminal using the bundled `riposte` CLI (automatically entering the live Inbox when setup exits `0`), **Health** diagnostics and skill installation inside Settings, and an opt-out 24-hour read-only release check (`[updates].check`). The desktop checks run formatting, Clippy, GPUI tests, a locked build and Cargo Deny. Demo mode uses only `DemoBackend` and Ghostty fixtures, makes no network update checks, and keeps Settings and Health strictly in memory. Its weekly report opens from memory. The live opener validates a saved local path.

The [Prove-First entry](architecture.md#prove-first) records the platform dependencies. For offline macOS builds cache Cargo sources and set `GHOSTTY_RELEASE_DIR` to the absolute directory containing `ghostty-vt-1.0.1.xcframework.zip`. The pinned SHA-256 is `c0f9631277f726154c8f521954d17cdc41aac4626fc0df8cf925a19ee58e829b`. Use `CARGO_NET_OFFLINE=true` for the build once cached. The advisory database needs its own cache. macOS needs no Zig. Linux and Windows MSVC need the pinned source, Zig 0.17.1 (`scripts/install-zig.sh` on Linux) and system dependencies.

The [GUI policy](../crates/riposte-gui/deny.toml) adds BSD-2-Clause, BSD-3-Clause, ISC, 0BSD, CC0-1.0, MPL-2.0, CDLA-Permissive-2.0 and Apache-2.0 with the LLVM exception to the root licenses. OFL-1.1 is allowed only for the bundled JetBrains Mono package. Monitor the transitive `block 0.1.6` future-compatibility warning.

## Ownership and failure handling

GPUI owns the OS main thread. The window owns an Inbox entity and its watch task. It takes the initial `Arc<DashboardSnapshot>` immediately, awaits changes and skips identical snapshots. A background Tokio runtime dispatches `UserAction` through `UiBackend`. A response and the watch notification can race, so a handoff checks the latest published session identity before mounting. Local selection, filters, drafts, one-shot provider overrides and terminal handles stay in the window.

`SessionHost::System` preserves the CLI and TUI routing. `SessionHost::Embedded` runs the same eligibility, readiness and reservation checks, then requests the adapter's interactive `ProgramSpec`. The terminal receives the program, separate arguments, working directory and environment directly. Shell integration is disabled and `OSC7577_TOKEN` is removed. External display text goes through the shared cleaners. Browser requests carry a validated PR key. The shared store remains the final authority on hold and question revisions.

Settings uses the backend on a GPUI background worker. The editor keeps the original text and the resolved target separate from the draft. Guided edits use `toml_edit` and the shared parser. Live saves reuse the setup lock, hash check and atomic replacement. The normal reloader picks up the result. Demo edits publish a new in-memory snapshot with the same automatic-finish warning rules.

Each PR owns at most one pane. Hidden panes use `set_visible(false)`. The live actor records which sessions it launched so closing an attachment leaves the other host running. Stop targets the exact session. Failure or unexpected exit records recovery state. Confirmed quit calls `TerminalState::close`, settles owned sessions and shuts down the backend. Headless tests exercise focus and decisions. A separate PTY test checks input and waits for an OS lock held by the child to be released.

## Remaining platform work

macOS `.dmg` and Linux `.AppImage`/`.deb` packages are built and verified in `.github/workflows/release.yml`. Apple Developer ID notarization (removing the one-time `xattr -cr /Applications/Riposte.app` step on macOS), a native Windows GUI Prove-First spike and Windows installer/WinGet distribution, and live provider checks on each supported OS remain follow-ups. Existing Rex sessions follow the shared attach path. An explicit Rex launch mode and detached terminal persistence across desktop restarts remain follow-ups.
