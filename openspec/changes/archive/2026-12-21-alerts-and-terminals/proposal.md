# Proposal

## Why

Issue #16 delivers Riposte's calm, high-signal interruption rules, terminal capability probing, single-channel notification and audio routing, Rex protocol integration (`OSC 7501`, `OSC 7577`, command palette, and browser opening), and dynamic terminal title updates so pull requests needing human judgement never sit unnoticed while avoiding duplicate sounds or escape-sequence spoofing.

## What Changes

- Implement pure alert rules in `crates/riposte-core/src/alert.rs` covering the three interrupt reasons (`New`, `PersonNeeded`, `Merged`), deterministic deduplication keys, midnight-spanning DST-aware quiet hours (`QuietWindow`), focus suppression, coalescing, post-quiet summaries, and safe dynamic terminal tab titles.
- Extend `crates/riposte-app/src/store.rs` with atomic alert claiming (`INSERT OR IGNORE`) and resolved-condition pruning on the `alerted` table so each condition fires strictly once across restarts and concurrent windows.
- Implement `crates/riposte-app/src/host.rs` providing zero-`unsafe` non-blocking terminal probing (`TerminalProbe`, `TtyProbe`, `StubProbe`, `OSC 11` / `OSC 7501` / `CSI c` parsers), single-channel alert delivery (`TerminalHost`, `SystemTerminalHost`, `RecordingHost`, `NoopHost`), signed `OSC 7577` resume emission, safe `OSC 0` title emission, and validated `PrKey::github_url()` browser launching.
- Wire `riposte alert [needed|new|merged]` and `riposte palette list|choose <pr>` into `crates/riposte/src/main.rs`.

## Capabilities

### New Capabilities

- `alerts-and-terminals`: Three-reason interrupt rules, deduplication, quiet hours, coalescing, non-blocking terminal probing, single-channel notification/sound routing, Rex protocol integration, validated browser open, and `alert` / `palette` CLI commands.

### Modified Capabilities

None.

## Impact

- Implements `crates/riposte-core/src/alert.rs` (pure synchronous Rust; re-exports `QuietWindow` into `crates/riposte-app/src/config.rs`).
- Implements `crates/riposte-app/src/host.rs` with optional Unix `rustix` (`termios`, `event`, `fs`) for zero-`unsafe` `/dev/tty` probing and zero UI/terminal presentation crates.
- Updates `crates/riposte-app/src/store.rs` and `crates/riposte/src/main.rs`.
