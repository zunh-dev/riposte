#!/bin/sh
# Bumps Riposte's version across Cargo.toml, Cargo.lock, bundled skills, and scripts/install.sh.
# Usage: scripts/bump-version.sh <version> (for example: 0.4.0 or 0.5.0-rc.1)
set -eu

stop() {
  printf '%s\n' "$*" >&2
  exit 1
}

version=${1:-}
version=${version#v}
printf '%s' "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?' ||
  stop "Which version? For example: mise run version 0.4.0"

root=$(git rev-parse --show-toplevel)
cd "$root"

tmp=""
cleanup() {
  if [ -n "$tmp" ]; then
    rm -rf -- "$tmp"
  fi
}
trap cleanup EXIT INT TERM HUP
tmp=$(mktemp -d "${TMPDIR:-/tmp}/riposte-bump.XXXXXX")

awk -v ver="$version" '
  /^\[workspace\.package\]$/ { in_pkg = 1; print; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = ".*"$/ {
    print "version = \"" ver "\""
    updated = 1
    next
  }
  { print }
  END { if (!updated) exit 1 }
' Cargo.toml > "$tmp/Cargo.toml" || stop "failed to update [workspace.package] version in Cargo.toml"
mv "$tmp/Cargo.toml" Cargo.toml

for skill in attack defend fleche riposte; do
  path="skills/$skill/SKILL.md"
  [ -f "$path" ] || stop "missing bundled skill: $path"
  awk -v ver="$version" '
    /^  riposte-version: ".*"$/ {
      print "  riposte-version: \"" ver "\""
      updated = 1
      next
    }
    { print }
    END { if (!updated) exit 1 }
  ' "$path" > "$tmp/SKILL.md" || stop "failed to update riposte-version in $path"
  mv "$tmp/SKILL.md" "$path"
done

awk -v ver="$version" '
  /^RIPOSTE_VERSION="\$\{RIPOSTE_VERSION:-[^}]+\}"$/ {
    print "RIPOSTE_VERSION=\"${RIPOSTE_VERSION:-" ver "}\""
    updated = 1
    next
  }
  { print }
  END { if (!updated) exit 1 }
' scripts/install.sh > "$tmp/install.sh" || stop "failed to update default RIPOSTE_VERSION in scripts/install.sh"
chmod 755 "$tmp/install.sh"
mv "$tmp/install.sh" scripts/install.sh

cargo check --workspace --offline >/dev/null 2>&1 || cargo check --workspace

printf 'Bumped Riposte version to %s across Cargo.toml, Cargo.lock, skills/*/SKILL.md, and scripts/install.sh.\n' "$version"
