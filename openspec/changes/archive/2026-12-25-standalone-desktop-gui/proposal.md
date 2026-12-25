# Proposal

## Why

The desktop Inbox currently assumes users separately install and run the `riposte` CLI before launching `Riposte.app`, has no in-app view for inspecting or installing agent skills and Doctor diagnostics, and has no way to notify desktop users when a newer release is available. Making the desktop app self-contained is Stage 1 toward independent multi-OS GUI distribution.

## What Changes

- **Bundled companion CLI & PATH precedence:** Bundle the matching `riposte` CLI inside the macOS desktop bundle (`Riposte.app/Contents/MacOS/riposte`) and prepend the executable's directory ahead of inherited `PATH` when a bundled `riposte` binary is present, so embedded agents and onboarding work without a separate global CLI installation.
- **Embedded first-run setup onboarding:** When `config.toml` is missing or cannot be loaded on desktop startup, offer an interactive **Run setup** action that launches the bundled `riposte setup` inside an embedded Ghostty terminal pane and automatically enters the live Inbox on exit status `0` (while keeping **Retry**, **Copy command**, **Try demo mode**, and **Quit**).
- **In-app Skills & Doctor status:** Add a **Health** page in desktop Settings showing live `doctor` checks and per-provider skill installation status across all 4 providers (`claude`, `antigravity`, `codex`, `grok`), with a one-click **Install / update skills** action (preserving hand-edited files and keeping demo mode strictly in memory).
- **Opt-out 24-hour read-only update checker:** Add pure SemVer parsing and validated release URL construction (`https://github.com/zunh-dev/riposte/releases/tag/v<version>`), a `[updates]` configuration table (`check = true` by default), a cached read-only release check (at most once every 24 hours via `gh`, plus manual **Check for updates**), a dismissible update banner with validated release-link opening, and zero network calls in `--demo` mode.
- **Local desktop install convenience:** Add a release-bundle helper (`mise run gui-install`) that installs `Riposte.app` (with bundled `riposte` CLI) into `~/Applications/Riposte.app` for dogfooding.

## Capabilities

### New Capabilities

None — all additions extend existing capabilities.

### Modified Capabilities

- `desktop-inbox`: Add standalone bundled CLI & embedded setup onboarding, in-app Skills & Doctor status in Settings, and read-only desktop update checking with validated release-link opening.
- `configuration`: Add `[updates]` (`check = true` default) to the configuration schema and validation rules.

## Impact

- `crates/riposte-core`: New pure `version` module for SemVer parsing, precedence comparison, and validated release URL construction.
- `crates/riposte-app`: New `[updates]` config section (`UpdatesConfig`), read-only release checker + 24-hour `0600` cache file, validated `open_release_url` on `TerminalHost`, and Settings edit/docs updates.
- `crates/riposte-gui`: Prepend bundled CLI directory in `env.rs`, embedded setup terminal flow in `AppShell`, **Health** tab (Doctor + Skills inspect/install) and update-check toggle/button in Settings, dismissible update banner in `board.rs`, and full unit + headless GPUI test coverage.
- `scripts/gui-dev.sh`, `scripts/gui-install.sh`, `mise.toml`: Bundle `riposte` inside `Riposte.app/Contents/MacOS/riposte` and provide `mise run gui-install`.
- `docs/configuration.md`, `docs/security.md`, `docs/gui-architecture.md`: Document `[updates]`, the opt-out read-only release check, and bundled CLI layout.
