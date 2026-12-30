#!/bin/sh
# Releases what is on main: verifies versions and CI are green, pushes a signed tag, and watches the release workflow.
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
  *"$nl"*|*"$cr"*) stop "Which version? For example: mise run release 0.4.0" ;;
esac
version=${version#v}
printf '%s\n' "$version" | grep -Eqx '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.(0|[1-9][0-9]*))?' ||
  stop "Which version? For example: mise run release 0.4.0"
tag="v$version"
repo=zunh-dev/riposte

[ "$(git branch --show-current)" = main ] || stop "Releases are made from main."
[ -z "$(git status --porcelain)" ] || stop "There are uncommitted changes."

cargo_version=$(awk '
  /^\[workspace\.package\]$/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = ".*"$/ {
    sub(/^version = "/, "")
    sub(/"$/, "")
    print
    exit
  }
' Cargo.toml)
[ "$cargo_version" = "$version" ] || stop "Cargo.toml workspace version is '${cargo_version:-unset}', expected '$version'. Run: mise run version $version"

gui_version=$(awk '
  /^\[package\]$/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = ".*"$/ {
    sub(/^version = "/, "")
    sub(/"$/, "")
    print
    exit
  }
' crates/riposte-gui/Cargo.toml)
[ "$gui_version" = "$version" ] || stop "crates/riposte-gui/Cargo.toml version is '${gui_version:-unset}', expected '$version'. Run: mise run version $version"

plist_short=$(awk '
  /<key>CFBundleShortVersionString<\/key><string>[^<]*<\/string>/ {
    sub(/^.*<string>/, "")
    sub(/<\/string>.*$/, "")
    print
    exit
  }
' crates/riposte-gui/assets/Info.plist)
[ "$plist_short" = "$version" ] || stop "crates/riposte-gui/assets/Info.plist CFBundleShortVersionString is '${plist_short:-unset}', expected '$version'. Run: mise run version $version"

for skill in attack defend fleche riposte; do
  path="skills/$skill/SKILL.md"
  [ -f "$path" ] || stop "Missing bundled skill: $path"
  skill_version=$(awk '
    /^  riposte-version: ".*"$/ {
      sub(/^  riposte-version: "/, "")
      sub(/"$/, "")
      print
      exit
    }
  ' "$path")
  [ "$skill_version" = "$version" ] || stop "$path riposte-version is '${skill_version:-unset}', expected '$version'. Run: mise run version $version"
done

installer_version=$(awk '
  /^RIPOSTE_VERSION="\$\{RIPOSTE_VERSION:-[^}]+\}"$/ {
    sub(/^RIPOSTE_VERSION="\$\{RIPOSTE_VERSION:-/, "")
    sub(/\}"$/, "")
    print
    exit
  }
' scripts/install.sh)
[ "$installer_version" = "$version" ] || stop "scripts/install.sh default RIPOSTE_VERSION is '${installer_version:-unset}', expected '$version'. Run: mise run version $version"

git fetch --quiet --tags origin main
commit=$(git rev-parse HEAD)
[ "$commit" = "$(git rev-parse origin/main)" ] || stop "HEAD does not match origin/main."
! git rev-parse --quiet --verify "refs/tags/$tag" >/dev/null || stop "$tag already exists."

# Require the latest run of each required workflow on this exact commit (across all pages and
# reruns) to be completed with conclusion "success".
require_latest_workflow() {
  workflow_file="$1"
  label="$2"
  runs=$(gh api --paginate "repos/$repo/actions/workflows/$workflow_file/runs?head_sha=$commit&per_page=100" \
    --jq '.workflow_runs[] | "\(.id)\t\(.status)\t\(.conclusion // "still running")"') ||
    stop "Failed to query GitHub $label workflow ($workflow_file) on this commit."
  latest=$(printf '%s\n' "$runs" | awk 'NF > 0' | sort -n -k1,1 | tail -n 1)
  if [ -z "$latest" ]; then
    stop "GitHub $label workflow ($workflow_file) on this commit: none yet. Run: gh workflow run $workflow_file --ref main"
  fi
  status=$(printf '%s\n' "$latest" | awk -F '\t' '{print $2}')
  conclusion=$(printf '%s\n' "$latest" | awk -F '\t' '{print $3}')
  if [ "$status" != completed ] || [ "$conclusion" != success ]; then
    stop "GitHub $label workflow ($workflow_file) on this commit: status=$status, conclusion=$conclusion. It must pass first."
  fi
}

require_latest_workflow "ci.yml" "Check"
require_latest_workflow "audit.yml" "Audit"

git tag --sign --message "Riposte $version" "$tag"
git push --quiet origin "refs/tags/$tag"
echo "Tagged $tag on GitHub. Building release artifacts..."

run=
for _ in 1 2 3 4 5 6 7 8 9 10 11 12; do
  run=$(gh run list -R "$repo" --workflow release.yml --branch "$tag" --limit 1 --json databaseId --jq '.[].databaseId')
  [ -z "$run" ] || break
  sleep 5
done
[ -n "$run" ] || stop "Release workflow has not started yet. Check https://github.com/$repo/actions"
gh run watch "$run" -R "$repo" --exit-status --interval 10 >/dev/null || stop "Release failed: https://github.com/$repo/actions/runs/$run"
echo "Released https://github.com/$repo/releases/tag/$tag"
