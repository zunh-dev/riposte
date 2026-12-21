# Tasks

## 1. Pure alert engine and tests (`riposte-core`)

- [x] 1.1 Implement `QuietWindow` (shared into `riposte-app::config`), `AlertReason`, `AlertEvent`, `AlertConfig`, `CoalescedAlert`, `AlertEvaluation`, active-condition key computation, and `format_tab_title` in `crates/riposte-core/src/alert.rs`.
- [x] 1.2 Add table-driven unit tests and `proptest` coverage for the three interrupt reasons, deduplication keys, midnight-spanning DST quiet windows, focus suppression, post-quiet summary filtering, coalescing priority, and tab title safety.

## 2. Atomic SQLite alert claiming and pruning (`riposte-app::store`)

- [x] 2.1 Add atomic `claim_alerts` and `prune_alerts_except` operations to `SqliteStore` in `crates/riposte-app/src/store.rs` with unit tests verifying cross-window single-fire semantics.

## 3. Terminal probing and single-channel host integration (`riposte-app::host`)

- [x] 3.1 Add Unix `rustix` (`termios`, `event`, `fs`) dependency to `crates/riposte-app/Cargo.toml` and document it in `docs/architecture.md`.
- [x] 3.2 Implement `TerminalProbe`, `TtyProbe` (zero-`unsafe`, RAII `termios` restoration, `<= 100 ms` `poll(2)` deadline, `CSI c` fast-fail), `StubProbe`, and pure `OSC 11` / `OSC 7501` parsers in `crates/riposte-app/src/host.rs`.
- [x] 3.3 Implement `TerminalHost`, `SystemTerminalHost`, `RecordingHost`, and `NoopHost` enforcing single-channel alert delivery (`OSC 7501` -> OS native argv-only -> SSH/headless `BEL`), signed `OSC 7577` resume/clear, safe `OSC 0` tab titles, and `PrKey::github_url()` browser opening (`rex open` -> `open`/`xdg-open`).
- [x] 3.4 Add offline tests covering `OSC 11` BEL/ST and 4-16-bit RGB parsing, `NO_COLOR`/`tmux`/SSH detection, single-channel exclusivity, `OSC 7577` MAC verification and secret redaction, and browser URL validation.

## 4. CLI commands and OpenSpec finalization

- [x] 4.1 Wire `riposte alert [needed|new|merged]` and `riposte palette list|choose <pr>` into `crates/riposte/src/main.rs` with deterministic CLI tests.
- [x] 4.2 Sync and archive `alerts-and-terminals` into `openspec/specs/alerts-and-terminals/spec.md` and verify `mise run check` and `mise run audit`.
