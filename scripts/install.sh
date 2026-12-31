#!/bin/sh
# Downloads, verifies with SHA-256, and installs the Riposte release binary.
#
# Environment overrides:
#   RIPOSTE_VERSION           Release version to install (default: 0.11.0)
#   RIPOSTE_INSTALL_DIR       Target directory (default: $HOME/.local/bin)
#   RIPOSTE_REPO              GitHub repository slug (default: zunh-dev/riposte)
#   RIPOSTE_DOWNLOAD_BASE_URL Optional https:// or file:// base URL override
set -eu

RIPOSTE_VERSION="${RIPOSTE_VERSION:-0.11.0}"

stop() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

warn() {
  printf 'warning: %s\n' "$*" >&2
}

nl='
'
cr=$(printf '\r')

reject_multiline() {
  label="$1"
  value="$2"
  case "$value" in
    *"$nl"*|*"$cr"*)
      stop "invalid $label (must be a single line)"
      ;;
  esac
}

tmp=""
staged_path=""
cleanup() {
  if [ -n "$staged_path" ]; then
    rm -f -- "$staged_path"
  fi
  if [ -n "$tmp" ]; then
    rm -rf -- "$tmp"
  fi
}
trap cleanup EXIT
trap 'cleanup; exit 129' HUP
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

reject_multiline "RIPOSTE_VERSION" "$RIPOSTE_VERSION"
version="${RIPOSTE_VERSION#v}"
printf '%s\n' "$version" | grep -Eqx '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-((0|[1-9][0-9]*)|[0-9]*[A-Za-z-][0-9A-Za-z-]*)(\.((0|[1-9][0-9]*)|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*)?' ||
  stop "invalid RIPOSTE_VERSION '$RIPOSTE_VERSION' (expected SemVer such as 0.4.0)"

repo="${RIPOSTE_REPO:-zunh-dev/riposte}"
reject_multiline "RIPOSTE_REPO" "$repo"
printf '%s\n' "$repo" | grep -Eqx '[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+' ||
  stop "invalid RIPOSTE_REPO '$repo' (expected owner/repo)"

if [ -n "${RIPOSTE_INSTALL_DIR:-}" ]; then
  install_dir="$RIPOSTE_INSTALL_DIR"
elif [ -n "${HOME:-}" ]; then
  install_dir="$HOME/.local/bin"
else
  stop "cannot determine install directory; set HOME or RIPOSTE_INSTALL_DIR"
fi
reject_multiline "RIPOSTE_INSTALL_DIR" "$install_dir"

raw_os=$(uname -s)
case "$raw_os" in
  Darwin) os="darwin" ;;
  Linux)  os="linux" ;;
  *)
    stop "unsupported OS '$raw_os'. Prebuilt binaries support macOS (Apple Silicon / arm64) and Linux (amd64, arm64, glibc)."
    ;;
esac

raw_arch=$(uname -m)
case "$raw_arch" in
  arm64|aarch64) arch="arm64" ;;
  x86_64|amd64)  arch="amd64" ;;
  *)
    stop "unsupported CPU architecture '$raw_arch'. Prebuilt binaries support arm64 and amd64."
    ;;
esac

if [ "$os" = "darwin" ] && [ "$arch" = "amd64" ]; then
  stop "prebuilt macOS binaries require Apple Silicon (arm64). Build from source with Cargo if needed."
fi

if [ "$os" = "linux" ] && command -v ldd >/dev/null 2>&1; then
  if ldd --version 2>&1 | grep -qi musl; then
    warn "detected musl libc; prebuilt Linux binaries target glibc. Build from source with Cargo if needed."
  fi
fi

archive="riposte-${os}-${arch}.tar.gz"
allow_local_file=0
if [ -n "${RIPOSTE_DOWNLOAD_BASE_URL:-}" ]; then
  reject_multiline "RIPOSTE_DOWNLOAD_BASE_URL" "$RIPOSTE_DOWNLOAD_BASE_URL"
  base_url="${RIPOSTE_DOWNLOAD_BASE_URL%/}"
  case "$base_url" in
    https://*) ;;
    file:///*) allow_local_file=1 ;;
    *)
      stop "refusing insecure RIPOSTE_DOWNLOAD_BASE_URL '$base_url' (only https:// or local file:/// overrides are allowed)"
      ;;
  esac
else
  base_url="https://github.com/${repo}/releases/download/v${version}"
fi

