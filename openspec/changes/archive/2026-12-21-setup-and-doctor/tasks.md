# Tasks

## 1. Read-only 90-day PR discovery

- [x] 1.1 Add strictly read-only `fetch_recent_prs_90d` (`ReadOnlyQuery`) to `GitHubReader`, `GhCliReader`, and `FixtureReader` in `crates/riposte-app/src/github.rs`.

## 2. Setup and doctor workflows

- [x] 2.1 Implement `riposte setup` discovery (90-day PRs, bounded local clone scan, installed agent CLIs, Rex sessions), TOML generation, comment-preserving symlink-safe append, preview-and-confirm persistence (`0700`/`0600`), and skill install offer in `crates/riposte-app/src/setup_doctor.rs` re-exported from `crates/riposte-app/src/flows.rs`.
- [x] 2.2 Implement `riposte doctor` diagnostics covering `gh` binary/auth, `git`, `rex` + `REX_BLOCK`, all four agent CLIs (binary, auth, `tmux` gating, print-report capability), TOML config validity, local Git repo verification, `finish = "auto"` highlights, and skill version alignment.

## 3. CLI wiring and tests

- [x] 3.1 Wire `riposte setup [--yes] [--scan-dir <DIR>] [--skip-skills]` and `riposte doctor` into `crates/riposte/src/main.rs` with exit codes `0`, `1`, and `3`.
- [x] 3.2 Add tests covering fresh setup, re-run comment-preserving symlink append, confirmation refusal, healthy doctor, signed-out `gh` (exit 3), invalid config, missing folder, `finish = "auto"` highlight, and skill version mismatch.
- [x] 3.3 Sync and archive the `setup-and-doctor` OpenSpec change and verify `mise run check` and `mise run audit`.
