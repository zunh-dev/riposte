# Proposal

## Why

Issue #2 requires safe ingestion of untrusted GitHub text and strict pull request identifier validation before any GitHub client, SQLite cache, or terminal view is built. External titles, display names, branches, and review text can contain terminal escape sequences or bidirectional overrides that spoof display output, while unvalidated repository or pull request identifiers risk URL or command-argument injection.

## What Changes

- Add pure external text sanitization for single-line and multiline display text, stripping terminal escape sequences, control characters, Unicode bidirectional controls, and invisible formatters while preserving printable text and explicit multiline boundaries.
- Add grapheme-cluster-safe terminal display width measurement and truncation so layout calculations never split graphemes or exceed column budgets.
- Add strict pull request identifier parsing, validation, serialization validation, and canonical `github.com` URL generation.
- Add pure workspace dependencies (`serde`, `thiserror`, `jiff`, `unicode-width`, `unicode-segmentation`, and dev-only `proptest` and `serde_json`) to `riposte-core` and update dependency license policy as required.

## Capabilities

### New Capabilities

- `safe-reading`: Sanitizes untrusted external text for safe single-line and multiline display, measures and truncates text by terminal cell width without splitting grapheme clusters, and validates pull request identifiers and canonical GitHub URLs.

### Modified Capabilities

None.

## Impact

- Pure domain logic in `crates/riposte-core` (`clean` and `pull` modules) with property and unit tests.
- Root `Cargo.toml`, `crates/riposte-core/Cargo.toml`, `Cargo.lock`, `deny.toml`, and `docs/architecture.md` dependency inventory.
- Establishes the trust boundary relied on by all future storage, GitHub reading, CLI, TUI, and GUI workstreams.
