# Proposal

## Why

When Riposte notifies the user that a newer desktop version is available, the notification currently shows only a generic placeholder (`A newer stable desktop release is ready to view on GitHub.`) and forces opening a browser tab before the user knows what changed. Showing sanitized "What's new" highlights from the latest release directly inside Riposte helps users immediately see why an update matters while keeping toasts concise.

## What Changes

- Parse and sanitize the latest release `body` already returned by `gh api repos/zunh-dev/riposte/releases/latest` (zero extra API calls) into a bounded summary and up to 8 plain-text highlight items (stripping install boilerplate, Markdown link targets, and control/bidi characters).
- Persist sanitized release notes alongside the latest version in the 24-hour `update-check.json` cache (backward-compatible with existing cache files; re-sanitized on load).
- Update the desktop update toast and Notification Center entry to display a concise release preview and a **What's new** action that opens a dedicated scrollable **What's new** modal.
- Add a dedicated **What's new** modal (also reachable from **Settings → Health** and Commands when an update is available) showing the version comparison, intro summary, highlight bullets (or graceful fallback), and a **Download on GitHub** button that opens only the strictly validated `https://github.com/zunh-dev/riposte/releases/tag/vX.Y.Z` URL.

## Capabilities

### New Capabilities

### Modified Capabilities

- `desktop-inbox`: Extend the read-only desktop update checker to show sanitized latest-release previews and a dedicated **What's new** modal with bounded plain-text highlights and validated download links.

## Impact

- `crates/riposte-core/src/version.rs`: Pure `ReleaseHighlight` and `ReleaseNotes` types with safe Markdown flattening, sanitization, truncation caps, and unit tests.
- `crates/riposte-app/src/updates.rs`: Extract `body` from `releases/latest`, cache sanitized notes in `UpdateCache` (`#[serde(default)]` + `notes_loaded` flag), expose `notes` on `UpdateCheckOutcome::UpdateAvailable`, and add unit tests.
- `crates/riposte-gui/src/{decisions,notifications,settings,intents,keys,main,tests}.rs`: Add `Dialog::ReleaseNotes`, dedicated modal layout, toast/Notification Center/Health/Commands entry points, and GPUI tests.
- `docs/gui-design.md`, `docs/security.md`: Document the **What's new** modal and untrusted release-body sanitization.
- No new dependencies, no extra network endpoints, and zero GitHub writes.
