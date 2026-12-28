# Design: Smart Repo Folder Discovery and Inline Folder Linking

Shared workspace boundaries, config validation, and symlink-safe atomic writes are documented in [`docs/architecture.md`](../../../../docs/architecture.md) and [`docs/security.md`](../../../../docs/security.md).

## Discovery Strategy

1. **Candidate root ordering (`collect_candidate_scan_roots`)**:
   - First inspect parent directories of already-configured `[[repo]]` folders (expanded against `$HOME`), excluding `/` and `$HOME` itself, plus safe grandparents (excluding `$HOME`, `/`, and macOS TCC-protected top-level home folders `Desktop`, `Documents`, `Downloads`, `Library`, `Movies`, `Music`, `Pictures`).
   - Next append existing directories from the 10 safe default roots under `$HOME`: `code`, `dev`, `Developer`, `src`, `projects`, `repos`, `work`, `workspace`, `git`, `github`.
   - Deduplicate roots (canonicalizing where possible) and track visited directories during traversal with a hard cap (`20_000` directories) so cyclic or unusually deep trees stay bounded.
   - Increase `MAX_CLONE_SCAN_DEPTH` from `3` to `4` while keeping symlink skipping and `SKIP_SCAN_DIRS` filtering.

2. **Fast single-repo lookup (`find_local_clone_for_repo`)**:
   - Check direct `<root>/<repo_name>` candidates first across prioritized roots for an immediate O(1) hit when the directory name matches the repository name.
   - Fix `.or(read_origin_via_git_cli(...).await)` eager evaluation to a lazy `match` so standard clones read `.git/config` directly with zero `git` subprocess spawns; fall back to isolated `git -C <dir> remote get-url origin` only for worktrees or configs lacking a direct `[remote "origin"]` URL.
   - Prefer primary clones (`.git` directory) over secondary worktrees (`.git` file), returning as soon as a primary clone matching the requested `owner/repo` slug is found.

3. **Explicit folder validation (`inspect_local_repo_folder`)**:
   - Reject non-directories and folders without a `.git` entry.
   - Compare parsed GitHub `origin` against the PR's repository slug:
     - Matching `owner/repo` -> allow immediate link.
     - Different GitHub `owner/repo` -> refuse with explicit mismatch message so an agent is never launched in the wrong repository.
     - Valid Git repo with unrecognized/custom SSH host alias remote -> warn clearly and require an explicit secondary confirmation (**Link anyway**) rather than linking silently.
   - Format portable paths as `~/...` when inside `$HOME` (handling canonicalized home symlinks) and sanitize all displayed paths via `clean_single_line`.

## Comment-Preserving Config Editing

- Add `upsert_repo_folder(text, repo_slug, folder)` in `crates/riposte-app/src/settings.rs`:
  - Validates `repo_slug` via `PrKey` and `folder` against the exact `/` or `~/` rules in `config.rs`, rejecting control/bidi characters.
  - Updates an existing matching `[[repo]]` table's `folder` in place (preserving comments, formatting, `rex_session`, and `agent`), or appends a minimal `[[repo]]` block verbatim while preserving CRLF vs LF line endings.
  - Re-validates the complete TOML document through `settings::validate` before returning.
- Persistence runs through `UiBackend::open_settings` and `UiBackend::save_settings`, inheriting SHA-256 optimistic concurrency checks, dotfile symlink preservation, `0600` temp-file atomic writes, and in-memory-only isolation in demo mode.

## Desktop UI & Rust-Specific Concerns

- **Non-blocking filesystem scans**: Background auto-discovery and user-picked folder inspection run off the GPUI main thread (`runtime.spawn` + `tokio::task::spawn_blocking` for blocking `std::fs` walks), preventing UI frame stalls.
- **Native directory picker**: Uses `gpui::App::prompt_for_paths` (`directories: true, files: false, multiple: false`), requiring zero new dependencies and zero `unsafe` code.
- **Per-repo caching & live reload synchronization**: Discovery results are cached per lowercase `owner/repo` slug on `Inbox`. Linking transitions the card into a linking state until live config reload (<= 1 s) updates `repo_diagnostic` to `Mapped`, at which point the card disappears automatically. Adding another repo clears cached `NotFound` entries so newly available sibling roots can be checked.
- **Demo mode isolation**: Demo mode never touches the host filesystem or auto-scans disk; inline actions keep demo changes strictly in memory.
