# Design

## Context

See [proposal.md](proposal.md) for motivation, [architecture.md](../../../../docs/architecture.md) for workspace boundaries (`riposte-core` pure, `riposte-app` owns read-only `gh` subprocesses and caching, `riposte-gui` owns GPUI UI), and [security.md](../../../../docs/security.md) for untrusted external text handling.

Currently `crates/riposte-app/src/updates.rs` queries `gh api repos/zunh-dev/riposte/releases/latest`, parses only `draft` and `tag_name`, and discards `body`. The desktop notification shows a fixed placeholder string and opens GitHub directly without showing what changed.

## Goals / Non-Goals

**Goals:**

- Parse the latest release `body` in pure `riposte-core::version::ReleaseNotes` with zero extra network requests.
- Sanitize and bound every string (`clean_single_line`, `truncate_graphemes`, max 8 highlights, flattened Markdown link labels, stripped install/download boilerplate).
- Cache sanitized notes in `update-check.json` with backward-compatible deserialization and re-sanitization on load.
- Present concise previews in toasts and Notification Center, and full highlights in a dedicated scrollable `Dialog::ReleaseNotes(ReleaseVersion)` modal reachable from notifications, **Settings → Health**, and Commands.

**Non-Goals:**

- Fetching or aggregating multiple skipped release versions (latest release only).
- Rendering arbitrary Markdown/HTML or opening untrusted links embedded in release notes.
- Auto-downloading or self-updating binaries inside Riposte.

## Decisions

1. **Keep parsing pure in `crates/riposte-core/src/version.rs` (`ReleaseNotes`, `ReleaseHighlight`).**
   - *Rationale:* Allows deterministic unit testing of real Riposte release bodies, GitHub `--generate-notes` output (`## What's Changed`), and adversarial escape/bidi/link/size payloads without I/O.
   - *Extraction rules:* Skip fenced code blocks and optional `#` title; extract prose before the first `##` heading as `summary` (capped at 280 graphemes); collect highlight bullets across matching highlights sections (`What's new*`, `What's fixed*`, `What's changed`, `What's included`, `Highlights`, `Changes`, `Added`, `Changed`, `New features`, `Features`, `Improvements`, `Fixes`, `Fixed`, `Bug fixes`, `Breaking changes` after normalizing curly apostrophes) while skipping install/download/checksum sections, falling back to top-level bullets before the first `##` when no highlights section exists; split code-span-aware bold lead-ins (`**Headline:** detail`, `**Headline.** detail`, `**Headline**: detail`, `**Headline** — detail`) into `(Option<title>, detail)` capped at 8 highlights (`truncated = true` if more exist), 100 graphemes per headline, and 360 graphemes per detail; strip HTML tags, `<https://...>` autolinks, and bare URLs (rewriting GitHub PR URLs to `(#N)`), with bounded bracket/URL scan windows guaranteeing linear `O(N)` parsing.

2. **Backward-compatible `UpdateCache` with `notes_loaded: bool`, offline fallback, and load-time re-sanitization.**
   - *Rationale:* Existing `update-check.json` files lack `latest_notes` and `notes_loaded`. Adding `#[serde(default)]` keeps existing caches valid; when a non-expired cache has `latest.is_newer_than(current)` and `!notes_loaded`, one live fetch populates notes and sets `notes_loaded = true`, falling back to the cached `UpdateAvailable` (with `notes: None`) if offline or unavailable. `parse_release_payload` also ignores `"prerelease": true` on stable builds, and `load_cache` re-sanitizes cached notes on load.

3. **Dedicated `Dialog::ReleaseNotes(ReleaseVersion)` modal with pinned footer and keyboard scroll.**
   - *Rationale:* Keeps toasts and Notification Center compact while letting users read up to 8 highlights comfortably with mouse wheel or keyboard (`j`/`k`/`Up`/`Down`/`PgUp`/`PgDn`, `Esc` to close). Footer pins **Download on GitHub** (strictly `UserAction::OpenRelease { version }`) and **Close** outside the scroll area.
   - *Settings dirty-state guard:* In **Settings → Health**, show **What's new** when settings have no unsaved edits (`!s.is_dirty()`), and keep **View release** when unsaved edits exist so opening the modal never silently discards a draft config edit.

4. **Rust-specific concerns:**
   - Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code.
   - UTF-8 safe Markdown flattening using char/slice boundaries only; `truncate_graphemes` prevents mid-grapheme slicing; all strings pass `clean_single_line` to prevent control/ANSI/bidi injection.

## Risks / Trade-offs

- **Risk:** Future releases with non-standard headings could miss bullet extraction. → **Mitigation:** Recognize both Riposte headings (`What’s new`, `What’s new and fixed`, `What’s included`) and GitHub auto-generated `What's Changed`, fall back to the intro summary if present, and show a clean fallback notice + validated GitHub link if empty.
- **Risk:** A user several versions behind only sees highlights from the latest release. → **Mitigation:** Explicitly requested simple scope (latest release only); the **Download on GitHub** button opens the release page where the full release list is one click away.
