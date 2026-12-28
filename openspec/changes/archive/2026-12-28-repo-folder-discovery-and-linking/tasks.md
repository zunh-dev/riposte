# Tasks: Smart Repo Folder Discovery and Inline Folder Linking

## 1. Expanded Local Clone Discovery & Validation (`riposte-app`)

- [x] Expand `DEFAULT_SCAN_ROOTS` to 10 safe developer roots (`code`, `dev`, `Developer`, `src`, `projects`, `repos`, `work`, `workspace`, `git`, `github`) and bump `MAX_CLONE_SCAN_DEPTH` to `4` in `crates/riposte-app/src/setup_doctor.rs`.
- [x] Implement `collect_candidate_scan_roots` prioritizing sibling (and safe grandparent) directories of existing `[[repo]]` folders ahead of safe default roots while excluding `/`, `$HOME`, and macOS protected directories.
- [x] Fix eager `.or(read_origin_via_git_cli(...).await)` evaluation in clone scanning, add visited-directory deduplication and bounded traversal, and wire `existing_repos` from `SetupDiscoveryRequest` in `discover_setup` and `crates/riposte/src/main.rs`.
- [x] Implement `find_local_clone_for_repo` and `inspect_local_repo_folder` (`LocalFolderInspection`) and re-export them from `crates/riposte-app/src/flows.rs`.
- [x] Add unit tests covering expanded roots, depth-4 discovery, sibling-of-configured-repo discovery, primary-over-worktree preference, protected-directory exclusion, and folder inspection outcomes (matched, wrong origin, missing GitHub origin, non-git, missing dir).

## 2. Comment-Preserving `[[repo]]` Upsert (`riposte-app`)

- [x] Add `upsert_repo_folder(text, repo_slug, folder)` in `crates/riposte-app/src/settings.rs` handling both updating an existing `[[repo]]` entry in place (preserving comments, `rex_session`, `agent`) and appending a new `[[repo]]` block (preserving formatting and CRLF/LF line endings) with strict `PrKey`, folder prefix, control-char, and full TOML validation.
- [x] Add unit tests for appending, updating existing entries while preserving comments/fields, invalid inputs, CRLF preservation, and in-memory demo persistence.

## 3. Desktop Inbox Inline Folder Linking (`riposte-gui`)

- [x] Add cached per-repo folder discovery state (`RepoFolderState`) and inline actions in `crates/riposte-gui/src/decisions.rs`, `crates/riposte-gui/src/intents.rs`, and `crates/riposte-gui/src/main.rs`.
- [x] Trigger non-blocking background `find_local_clone_for_repo` once per unmapped/missing repo in live mode, rendering **Link folder** + **Choose another…** when found or **Choose folder…** + **Search again** when not found.
- [x] Implement **Choose folder…** using `gpui::App::prompt_for_paths` and `inspect_local_repo_folder`, refusing non-git and wrong-origin folders, offering explicit **Link anyway** for custom/unrecognized Git remotes, and persisting via `UiBackend::open_settings` + `upsert_repo_folder` + `UiBackend::save_settings`.
- [x] Ensure demo mode never scans disk automatically and keeps all inline actions strictly off disk / in memory.
- [x] Add GPUI tests in `crates/riposte-gui/src/tests.rs` verifying inline missing-folder rendering, 1-click **Link folder** clearing the diagnostic, **Choose folder…** path prompt matching/mismatch/unrecognized-origin flows, and demo isolation.

## 4. Verification & Archive

- [x] Run `openspec validate --all --strict --no-interactive`, `mise run check`, and `mise run gui-check`.
- [x] Perform thorough self code review of full diff and fix all findings.
- [x] Sync delta specs to `openspec/specs/` and archive the completed change before opening PR 1.
