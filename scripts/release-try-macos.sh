#!/usr/bin/env bash
# Builds release CLI + Desktop locally and verifies macOS DMG packaging into target/release-try/.
set -euo pipefail

stop() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

if [[ $(uname -s) != Darwin ]]; then
    stop "release-try-macos.sh must run on macOS."
fi
if [[ $(uname -m) != arm64 ]]; then
    stop "release-try-macos.sh requires Apple Silicon (arm64)."
fi

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-15.0}"

root="$(git rev-parse --show-toplevel)"
cd "$root"

version=$(awk '
  /^\[workspace\.package\]$/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = ".*"$/ {
    sub(/^version = "/, "")
    sub(/"$/, "")
    print
    exit
  }
' Cargo.toml)
[[ -n "$version" ]] || stop "Could not parse workspace version from Cargo.toml"

cargo build --release --locked --bin riposte
cargo build --manifest-path crates/riposte-gui/Cargo.toml --release --locked --bin riposte-gui

cli_target="${CARGO_TARGET_DIR:-target}"
gui_target="${CARGO_TARGET_DIR:-crates/riposte-gui/target}"
cli_bin="$cli_target/release/riposte"
gui_bin="$gui_target/release/riposte-gui"

actual_cli="$("$cli_bin" --version)"
[[ "$actual_cli" == "riposte $version" ]] || stop "CLI version '$actual_cli' != 'riposte $version'"
"$cli_bin" list --demo --json | python3 -m json.tool >/dev/null
"$cli_bin" week --demo --json | python3 -m json.tool >/dev/null

output="$cli_target/release-try/Riposte-darwin-arm64.dmg"
scripts/package-macos-dmg.sh \
    --version "$version" \
    --gui-bin "$gui_bin" \
    --cli-bin "$cli_bin" \
    --output "$output"
ls -lh "$output"
