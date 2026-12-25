#!/usr/bin/env bash
# mise runs this task from crates/riposte-gui.
# Builds a release Riposte.app bundle (with the companion riposte CLI) and installs it into
# ~/Applications/Riposte.app (or $RIPOSTE_APP_DIR/Riposte.app).
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    echo "gui-install currently builds a macOS .app bundle. On Linux, build riposte-gui directly with cargo build --release --locked." >&2
    exit 1
fi

target=${CARGO_TARGET_DIR:-target}
install_root=${RIPOSTE_APP_DIR:-"$HOME/Applications"}
app="$install_root/Riposte.app"
contents="$app/Contents"

cargo build --release --locked --target-dir "$target"
cargo build --manifest-path ../../Cargo.toml --release --locked --bin riposte

mkdir -p "$contents/MacOS" "$contents/Helpers" "$contents/Resources"
icon="$contents/Resources/Riposte.icns"
if [[ ! -s "$icon" || assets/Riposte.svg -nt "$icon" || ../../scripts/gui-icon.swift -nt "$icon" ]]; then
    mkdir -p "$target/Riposte.iconset"
    swift -module-cache-path "$target/swift-cache" ../../scripts/gui-icon.swift assets/Riposte.svg "$target/Riposte.iconset"
    iconutil -c icns "$target/Riposte.iconset" -o "$icon"
fi
cp assets/Info.plist "$contents/Info.plist"

# Replace inodes atomically and keep the companion CLI under Contents/Helpers so
# Riposte and riposte never collide on case-insensitive APFS volumes.
cp "$target/release/riposte-gui" "$contents/MacOS/Riposte.new"
mv "$contents/MacOS/Riposte.new" "$contents/MacOS/Riposte"
cp "../../target/release/riposte" "$contents/Helpers/riposte.new"
mv "$contents/Helpers/riposte.new" "$contents/Helpers/riposte"

if command -v codesign >/dev/null 2>&1; then
    codesign --force --sign - "$contents/Helpers/riposte" >/dev/null 2>&1
    codesign --force --sign - "$app" >/dev/null 2>&1
fi
touch "$app"

printf 'Installed %s (with bundled riposte CLI).\n' "$app"
