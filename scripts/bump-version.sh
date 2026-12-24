#!/bin/sh
# Bumps Riposte's version across Cargo.toml, Cargo.lock, riposte-gui, bundled skills, and scripts/install.sh.
# Usage: scripts/bump-version.sh <version> (for example: 0.4.0 or 0.5.0-rc.1)
set -eu

stop() {
  printf '%s\n' "$*" >&2
  exit 1
}

nl='
'
cr=$(printf '\r')

version=${1:-}
case "$version" in
  *"$nl"*|*"$cr"*) stop "Which version? For example: mise run version 0.4.0" ;;
esac
version=${version#v}
printf '%s\n' "$version" | grep -Eqx '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.(0|[1-9][0-9]*))?' ||
  stop "Which version? For example: mise run version 0.4.0"

root=$(git rev-parse --show-toplevel)
cd "$root"

tmp=""
backup_dir=""
backup_complete=0
committed=0

restore_backups() {
  if [ "$backup_complete" -eq 1 ] && [ "$committed" -eq 0 ] && [ -n "$backup_dir" ] && [ -d "$backup_dir" ]; then
    for rel in Cargo.toml Cargo.lock crates/riposte-gui/Cargo.toml crates/riposte-gui/Cargo.lock crates/riposte-gui/assets/Info.plist scripts/install.sh skills/attack/SKILL.md skills/defend/SKILL.md skills/fleche/SKILL.md skills/riposte/SKILL.md; do
      if [ -f "$backup_dir/$rel" ]; then
        cp -p -- "$backup_dir/$rel" "$rel"
      fi
    done
  fi
}

cleanup() {
  restore_backups
  if [ -n "$tmp" ]; then
    rm -rf -- "$tmp"
  fi
}
trap cleanup EXIT
trap 'cleanup; exit 129' HUP
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

tmp=$(mktemp -d "${TMPDIR:-/tmp}/riposte-bump.XXXXXX")
backup_dir="$tmp/backup"
mkdir -p "$backup_dir/crates/riposte-gui/assets" "$backup_dir/scripts" "$backup_dir/skills/attack" "$backup_dir/skills/defend" "$backup_dir/skills/fleche" "$backup_dir/skills/riposte"

for rel in Cargo.toml Cargo.lock crates/riposte-gui/Cargo.toml crates/riposte-gui/Cargo.lock crates/riposte-gui/assets/Info.plist scripts/install.sh skills/attack/SKILL.md skills/defend/SKILL.md skills/fleche/SKILL.md skills/riposte/SKILL.md; do
  [ -f "$rel" ] || stop "missing expected file: $rel"
  cp -p -- "$rel" "$backup_dir/$rel"
done
backup_complete=1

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
  /^#   RIPOSTE_VERSION           Release version to install \(default: [^)]+\)$/ {
    print "#   RIPOSTE_VERSION           Release version to install (default: " ver ")"
    next
  }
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

awk -v ver="$version" '
  /^\[package\]$/ { in_pkg = 1; print; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = ".*"$/ {
    print "version = \"" ver "\""
    updated = 1
    next
  }
  { print }
  END { if (!updated) exit 1 }
' crates/riposte-gui/Cargo.toml > "$tmp/gui-Cargo.toml" || stop "failed to update [package] version in crates/riposte-gui/Cargo.toml"
mv "$tmp/gui-Cargo.toml" crates/riposte-gui/Cargo.toml

awk -v ver="$version" '
  /<key>CFBundleShortVersionString<\/key><string>[^<]*<\/string>/ {
    print "  <key>CFBundleShortVersionString</key><string>" ver "</string>"
    short_updated = 1
    next
  }
  /<key>CFBundleVersion<\/key><string>[^<]*<\/string>/ {
    print "  <key>CFBundleVersion</key><string>" ver "</string>"
    bundle_updated = 1
    next
  }
  { print }
  END { if (!short_updated || !bundle_updated) exit 1 }
' crates/riposte-gui/assets/Info.plist > "$tmp/Info.plist" || stop "failed to update version in crates/riposte-gui/assets/Info.plist"
mv "$tmp/Info.plist" crates/riposte-gui/assets/Info.plist

cargo check --workspace --offline >/dev/null 2>&1 || cargo check --workspace
cargo update --manifest-path crates/riposte-gui/Cargo.toml --workspace --offline >/dev/null 2>&1 || cargo update --manifest-path crates/riposte-gui/Cargo.toml --workspace

committed=1
printf 'Bumped Riposte version to %s across Cargo.toml, Cargo.lock, crates/riposte-gui, skills/*/SKILL.md, and scripts/install.sh.\n' "$version"
