## ADDED Requirements

### Requirement: Desktop release packages

Release builds SHALL produce standalone desktop artifacts alongside CLI archives, each bundling a version-matched companion `riposte` binary and recorded in `checksums.txt`: an ad-hoc signed macOS Apple Silicon `.dmg`, and Linux `amd64` and `arm64` `.AppImage` and `.deb` packages that install `riposte-gui` without overwriting an existing standalone `riposte` CLI binary.

#### Scenario: macOS DMG packages app bundle and companion CLI

- **WHEN** the macOS desktop release packager runs for version `X.Y.Z`
- **THEN** it produces a verified `Riposte-darwin-arm64.dmg` containing an ad-hoc signed `Riposte.app` with matching `Riposte` and `riposte` executables reporting `X.Y.Z` and an `Applications` symlink

#### Scenario: Linux packages bundle companion CLI without colliding on PATH

- **WHEN** the Linux desktop release packager runs for `amd64` or `arm64`
- **THEN** it produces an executable `Riposte-linux-<arch>.AppImage` and `Riposte-linux-<arch>.deb` containing `riposte-gui`, its companion `riposte` binary, the `.desktop` entry, and the SVG icon
- **AND** installing the `.deb` exposes `riposte-gui` on `/usr/bin` without creating or overwriting `/usr/bin/riposte`