fetch() {
  url="$1"
  dest="$2"
  case "$url" in
    file:///*)
      [ "$allow_local_file" -eq 1 ] || stop "refusing file:// URL without explicit RIPOSTE_DOWNLOAD_BASE_URL"
      local_src="${url#file://}"
      [ -f "$local_src" ] || stop "local fixture not found: $local_src"
      cp -- "$local_src" "$dest" || stop "failed to copy $local_src"
      return 0
      ;;
    https://*) ;;
    *)
      stop "refusing non-HTTPS download URL: $url"
      ;;
  esac

  if command -v curl >/dev/null 2>&1; then
    curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL -o "$dest" "$url" ||
      stop "failed to download $url"
  else
    stop "curl is required for HTTPS-only downloads (with HTTPS-only redirect enforcement)"
  fi
}

sha256_file() {
  file="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print tolower($1)}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print tolower($1)}'
  else
    stop "neither shasum nor sha256sum is available for SHA-256 verification"
  fi
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/riposte-install.XXXXXX")
archive_path="$tmp/$archive"
checksums_path="$tmp/checksums.txt"

printf 'Downloading Riposte v%s (%s/%s)...\n' "$version" "$os" "$arch"
fetch "${base_url}/${archive}" "$archive_path"
fetch "${base_url}/checksums.txt" "$checksums_path"

matches=$(awk -v target="$archive" '
  NF == 2 && ($2 == target || $2 == "*" target || $2 == "./" target) {
    print tolower($1)
  }
' "$checksums_path")

match_count=$(printf '%s\n' "$matches" | awk 'NF > 0 { n++ } END { print n + 0 }')
[ "$match_count" -eq 1 ] ||
  stop "checksums.txt must contain exactly one entry for $archive (found $match_count)"

expected_sha=$(printf '%s' "$matches" | tr -d '\r\n')
printf '%s\n' "$expected_sha" | grep -Eqx '[0-9a-f]{64}' ||
  stop "malformed SHA-256 digest for $archive in checksums.txt"

actual_sha=$(sha256_file "$archive_path" | tr -d '\r\n')
printf '%s\n' "$actual_sha" | grep -Eqx '[0-9a-f]{64}' ||
  stop "failed to compute SHA-256 digest for $archive"

[ "$actual_sha" = "$expected_sha" ] ||
  stop "SHA-256 mismatch for $archive (expected $expected_sha, got $actual_sha)"

tar -tzf "$archive_path" > "$tmp/tar-list.txt" || stop "failed to inspect archive $archive"
entry_count=0
while IFS= read -r entry; do
  entry_count=$((entry_count + 1))
  case "$entry" in
    /*|*../*|*/..|..)
      stop "refusing archive with unsafe path entry: $entry"
      ;;
  esac
  normalized="${entry#./}"
  [ "$normalized" = "riposte" ] ||
    stop "refusing archive with unexpected entry: $entry"
done < "$tmp/tar-list.txt"

[ "$entry_count" -eq 1 ] ||
  stop "refusing archive with $entry_count entries (expected exactly 1: riposte)"

extract_dir="$tmp/extract"
mkdir -p "$extract_dir"
tar -xzf "$archive_path" -C "$extract_dir" || stop "failed to extract $archive"

candidate="$extract_dir/riposte"
[ -f "$candidate" ] && [ ! -L "$candidate" ] ||
  stop "extracted riposte is missing or not a regular file"
chmod 755 "$candidate"

expected_version="riposte $version"
installed_version=$("$candidate" --version) ||
  stop "downloaded binary failed verification (--version exited non-zero); existing installation unchanged"
[ "$installed_version" = "$expected_version" ] ||
  stop "downloaded binary reported '$installed_version', expected '$expected_version'; existing installation unchanged"

mkdir -p "$install_dir"
if [ -d "$install_dir/riposte" ]; then
  stop "refusing to install over existing directory: $install_dir/riposte"
fi
staged_path=$(mktemp "${install_dir}/riposte.install.XXXXXX")
install -m 755 "$candidate" "$staged_path"
mv -f -- "$staged_path" "$install_dir/riposte"
staged_path=""

printf 'Installed %s at %s/riposte\n' "$installed_version" "$install_dir"

case ":${PATH:-}:" in
  *":$install_dir:"*) ;;
  *)
    printf '\nAdd %s to your PATH:\n  export PATH="%s:%sPATH"\n' "$install_dir" "$install_dir" '$'
    ;;
esac
