# Proposal: Native Desktop OS Notifications

## Why

Today the Desktop Inbox reuses the CLI's `osascript` notification path on macOS, so desktop banners display the generic AppleScript scroll icon, prepend a redundant `Riposte ·` prefix with terse copy (`Riposte · Person needed`), offer a non-functional AppleScript `Show` button, stack duplicate notifications for the same pull request, and cannot jump straight to the pull request in Riposte or on GitHub.

## What Changes

1. **Friendly, sanitized desktop notification payloads (`riposte-core`)**:
   - Format `CoalescedAlert` into native desktop notifications without the redundant `Riposte ·` prefix, using plain-English action titles (`Claude asks to approve`, `Claude needs your input`, `New pull request`, `Pull request merged`, or multi-PR summaries) and compact bodies (`api#118 · Fix retry backoff`).
   - Assign stable replacement tags (`pr:<owner>/<repo>#<number>` for single-PR alerts, `summary:riposte` for multi-PR alerts) and strictly read-only actions (**Open in Riposte**, **Open on GitHub** for single-PR alerts; **Open Riposte** for summaries). Never expose Approve, Merge, or Go-ahead buttons in OS notifications.
2. **Native desktop notification host and interactive responses (`riposte-app`, `riposte-gui`)**:
   - Register Riposte's application identity (`dev.zunh.riposte`, `Riposte`) and route desktop alerts through GPUI's built-in native notification system (`UNUserNotificationCenter` on bundled macOS `Riposte.app`, XDG D-Bus notifications on Linux, Windows Toasts on Windows) with zero new dependencies and zero `unsafe` code.
   - Fall back automatically to `SystemTerminalHost` (`osascript` / `notify-send`) when running unbundled on macOS (for example `cargo run`).
   - Respect `[alerts].notify` and `[alerts].sound` without double sound by invoking the existing platform audio cue once only when `sound = true` (since native GPUI banners on macOS/Linux do not attach default OS audio).
   - Handle banner clicks and action buttons safely: body click or **Open in Riposte** activates Riposte, clears blocking filters or Week view, and selects the pull request; **Open on GitHub** opens only the strictly validated canonical pull request URL; malformed tags or unknown action IDs are ignored.
   - Automatically dismiss stale or viewed single-PR and summary notifications from Notification Center when the user views the pull request or the attention condition resolves.
   - Keep demo mode completely isolated from OS Notification Center.
3. **Prove-first documentation (`docs/architecture.md`, `docs/gui-design.md`)**:
   - Record verified `gpui-kit` / `UNUserNotificationCenter` / XDG D-Bus notification behavior and caveats (bundle ID guard, silent content, non-foreground actions, ad-hoc signing) in the Prove-First table in `docs/architecture.md`.

## Capabilities

### Modified Capabilities

- `desktop-inbox`: Add native OS notifications with Riposte app identity, friendly sanitized copy, strictly read-only interactive actions, single-channel sound parity, automatic stale/viewed dismissal, unbundled fallback, and demo-mode isolation.

## Impact

- `crates/riposte-core`: Pure desktop notification formatter, tag helpers, and safe action definitions in `alert.rs`.
- `crates/riposte-app`: Extract reusable `SystemTerminalHost::play_alert_sound` helper in `host.rs`.
- `crates/riposte-gui`: New `notifications.rs` module (`DesktopTerminalHost`, macOS `.app` bundle detector, response handler, and auto-dismiss tracker) wired into `main.rs` and `intents.rs`.
- `docs/architecture.md` & `docs/gui-design.md`: Prove-first entry and desktop UX notes.
- Zero new dependencies, zero `unsafe` code, zero GitHub mutations.
