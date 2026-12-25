#!/usr/bin/env bash
# Packages standalone Linux desktop artifacts (.AppImage and .deb) bundling riposte-gui and its
# companion riposte CLI binary without colliding with a standalone /usr/bin/riposte installation.
# Usage: scripts/package-linux-desktop.sh --version <ver> --arch <amd64|arm64> --gui-bin <path> --cli-bin <path> --out-dir <dir>
set -euo pipefail

APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_SHA256_AMD64="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
APPIMAGETOOL_SHA256_ARM64="f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158"

stop() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

if [[ $(uname -s) != Linux ]]; then
    stop "package-linux-desktop.sh must run on Linux."
fi

version=""
arch=""
gui_bin=""
cli_bin=""
out_dir=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)
            version="${2:-}"
            shift 2
            ;;
        --arch)
            arch="${2:-}"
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
        --out-dir)
            out_dir="${2:-}"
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
[[ -n "$out_dir" ]] || stop "missing --out-dir"

case "$arch" in
    amd64)
        appimage_arch="x86_64"
        tool_name="appimagetool-x86_64.AppImage"
        tool_sha="$APPIMAGETOOL_SHA256_AMD64"
        ;;
    arm64)
        appimage_arch="aarch64"
        tool_name="appimagetool-aarch64.AppImage"
        tool_sha="$APPIMAGETOOL_SHA256_ARM64"
        ;;
    *)
        stop "unsupported --arch '$arch' (expected amd64 or arm64)"
        ;;
esac

actual_gui="$("$gui_bin" --version)"
[[ "$actual_gui" == "riposte-gui $version" ]] || stop "GUI binary version '$actual_gui' != 'riposte-gui $version'"
actual_cli="$("$cli_bin" --version)"
[[ "$actual_cli" == "riposte $version" ]] || stop "CLI binary version '$actual_cli' != 'riposte $version'"

root="$(git rev-parse --show-toplevel)"
desktop_file="$root/crates/riposte-gui/assets/riposte.desktop"
icon_svg="$root/crates/riposte-gui/assets/Riposte.svg"

[[ -f "$desktop_file" ]] || stop "missing riposte.desktop: $desktop_file"
[[ -f "$icon_svg" ]] || stop "missing Riposte.svg: $icon_svg"

tmp="$(mktemp -d "${TMPDIR:-/tmp}/riposte-linux-pkg.XXXXXX")"
cleanup() {
    rm -rf -- "$tmp"
}
trap cleanup EXIT

mkdir -p "$out_dir"

# 1. Build Debian package (.deb) keeping binaries under /usr/lib/riposte/ so /usr/bin/riposte
#    stays free for standalone CLI/TUI installs while bundled_cli_dir() finds /usr/lib/riposte/riposte.
deb_root="$tmp/deb"
mkdir -p \
    "$deb_root/DEBIAN" \
    "$deb_root/usr/bin" \
    "$deb_root/usr/lib/riposte" \
    "$deb_root/usr/share/applications" \
    "$deb_root/usr/share/icons/hicolor/scalable/apps"

install -m 755 "$gui_bin" "$deb_root/usr/lib/riposte/riposte-gui"
install -m 755 "$cli_bin" "$deb_root/usr/lib/riposte/riposte"
ln -s ../lib/riposte/riposte-gui "$deb_root/usr/bin/riposte-gui"
install -m 644 "$desktop_file" "$deb_root/usr/share/applications/riposte.desktop"
install -m 644 "$icon_svg" "$deb_root/usr/share/icons/hicolor/scalable/apps/riposte.svg"

# Debian sorts `~` before release so `0.7.0~rc.1` < `0.7.0`.
deb_version="${version/-rc./~rc.}"
installed_kb="$(du -sk "$deb_root/usr" | awk '{print $1}')"

