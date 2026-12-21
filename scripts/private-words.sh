#!/bin/sh
# Stops a commit that mentions private words: employer, customers, colleagues, private repos, or issue keys.
# Put one word per line in .git/info/private-words (never tracked by Git).
set -eu

words="$(git rev-parse --git-common-dir)/info/private-words"
[ -s "$words" ] || exit 0

if [ $# -gt 0 ]; then
  found=$(grep -v '^#' "$1" | grep -inwFf "$words" || true)
else
  found=$({ git diff --cached --name-only; git diff --cached -U0 | grep '^+' | grep -v '^+++'; } | grep -inwFf "$words" || true)
fi

if [ -n "$found" ]; then
  printf 'This mentions private words:\n%s\n\nUse invented names instead: acme/web-app, WEB-12, Mina.\n' "$found" >&2
  exit 1
fi
