#!/usr/bin/env bash
# mise runs this task from crates/riposte-gui.
set -euo pipefail

if [[ $(uname -s) != Darwin ]]; then
    exec cargo run --locked -- "$@"
fi

target=${CARGO_TARGET_DIR:-target}
cargo build --locked --target-dir "$target"
cargo build --manifest-path ../../Cargo.toml --locked --bin riposte
app="$target/debug/Riposte.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
icon="$contents/Resources/Riposte.icns"
if [[ ! -s "$icon" || assets/Riposte.svg -nt "$icon" || ../../scripts/gui-icon.swift -nt "$icon" ]]; then
    mkdir -p "$target/Riposte.iconset"
    swift -module-cache-path "$target/swift-cache" ../../scripts/gui-icon.swift assets/Riposte.svg "$target/Riposte.iconset"
    iconutil -c icns "$target/Riposte.iconset" -o "$icon"
fi
# Finder can still show the previous mark even when the icon on disk is current.
if [[ "$icon" -nt "$app" ]]; then
    touch "$app"
fi
cp assets/Info.plist "$contents/Info.plist"
# Replace the inode so a second build never rewrites a running executable.
cp "$target/debug/riposte-gui" "$contents/MacOS/Riposte.new"
mv "$contents/MacOS/Riposte.new" "$contents/MacOS/Riposte"
cp "../../target/debug/riposte" "$contents/MacOS/riposte.new"
mv "$contents/MacOS/riposte.new" "$contents/MacOS/riposte"
exec "$contents/MacOS/Riposte" "$@"