cat > "$deb_root/DEBIAN/control" <<EOF
Package: riposte-desktop
Version: ${deb_version}
Section: devel
Priority: optional
Architecture: ${arch}
Installed-Size: ${installed_kb}
Maintainer: Riposte Maintainers <https://github.com/zunh-dev/riposte>
Homepage: https://riposte.zunh.dev
Depends: libc6 (>= 2.39), libfontconfig1, libfreetype6, libxkbcommon0
Recommends: libwayland-client0 | libx11-6, libvulkan1
Description: Pull request inbox with embedded coding agents
 Native desktop Inbox for GitHub pull requests with embedded Ghostty terminals,
 commit-pinned go-ahead verification, and multi-agent workflows across Claude
 Code, Antigravity, Codex, and Grok Build.
EOF
chmod 644 "$deb_root/DEBIAN/control"

deb_path="$out_dir/Riposte-linux-${arch}.deb"
dpkg-deb --build --root-owner-group "$deb_root" "$deb_path" >/dev/null
dpkg-deb --info "$deb_path" >/dev/null
deb_contents="$(dpkg-deb --contents "$deb_path")"
printf '%s\n' "$deb_contents" | grep -Fq './usr/bin/riposte-gui' || stop ".deb missing /usr/bin/riposte-gui"
printf '%s\n' "$deb_contents" | grep -Fq './usr/lib/riposte/riposte' || stop ".deb missing bundled /usr/lib/riposte/riposte"
if printf '%s\n' "$deb_contents" | grep -Eq '\./usr/bin/riposte$'; then
    stop ".deb must not ship /usr/bin/riposte"
fi

# 2. Build universal AppImage using immutable SHA-256-verified appimagetool 1.9.1.
appdir="$tmp/Riposte.AppDir"
mkdir -p \
    "$appdir/usr/bin" \
    "$appdir/usr/share/applications" \
    "$appdir/usr/share/icons/hicolor/scalable/apps"

install -m 755 "$gui_bin" "$appdir/usr/bin/riposte-gui"
install -m 755 "$cli_bin" "$appdir/usr/bin/riposte"
install -m 644 "$desktop_file" "$appdir/riposte.desktop"
install -m 644 "$desktop_file" "$appdir/usr/share/applications/riposte.desktop"
install -m 644 "$icon_svg" "$appdir/riposte.svg"
install -m 644 "$icon_svg" "$appdir/.DirIcon"
install -m 644 "$icon_svg" "$appdir/usr/share/icons/hicolor/scalable/apps/riposte.svg"

cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
export PATH="$HERE/usr/bin:${PATH:-/usr/bin:/bin}"
exec "$HERE/usr/bin/riposte-gui" "$@"
EOF
chmod 755 "$appdir/AppRun"

tool_cache="${XDG_CACHE_HOME:-$HOME/.cache}/riposte-appimagetool"
mkdir -p "$tool_cache"
tool_path="$tool_cache/${APPIMAGETOOL_VERSION}-${tool_name}"
if [[ ! -x "$tool_path" ]] || ! printf '%s  %s\n' "$tool_sha" "$tool_path" | sha256sum -c - >/dev/null 2>&1; then
    tool_url="https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/${tool_name}"
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --retry-delay 2 -o "$tmp/$tool_name" "$tool_url"
    printf '%s  %s\n' "$tool_sha" "$tmp/$tool_name" | sha256sum -c - >&2
    chmod 755 "$tmp/$tool_name"
    mv "$tmp/$tool_name" "$tool_path"
fi

appimage_path="$out_dir/Riposte-linux-${arch}.AppImage"
ARCH="$appimage_arch" "$tool_path" --appimage-extract-and-run --no-appstream "$appdir" "$appimage_path" >&2
chmod 755 "$appimage_path"

appimage_ver="$("$appimage_path" --appimage-extract-and-run --version)"
[[ "$appimage_ver" == "riposte-gui $version" ]] || stop "AppImage version '$appimage_ver' != 'riposte-gui $version'"

printf 'Packaged %s and %s\n' "$deb_path" "$appimage_path"
