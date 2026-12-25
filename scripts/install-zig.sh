#!/usr/bin/env bash
# Downloads and verifies the pinned Zig 0.17.1 toolchain required to build libghostty-vt on Linux.
# Prints the path to the verified `zig` binary on stdout.
set -euo pipefail

ZIG_VERSION="0.17.1"
ZIG_SHA256_X86_64="3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a"
ZIG_SHA256_AARCH64="a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795"

stop() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

if [[ $(uname -s) != Linux ]]; then
    stop "install-zig.sh targets Linux (macOS uses the prebuilt libghostty-vt XCFramework and needs no Zig)."
fi

case "$(uname -m)" in
    x86_64|amd64)
        arch="x86_64"
        expected_sha="$ZIG_SHA256_X86_64"
        ;;
    aarch64|arm64)
        arch="aarch64"
        expected_sha="$ZIG_SHA256_AARCH64"
        ;;
    *)
        stop "unsupported Linux architecture: $(uname -m)"
        ;;
esac

dest_root="${1:-${XDG_CACHE_HOME:-$HOME/.cache}/riposte-zig}"
install_dir="$dest_root/zig-${arch}-linux-${ZIG_VERSION}"
zig_bin="$install_dir/zig"

if [[ -x "$zig_bin" ]] && [[ "$("$zig_bin" version 2>/dev/null || true)" == "$ZIG_VERSION" ]]; then
    printf '%s\n' "$zig_bin"
    exit 0
fi

tmp="$(mktemp -d "${TMPDIR:-/tmp}/riposte-zig.XXXXXX")"
cleanup() {
    rm -rf -- "$tmp"
}
trap cleanup EXIT

tarball="zig-${arch}-linux-${ZIG_VERSION}.tar.xz"
url="https://ziglang.org/download/${ZIG_VERSION}/${tarball}"

curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --retry-delay 2 -o "$tmp/$tarball" "$url"
printf '%s  %s\n' "$expected_sha" "$tmp/$tarball" | sha256sum -c - >&2

mkdir -p "$dest_root"
tar -xJf "$tmp/$tarball" -C "$tmp"
extracted="$tmp/zig-${arch}-linux-${ZIG_VERSION}"
[[ -x "$extracted/zig" ]] || stop "extracted Zig binary missing at $extracted/zig"

rm -rf -- "$install_dir"
mv "$extracted" "$install_dir"
[[ "$("$zig_bin" version)" == "$ZIG_VERSION" ]] || stop "unexpected Zig version at $zig_bin"

printf '%s\n' "$zig_bin"
