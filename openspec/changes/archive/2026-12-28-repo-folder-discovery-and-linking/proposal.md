# Proposal: Smart Repo Folder Discovery and Inline Folder Linking

## Why

After initial setup, reviewers frequently encounter pull requests from repositories that are not yet mapped in `config.toml` (for example, newly cloned repositories, repositories stored in folders like `~/Developer`, `~/repos`, `~/work`, or `~/workspace`, or deeper nested org folders beyond depth 3). Today Riposte displays a dead-end red message (`No folder for acme/api. Add a [[repo]] entry or run riposte setup.`), forcing the user to manually edit `config.toml` or re-run setup before starting an agent.

## What Changes

1. **Smarter local clone discovery (`setup-and-doctor`)**:
   - Expand default safe scan roots under `$HOME` from 4 to 10 common developer directories (`code`, `dev`, `Developer`, `src`, `projects`, `repos`, `work`, `workspace`, `git`, `github`) and increase maximum clone scan depth from 3 to 4 while continuing to avoid macOS privacy-protected directories (`Desktop`, `Documents`, `Downloads`, `Library`, `Movies`, `Music`, `Pictures`).
   - Prioritize sibling parent directories (and safe grandparent directories) of already-configured `[[repo]]` entries before scanning default roots, and skip redundant `git` subprocess spawns when `.git/config` already exposes `origin`.
   - Support targeted single-repository local clone lookup and local folder origin verification.
2. **Inline missing-folder discovery and native folder picker in Desktop Inbox (`desktop-inbox`)**:
   - Replace the static missing-folder warning in PR Details with an actionable inline folder-linking card for both unmapped repositories and configured folders missing on disk.
   - Automatically search sibling and safe developer roots in the background (live mode only, cached per repository) and offer one-click **Link folder** confirmation when a matching Git clone is found.
   - Offer **Choose folder…** via the native OS directory picker, validating that the selected directory is a Git repository and checking its `origin` remote before writing a comment-preserving, SHA-256-guarded `[[repo]]` update to `config.toml` (keeping demo mode strictly in memory and off disk).

## Capabilities

### Modified Capabilities

- `setup-and-doctor`: Expanded default safe scan roots, depth-4 scanning, sibling-of-configured-repo root prioritization, and zero-subprocess `.git/config` fast path.
- `desktop-inbox`: Actionable inline missing-folder discovery, one-click link confirmation, native OS directory picker with Git origin validation, and comment-preserving config persistence.

## Impact

- `crates/riposte-app`: Local clone discovery helpers (`setup_doctor.rs`), comment-preserving `[[repo]]` upsert (`settings.rs`), re-exports (`flows.rs`).
- `crates/riposte`: Pass existing configured repos into `SetupDiscoveryRequest` during `riposte setup`.
- `crates/riposte-gui`: Inline missing-folder card, cached background lookup, native directory picker (`gpui::App::prompt_for_paths`), and comment-preserving save via `UiBackend`.
- No new dependencies, no GitHub mutations, no `unsafe` code.
