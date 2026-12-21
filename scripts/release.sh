#!/bin/sh
# Releases what is on main: verifies CI is green, pushes a signed tag, and watches the release workflow.
set -eu

stop() {
  printf '%s\n' "$*" >&2
  exit 1
}

version=${1:-}
version=${version#v}
printf '%s' "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?' || stop "Which version? For example: mise run release 0.1.0"
tag="v$version"
repo=zunhdev/riposte

[ "$(git branch --show-current)" = main ] || stop "Releases are made from main."
[ -z "$(git status --porcelain)" ] || stop "There are uncommitted changes."
git fetch --quiet --tags origin main
commit=$(git rev-parse HEAD)
[ "$commit" = "$(git rev-parse origin/main)" ] || stop "HEAD does not match origin/main."
! git rev-parse --quiet --verify "refs/tags/$tag" >/dev/null || stop "$tag already exists."

checks=$(gh api "repos/$repo/commits/$commit/check-runs" --jq '[.check_runs[] | select(.name == "Check") | .conclusion // "still running"] | join(", ")')
[ "$checks" = success ] || stop "GitHub checks on this commit: ${checks:-none yet}. They must pass first."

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
