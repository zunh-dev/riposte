# Change: Unified desktop notifications, floating toasts, and Notification Center

## Why

Riposte Desktop currently splits notifications across two disconnected, unsynced mechanisms:

1. OS native notifications (`evaluate_alerts` → `UNUserNotificationCenter` / XDG D-Bus / Windows Toasts) only fire for PR board alerts while the window is unfocused and are never recorded in Riposte's own UI.
2. In-app notices (`self.notice`) render as an unformatted single-line strip inserted above the top toolbar—pushing the entire UI downward (vertical layout shift), duplicating provider/command prefixes (such as `Claude · Claude Code · /defend ...`), clipping long text with no wrapping or click-to-open navigation, overwriting the previous notice, and offering no history or clearing controls.
3. Notification preferences in `[alerts]` lack controls for in-app floating popups, popup auto-hide timing, agent terminal message routing, and guided quiet-hours editing in Desktop Settings.

## What Changes

- Unify PR alerts, embedded agent terminal notifications (`OSC 9`/`777`), release updates, and app feedback into one synchronized **Notification Center** in Riposte Desktop:
  - Keep the 58 px toolbar permanently pinned at the top of the window (`y = 0`); move everyday notifications out of inline flow into structured, multi-line **floating toast cards** anchored in the bottom-right corner above the session strip (**zero vertical layout shift**).
  - Cleanly parse embedded agent terminal notifications into a structured header (deduplicating provider and `/attack`/`/defend`/`/fleche` prefixes), mono PR pill, wrapped multi-line body, and one-click **Open PR** navigation.
  - Add a toolbar **Bell** button with an unread/alert badge opening a compact top-right **Notification Center** popover (also bound to `!`) with `All` / `Pull requests` / `Agents` filters, pinned active system alerts, per-item clear (`×`), **Clear all**, **Open PR** navigation, and a direct **Settings** link.
  - Synchronize Riposte's Notification Center with the OS Notification Center two ways: PR alerts claimed by the backend feed the Notification Center both when focused (floating toast unless already viewing that PR) and unfocused (OS notification + history entry); viewing/resolving a PR or clearing/dismissing in Riposte dismisses the synced OS banner, and clicking an OS notification marks the history entry read and selects the PR.
  - Move rare high-severity system strips (`finish = "auto"` exposure, invalid config reload, signed-out, offline) below the fixed toolbar (still visible above modals and Week) while also surfacing them pinned inside the Notification Center.
- Extend `[alerts]` in `config.toml` with optional, backwards-compatible settings: `in_app` (`bool`, default `true`), `toast_duration` (`"3s"`–`"60s"` or `"stay"`, default `"8s"`), and `agent_messages` (`"off"` | `"in_app"` | `"all"`, default `"in_app"`).
- Add a dedicated **Notifications** page to Desktop Settings exposing guided edits for OS notifications, sound, in-app popups, popup duration, agent terminal alert routing, optional quiet hours (supporting clearing back to none), and external agent alerts.

## Capabilities

### Modified Capabilities

- `configuration`: Extend `[alerts]` schema with optional `in_app`, `toast_duration`, and `agent_messages` settings and validation diagnostics.
- `desktop-inbox`: Replace the inline top notice bar with zero-layout-shift floating toasts, a toolbar Notification Center popover with history/filters/clearing, two-way OS notification sync, and a dedicated Settings → Notifications page.

## Impact

- Pure domain rules (`crates/riposte-core`): extend desktop notification tags (`agent:<owner>/<repo>#<number>`) for read-only agent session OS alerts while preserving strict read-only actions.
- Application config & backend (`crates/riposte-app`): add `[alerts]` fields (`in_app`, `toast_duration_secs`, `agent_messages`), propagate a bounded monotonic `alert_feed` on `AlertsSnapshot` and updated alert settings on `ConfigSnapshot`, and add `Edit::OptionalText` in `settings.rs` for clearing optional keys like `[alerts].quiet`.
- Desktop UI (`crates/riposte-gui`): add `Glyph::Bell`, structured `parse_terminal_notification`, unified `notification_center` state/view (floating toasts + top-right popover + two-way OS sync + auto-hide timers), and `Page::Notifications` in Settings.
- Documentation (`docs/configuration.md`, `docs/gui-design.md`, `site/src/docs.html`): document the unified notification flow, Notification Center, and new `[alerts]` settings.
