# Proposal

## Why

On GitHub, clicking "Add single comment" on a pull request diff line (or posting individual inline review comments through the REST API) creates a separate `PullRequestReview` timeline node with `state: "COMMENTED"` and `comments.totalCount = 1` for every comment. Batched comment-only reviews similarly carry `state: "COMMENTED"` with `comments.totalCount = N`.

Riposte already captures `comments.totalCount` as `points_raised`, but TUI History ignored `points_raised` for `ReviewVerdict::Commented` and always rendered `👀 {Actor} reviewed`, while neither TUI History nor `riposte history` condensed back-to-back single-comment bursts from the same author. As a result, four inline comments left within the same minute rendered as four identical `16:55  👀 Mina reviewed` rows—misstating inline comments as four formal reviews and crowding earlier timeline events out of wide (6-row) and medium (2-event) Details views.

## What Changes

- Add a pure, order-symmetric display condensation rule in `riposte-core::pull` (`condense_history_events`) that merges consecutive same-author `ReviewSubmitted` events with `verdict == ReviewVerdict::Commented` and `points_raised > 0` when adjacent events fall within 5 minutes (`300` seconds) on the same local calendar day, summing `points_raised` (saturating) at the latest timestamp without mutating persisted raw events.
- Update TUI History formatting in `riposte-tui` (wide Details, medium Details, and phone History) to condense comment-review bursts before slicing (`take(6)` on wide, top 2 on medium) and render comment-only reviews with `points_raised > 0` using `💬` and `{Actor} left 1 comment` / `{Actor} left N comments` (`You` for the viewer), keeping `👀 {Actor} reviewed` only when `points_raised == 0` or the review verdict is `Dismissed`.
- Update `riposte history` in `riposte-app` to apply the same burst condensation and render comment-only reviews with `points_raised > 0` as `{author} left 1 comment` / `{author} left N comments` (preserving `Reviewed by {author}` when `points_raised == 0`).
- Document the History wording and emoji choice in `docs/design.md` and update affected golden snapshots and tests.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `dashboard-baseline`: Render comment-only reviews with inline comments in History as `💬 {Actor} left 1 comment` / `{Actor} left N comments` and condense consecutive same-author bursts within 5 minutes on the same local day before slicing.
- `skill-workflow-cli`: Condense consecutive same-author comment-only review bursts within 5 minutes on the same local day and render inline-comment reviews as `{author} left 1 comment` / `{author} left N comments` in `riposte history`.

## Impact

- `crates/riposte-core/src/pull.rs`: add `COMMENT_REVIEW_BURST_GAP_SECS` and `condense_history_events`, plus unit tests covering single comments, bursts, minute/day boundaries, non-consecutive interruptions, `points_raised == 0`, different verdicts/authors, and oldest-first vs newest-first reversal invariance.
- `crates/riposte-tui/src/views.rs` & `crates/riposte-tui/tests/snapshots/`: apply `condense_history_events` before slicing History across wide, medium, and phone surfaces, update `ReviewVerdict::Commented` rendering when `points_raised > 0`, add unit/render tests, and update affected golden snapshots.
- `crates/riposte-app/src/flows.rs` & `crates/riposte-app/tests/skill_flows.rs`: apply `condense_history_events` in `condense_history_entries`, update `format_timeline_event_kind` for `ReviewVerdict::Commented` with `points_raised > 0`, and add tests.
- `docs/design.md`: document History comment-only review copy in the Words and symbols table.
