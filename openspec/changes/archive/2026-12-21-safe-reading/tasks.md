# Tasks

## 1. Pure workspace dependencies and license policy

- [x] 1.1 Add `serde`, `thiserror`, `jiff`, `unicode-width`, `unicode-segmentation`, and dev-dependencies `proptest` and `serde_json` to root `Cargo.toml` and `crates/riposte-core/Cargo.toml`, update `deny.toml` with any required permissive OSI licenses, and verify `cargo build --workspace` and `cargo deny check` succeed.
- [x] 1.2 Document the newly active core dependencies in `docs/architecture.md` without modifying the Prove-First or Provider Capability tables, and verify `mise run docs` passes.

## 2. External text sanitization and grapheme truncation

- [x] 2.1 Implement `clean_single_line`, `clean_multiline`, `display_width`, and `truncate_graphemes` in `crates/riposte-core/src/clean.rs` and verify unit tests cover CSI, OSC, DCS/SOS/PM/APC, 2-byte/lone ESC, C0/C1 controls, BiDi overrides/isolates, zero-width/TAG formatters, multiline preservation, combining marks, and double-width glyphs.
- [x] 2.2 Add `proptest` property tests proving zero residual control/ESC/BiDi/invisible characters, idempotency, and truncation width bounds across arbitrary Unicode and injected escape payloads, and verify `cargo nextest run -p riposte-core` passes.

## 3. Validated pull request identifiers

- [x] 3.1 Implement `PrKey` and `PrKeyError` in `crates/riposte-core/src/pull.rs` with strict owner/repo/number validation, `parse`, `from_github_url`, `github_url`, `slug`, ordering, hashing, and validating `Serialize`/`Deserialize`, and verify unit tests cover valid identifiers, `.github`, path traversal, injection payloads, and non-canonical URLs.

## 4. Verification

- [x] 4.1 Run `mise run check` and `mise run audit` across the workspace and verify every check passes with zero warnings.

## Workflow follow-up

- Sync delta specs to `openspec/specs/safe-reading/spec.md` and archive the change to `openspec/changes/archive/2026-12-21-safe-reading/`.
- Verify `openspec validate --all --strict --no-interactive` passes cleanly.
