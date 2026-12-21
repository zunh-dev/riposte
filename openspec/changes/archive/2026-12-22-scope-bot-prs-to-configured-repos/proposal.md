# Proposal

## Why

`docs/product.md` specifies that update-bot pull requests (Renovate, Dependabot, or logins in `update_bots`) appear on the board only when they belong to one of the user's configured repositories—or when the user is directly involved (for example, requested as a reviewer). Currently, the overview bot search queries every repository under `owners` without restricting to configured repositories, causing stale package updates from unconfigured repositories to flood "needs you" as overdue items above real work.

## What Changes

- Define "configured repositories" as the case-insensitive union of repository slugs (`owner/repo`) listed in `[[team]].repos` and `[[repo]].name`.
- Scope the overview `botPrs` search bucket in `riposte-app` to configured repositories under `owners`:
  - Omit the `botPrs` bucket entirely when no repositories are configured (including minimal `owners`-only configurations).
  - Use `repo:<owner>/<repo>` qualifiers when configured repositories fit within GitHub's search query length limit, and always filter `botPrs`-bucket nodes to configured repositories before fetching details or caching snapshots.
  - Keep `authored`, `reviewRequested`, and `reviewed` buckets owner-scoped so bot pull requests where the user is requested or previously reviewed still appear from any repository under `owners`.
- Enforce the same inclusion rule in `riposte-core::board::classify_board` so cached snapshots from unconfigured repositories (for example, offline startup, `riposte list --known`, or after removing a repository from `config.toml`) exclude unrequested, unreviewed update-bot pull requests unless they belong to a configured repository or have an active linked agent session.
- Document minimal `owners`-only behavior in `docs/product.md`.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `github-read-only-refresh`: Scope the overview bot pull request bucket to configured repositories (`[[team]].repos` ∪ `[[repo]].name`), omit the bot bucket when no repositories are configured, and keep `reviewRequested`/`reviewed` buckets owner-scoped.
- `pull-request-state-and-attention`: Exclude open unrequested, unreviewed update-bot pull requests from repositories outside configured repositories (including minimal `owners`-only configs) unless an active linked session exists.

## Impact

- `crates/riposte-app/src/config.rs`: add `Config::configured_repos(&self) -> Vec<String>`.
- `crates/riposte-app/src/github.rs` & `crates/riposte-app/src/backend.rs`: thread `configured_repos` into `RefreshEngine::refresh`, `GitHubReader::fetch_overview`, `build_overview_query_with_bots`, `build_bot_search_query`, and `parse_overview_payload`.
- `crates/riposte-core/src/board.rs` & `crates/riposte/src/main.rs`: add `configured_repos` to `BoardContext` and enforce update-bot inclusion in pure board classification.
- `docs/product.md`: clarify minimal `owners`-only behavior for package updates.
