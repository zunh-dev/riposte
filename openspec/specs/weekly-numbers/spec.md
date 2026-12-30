# weekly-numbers Specification

## Purpose

Defines Riposte's personal eight-week working-hours metrics, rolling trends and sparklines, strictly read-only budgeted historical backfill, `riposte week` metrics CLI, and responsive Week terminal screen.

## Requirements

### Requirement: ISO 8601 week navigation and date range formatting

Riposte MUST parse, format, and shift ISO 8601 week identifiers (`YYYY-WNN`) accurately across 52-week and 53-week years such as `2026-W53`, building an ordered rolling 8-week window ending at the selected week. Local Monday-to-Sunday date ranges MUST format cleanly in wide form (`14–20 Dec 2026`, `30 Nov–6 Dec 2026`, `28 Dec 2026–3 Jan 2027`) and compact phone form (`14–20 Dec`, `30 Nov–6 Dec`, `28 Dec–3 Jan`), never advancing past the current week.

#### Scenario: 53-week ISO year boundaries and wide vs compact date ranges

- **WHEN** a user navigates across `2026-W52`, `2026-W53`, and `2027-W01` or formats cross-month and cross-year weeks
- **THEN** stepping forward from `2026-W52` reaches `2026-W53` before `2027-W01`, stepping backward reverses identically, and date ranges format without losing month or year boundaries

### Requirement: Working-hours calculation excluding drafts, closed periods, and days off

All weekly elapsed durations MUST count strictly inside configured working days and daily working hours, excluding configured days off and honoring daylight saving time transitions. Time spent while a pull request is a draft or closed MUST be excluded from ready-to-merged duration, first human review wait, and stuck idle age.

#### Scenario: Draft, closed, weekend, and day-off periods are excluded from elapsed time

- **WHEN** a pull request is opened as a draft, marked ready Friday at 16:00, closed over a holiday Monday, reopened Tuesday at 09:00, and merged Tuesday at 10:00 under `09:00-17:00` hours
- **THEN** only the 2 working hours spent open and ready for review are counted

### Requirement: Personal delivery and review medians across eight weeks

Merged pull requests MUST belong to the local ISO week of merge, reporting merged counts per configured team in order, median ready-to-merged working duration, median wait for first human review, and median review rounds. Bot remarks MUST count as review rounds but MUST NEVER count as first human review. Review metrics MUST report non-self reviews given and median working response time to direct individual review requests only, ignoring team-wide requests.

#### Scenario: Bot reviews count as rounds without replacing first human review or direct requests

- **WHEN** a bot requests changes followed by an author push and later Mina submits the first human review, while a separate pull request requests only a team review from the user
- **THEN** the bot exchange increments review rounds, first human review wait runs until Mina's review, and the team-wide request is excluded from the user's direct review response median

### Requirement: Agents' share and multi-provider participation

Agents' share MUST report rounds handled while an agent session was active out of total rounds, distinct pull requests worked by any agent out of total pull requests, total calling-you-in interventions during the selected week, and per-provider counts in canonical picker order (`Claude`, `Antigravity`, `Codex`, `Grok`). A pull request worked by multiple providers MUST count once in the combined pull request total.

#### Scenario: Multi-provider pull request counts once in combined total

- **WHEN** `acme/web-app#95` has active sessions from both `Claude` and `Codex` during the selected week
- **THEN** both providers reflect their participation in canonical picker order while the combined pull request total counts `acme/web-app#95` only once

### Requirement: Stuck open pull requests and plain-word trends

Stuck pull requests MUST list open ready-for-review pull requests quiet for at least 2 working days where the signed-in viewer is involved (authored, requested reviewer or team, reviewed, active/recorded session, or viewer-involved overview), ordered longest-stuck first, with sanitized titles, working idle duration, and plain-English wait summaries. Trend wording (`faster` or `slower`) requires at least 3 samples and a 20% change (`steady` within 20%). Teammates MUST NEVER be ranked.

#### Scenario: Trend threshold requires at least 3 samples and 20% change

- **WHEN** a metric has 2 samples differing by 40% versus 3 samples differing by 19% versus 3 samples differing by 20%
- **THEN** the 2-sample week omits any trend word, the 19% week reports `steady`, and the 20% week reports `faster` or `slower`

#### Scenario: Unrelated organization pull requests are excluded from stuck pull requests

- **WHEN** cached open pull requests include an author-owned PR quiet for 3 working days, a teammate PR requesting the viewer's review quiet for 4 working days, and an unrelated bot PR quiet for 99 working days where the viewer is neither author, requested reviewer, reviewer, nor session owner
- **THEN** only the viewer's authored and review-requested pull requests appear in Stuck pull requests and the unrelated bot PR is excluded

### Requirement: Eight-cell sparklines with Unicode and narrow ASCII modes

Each metric series MUST render as exactly 8 ordered cells from oldest to newest using half-up integer scaling `round(7 * value / max)` across `▁▂▃▄▅▆▇█` (all-zero values using level 0) with `·` reserved strictly for missing samples. On ambiguous-wide hosts, sparklines MUST substitute `12345678` for levels and `.` for missing samples.

#### Scenario: Sparklines handle ties half-up, all-zero series, missing gaps, and ASCII mode

- **WHEN** an eight-week series contains missing weeks, all-zero values, or half-way ties
- **THEN** missing weeks render `·` (`.` in ASCII mode), all-zero samples render `▁` (`1` in ASCII mode), and half-way ties round upward consistently

### Requirement: Strictly read-only budgeted eight-week historical backfill

Historical backfill MUST fetch read-only pull request metadata and raw timeline events across the 8-week window with zero comment bodies and zero GitHub mutations, persisting only raw events and per-owner watermarks without storing derived aggregates. Backfill MUST defer with a low-quota notice whenever remaining GitHub GraphQL quota is below 1,000 points and MUST honor the shared 400/500 points/hour budget ledger.

#### Scenario: Backfill defers below 1,000 quota points and honors hourly budget

- **WHEN** remaining GitHub GraphQL quota is 999 points or rolling hourly spend reaches the 400-point background threshold
- **THEN** historical backfill defers cleanly without issuing extra GraphQL requests, preserves cached weekly numbers, and surfaces the deferred low-quota state

### Requirement: Responsive Week terminal screen and `riposte week` CLI

`riposte week [YYYY-WNN] [--json] [--demo]` MUST reject malformed or future ISO weeks with exit code 2, print sanitized plain-English metrics or JSON, and degrade cleanly offline. The Week screen MUST render wide (`>= 110`), medium (`70..=109`), and phone (`38..=69`) layouts below any pinned auto warning, showing cached numbers during backfill, `Loading eight weeks. First run takes about 15–20 s.` when empty, `Good` styling only on `faster`, and full key/pointer navigation.

#### Scenario: Week CLI validation and responsive TUI layout invariants

- **WHEN** a user runs `riposte week 2099-W01`, `riposte week --demo --json`, or opens Week on `120x36`, `80x28`, `42x24`, and `38x16` viewports with a pinned automatic-finish warning
- **THEN** the future week exits with code 2, demo JSON outputs valid sanitized metrics, and the TUI keeps the pinned warning visible above Week with working week navigation and scrolling
