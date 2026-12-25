#!/usr/bin/env bash
# Packages Riposte.app (with the bundled companion riposte CLI) into a verified macOS .dmg.
# Usage: scripts/package-macos-dmg.sh --version <ver> --gui-bin <path> --cli-bin <path> --output <path>
set -euo pipefail

stop() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

if [[ $(uname -s) != Darwin ]]; then
    stop "package-macos-dmg.sh must run on macOS."
fi

version=""
gui_bin=""
cli_bin=""
output=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)
            version="${2:-}"
            shift 2
            ;;
        --gui-bin)
            gui_bin="${2:-}"
            shift 2
            ;;
        --cli-bin)
            cli_bin="${2:-}"
            shift 2
            ;;
        --output)
            output="${2:-}"
            shift 2
            ;;
        *)
            stop "unknown argument: $1"
            ;;
    esac
done

[[ -n "$version" ]] || stop "missing --version"
[[ -x "$gui_bin" ]] || stop "missing executable --gui-bin: $gui_bin"
[[ -x "$cli_bin" ]] || stop "missing executable --cli-bin: $cli_bin"
[[ -n "$output" ]] || stop "missing --output"

root="$(git rev-parse --show-toplevel)"
plist="$root/crates/riposte-gui/assets/Info.plist"
svg="$root/crates/riposte-gui/assets/Riposte.svg"
icon_script="$root/scripts/gui-icon.swift"

[[ -f "$plist" ]] || stop "missing Info.plist: $plist"
[[ -f "$svg" ]] || stop "missing Riposte.svg: $svg"
[[ -f "$icon_script" ]] || stop "missing gui-icon.swift: $icon_script"

actual_gui="$("$gui_bin" --version)"
[[ "$actual_gui" == "riposte-gui $version" ]] || stop "GUI binary version '$actual_gui' != 'riposte-gui $version'"
actual_cli="$("$cli_bin" --version)"
[[ "$actual_cli" == "riposte $version" ]] || stop "CLI binary version '$actual_cli' != 'riposte $version'"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/riposte-dmg.XXXXXX")"
cleanup() {
    rm -rf -- "$tmp"
}
trap cleanup EXIT

stage="$tmp/stage"
app="$stage/Riposte.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Helpers" "$contents/Resources"

iconset="$tmp/Riposte.iconset"
mkdir -p "$iconset"
swift -module-cache-path "$tmp/swift-cache" "$icon_script" "$svg" "$iconset"
iconutil -c icns "$iconset" -o "$contents/Resources/Riposte.icns"

cp "$plist" "$contents/Info.plist"
install -m 755 "$gui_bin" "$contents/MacOS/Riposte"
install -m 755 "$cli_bin" "$contents/Helpers/riposte"

codesign --force --sign - "$contents/Helpers/riposte"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"

[[ "$("$contents/MacOS/Riposte" --version)" == "riposte-gui $version" ]] || stop "signed Riposte binary version check failed"
[[ "$("$contents/Helpers/riposte" --version)" == "riposte $version" ]] || stop "signed bundled riposte binary version check failed"

ln -s /Applications "$stage/Applications"

mkdir -p "$(dirname "$output")"
rm -f -- "$output"
hdiutil create \
    -volname "Riposte" \
    -srcfolder "$stage" \
    -ov \
    -format UDZO \
    "$output" >/dev/null
hdiutil verify "$output" >/dev/null

printf 'Packaged %s\n' "$output"
