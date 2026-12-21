# Design

## Context

Issue #16 implements pure alert evaluation in `crates/riposte-core/src/alert.rs`, non-blocking terminal capability probing and single-channel host integration in `crates/riposte-app/src/host.rs`, atomic alert persistence in `crates/riposte-app/src/store.rs`, and the `riposte alert` and `riposte palette` CLI subcommands. Shared protocols and security boundaries verified in spike `#12` are documented in `docs/architecture.md`, `docs/design.md`, and `docs/security.md`.

## Goals / Non-Goals

**Goals:**

- Keep all alert eligibility, deduplication-key derivation, quiet-hours DST evaluation, focus suppression, coalescing, post-quiet filtering, and tab title formatting 100% pure in `riposte-core::alert`.
- Share `QuietWindow` from `riposte-core::alert` directly into `riposte-app::config` so configuration parsing and pure alert evaluation use one canonical type.
- Guarantee strictly one delivery/audio channel per alert (`OSC 7501` -> OS native tools -> SSH/headless `BEL`) with zero shell execution and zero AppleScript interpolation.
- Probe `/dev/tty` with zero `unsafe` using `rustix` (`termios`, `event`, `fs`), an RAII `Drop` guard restoring `termios`, and a hard `<= 100 ms` total deadline with `CSI c` fast-fail.

**Non-Goals:**

- Interactive Ratatui screen rendering or theme palette construction (`#14`–`#15`).
- Sending push notifications directly to mobile devices outside Rex (`OSC 7501` carries session status to Rex).

## Decisions

### Pure Rust RFC 4648 base64 and reused SHA-256

`OSC 7501` title/message payloads and `OSC 7577` argv/cwd fields encode sanitized UTF-8 strings using a small pure-Rust RFC 4648 base64 encoder inside `host.rs`, and `OSC 7577` MAC signing reuses `riposte_app::skills::sha256_hex` (`<body_before_:mac=>:<token>`) without adding extra crypto or encoding dependencies.

### Single-channel routing and safe OS subprocess invocations

- On macOS, desktop notifications invoke `osascript` with a static script (`on run argv ... display notification (item 2 of argv) with title (item 1 of argv)`) passing sanitized title and message strictly via `argv`, followed optionally by `afplay` only when `[alerts].sound = true`.
- On Linux, desktop notifications invoke `notify-send -- <title> <message>` via `argv`, followed optionally by a synthesized short PCM WAV tone written with `0600` permissions to a temporary file, played via `pw-play` / `paplay` / `aplay`, and deleted immediately afterward.
- Inside Rex / `OSC 7501` terminals, emitting `OSC 7501` never also spawns `afplay` or Linux audio players; over SSH or headless hosts without desktop tools, Riposte falls back to terminal `BEL` (`\x07`) only when both `notify` and `sound` are enabled.

### Rust-specific concerns

- **Zero-`unsafe` `/dev/tty` cleanup:** `TtyProbe` opens `/dev/tty` with `O_RDWR | O_NOCTTY | O_CLOEXEC`, saves the original `termios`, wraps restoration in a `Drop` guard so timeouts, I/O errors, or unwinds always restore cooked mode, and skips immediately when stdin/stdout is not a TTY or inside `tmux`/`screen`.
- **Async vs blocking SQLite:** `SqliteStore::claim_alerts` executes `INSERT OR IGNORE` inside one `BEGIN IMMEDIATE` transaction on the dedicated SQLite thread so concurrent Riposte windows atomically arbitrate who emits a newly arrived alert.
- **Subprocess safety:** Every OS notification, audio player, and browser command (`rex open`, `open`, `xdg-open`) runs through `riposte_app::program::ProgramRunner` with explicit timeouts and `kill_on_drop(true)`. Browser targets accept only `&PrKey` and derive URLs exclusively from `PrKey::github_url()`.
- **Sanitization:** Every external PR title, author, status sentence, and question text passes `riposte_core::clean` before entering alerts, base64 payloads, `OSC 7501`, OS notifications, or `palette list` output; `format_tab_title` never interpolates external text at all.

## Risks / Trade-offs

- **Local `termios` probing cannot run under non-interactive pipes:** Unit and CI tests cover all `OSC 11`, `OSC 7501`, and `CSI c` parser paths, non-TTY immediate skip, and `StubProbe`, while real terminal latency checks remain tracked in `#12`.
