# Proposal

## Why

Issue #17 delivers Riposte's Week screen and personal eight-week flow metrics (`docs/product.md#the-week` and `docs/design.md#week`). Developers need a calm, personal, working-hours-accurate view of merged pull requests, review turnaround, agent share, stuck open pull requests, and eight-week trends without noisy holiday outliers, team leaderboards, or GitHub mutations.

## What Changes

- Extend the pure domain metrics engine in `crates/riposte-core/src/week.rs` with ISO 8601 week math (supporting 53-week years such as `2026-W53`), exact working-hours interval calculation excluding draft and closed periods, rolling eight-week series and medians, direct-request-only review response times, bot-aware round counting vs human-only first review waits, distinct multi-agent PR accounting, plain-word trends (`>= 3` samples and `>= 20%` change), 8-cell sparklines (Unicode and narrow ASCII), stuck open PR detection, and holiday-aware last-working-day reminder timing.
- Add strictly read-only eight-week historical GitHub GraphQL backfill (zero comment bodies, zero mutations) in `crates/riposte-app`, persisting only raw events and per-owner watermarks while enforcing the 1,000-point low-quota deferral threshold and shared 400/500 points/hour GraphQL budget reservations.
- Wire `LiveBackend` and `DemoBackend` so Week snapshots populate deterministically across eight navigable weeks, clear the Friday afternoon reminder on Week visit, and trigger non-blocking budgeted backfill.
- Add the `riposte week [YYYY-WNN]` CLI subcommand supporting plain sanitized summaries, `--json`, and `--demo` with strict validation and deterministic exit codes.
- Implement the full responsive Week TUI screen (`120x36` wide, `80x28` medium, `42x24` and `38x16` phone) in `crates/riposte-tui/src/week_view.rs` plus `insta` golden snapshots and behavioral tests.

## Capabilities

### New Capabilities

- `weekly-numbers`: Pure working-hours eight-week metrics, read-only budgeted historical backfill, Week backend handoff, `riposte week` CLI output, and responsive Week TUI screen with sparklines, stuck PRs, and golden verification.

### Modified Capabilities

None.

## Impact

- Keeps `crates/riposte-core` 100% pure synchronous Rust, `crates/riposte-app` 100% UI-free, and all GitHub access strictly read-only with zero new dependencies.
