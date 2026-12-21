# Tasks

- [x] Add `Config::configured_repos` returning the case-insensitively deduplicated union of `[[team]].repos` and `[[repo]].name`.
- [x] Update `BoardContext` and `classify_pull_request` in `crates/riposte-core/src/board.rs` to exclude open unrequested, unreviewed update-bot pull requests outside configured repositories (including minimal `owners`-only configs) unless an active linked session exists.
- [x] Update `build_overview_query_with_bots`, `build_bot_search_query`, `parse_overview_payload`, `GitHubReader::fetch_overview`, and `RefreshEngine::refresh` in `crates/riposte-app/src/github.rs` and `LiveBackend` in `crates/riposte-app/src/backend.rs` to scope the `botPrs` bucket to configured repositories and omit `botPrs` when no repositories are configured.
- [x] Thread `configured_repos` into `BoardContext` in `crates/riposte-app/src/backend.rs`, `crates/riposte-app/src/demo.rs`, and `crates/riposte/src/main.rs` (`riposte list --known`).
- [x] Update `docs/product.md` to clarify minimal `owners`-only behavior for update-bot pull requests.
- [x] Add unit and integration tests covering configured repos (`[[team]].repos` and `[[repo]]`), unconfigured repos (excluded unless review-requested, reviewed, or active session), minimal `owners`-only configs, search query length fallback, and cached `list --known` filtering.
- [x] Sync delta specs to `openspec/specs/` and archive the change.
