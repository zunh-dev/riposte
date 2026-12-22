# Proposal: Repository-First PR Rows, Consistent PR Number Emphasis, and Blocker-First Status

## Why

Daily multi-repo use surfaced one visual bug and two row-scannability issues on the pull request board:

1. **Non-authored PR numbers looked unhighlighted.** Only authored PR numbers received color emphasis (`Yours`), while teammate and update-bot PR numbers rendered in muted `Quiet` gray, making a teammate PR look broken beside several cyan-highlighted authored PRs.
2. **Board rows were crowded with low-signal status noise.** Line 1 packed title, points, author, `repo#number`, and age at shifting horizontal positions; line 2 concatenated satisfied and redundant facts (`Claude is watching · Checks pass · Merge status pending · No approvals · 4 reviews pending`), often wrapping onto a third line. In addition, GitHub's `mergeStateStatus = BLOCKED` (returned on every unapproved PR under branch protection), `BEHIND`, and `UNSTABLE` were all collapsed into `Mergeability::Unknown`, producing bogus `Merge status pending` text across both board rows and Details.
3. **Repositories were difficult to locate quickly.** When one project spans both UI and API repositories (such as `acme/web-app` and `acme/api` under team `WEB`), a floating muted `repo#number` inside line 1 could not be scanned vertically.

## What Changes

- **Repository-first aligned desktop rows and phone card border identity:** Anchor every desktop row (`Needs you`, `With agent`, `Waiting`, `Done today`, and Find previews) to a fixed surface-derived repository column (`R` = 10/12/16/20 cells) and 5-cell `#number` column on line 1 with an explicit ownership byline (`by you`, `by @Mina`, `by bot`) beneath it on line 2, aligning titles and statuses at inner column `R + 11`. On narrow/phone cards (`38..=69`), move `{repo}#{number} by {author} … {age}` into the top border so title and status keep full card width without increasing card height. Middle-ellipsize long repository names to preserve distinguishing suffixes and disambiguate cross-owner collisions with `owner/repo`.
- **Consistent bold PR number highlighting across all roles:** Style repository names in bold `Text`, authored PR numbers in bold `Yours` (`BOLD + UNDERLINED` in `NO_COLOR`), and teammate/bot PR numbers in bold `Others` (`BOLD` in `NO_COLOR`) on board rows, `Done today`, Find, and split-styled Details identity lines (including style-preserving `OSC 8` hyperlinks).
- **Faithful mergeability states and zero-cost thread authorship:** Distinguish `Mergeable`, `Conflicting`, `Behind`, `Blocked`, `Unstable`, and `Unknown` in `riposte-core` and `riposte-app::github` while keeping `is_merge_ready` strictly fail-closed on `Mergeable` alone. Suppress generic `Blocked` text when known blockers already explain it and surface `Blocked by repo rules` only when unexplained. Extend `reviewThreads(first: 50)` in the read-only detail query to fetch opening comment author metadata (`comments(first: 1) { nodes { author { __typename login } } }`, verified at unchanged `cost = 2` / `nodeCount = 1004` for 4-PR batches with zero comment bodies) plus explicit thread/review completeness flags.
- **Structured blocker-first row explanation (`RowStatus`):** Replace automatic concatenation of every readiness fact on board rows, Find, and plain `riposte list` with a deterministic role-aware primary blocker, optional secondary clause, and concise right-aligned `With agent` activity (`Claude` when watching; `Codex fixing`, `Grok reviewing`, `Claude rechecking`, `Antigravity working` when actively working). Keep full readiness verification in Details, fix Medium/Phone Details title/identity wrapping and typed pending-review placement, preserve `riposte list --json` fields while adding `row_status`, `mergeability`, and `thread_summary`, and expand Find matching across all complete source fields.

## Capabilities

### New Capabilities

### Modified Capabilities

- `dashboard-baseline`: Replace right-aligned row metadata and concatenated readiness dumps with repository-first fixed columns, bold role-colored PR numbers, explicit ownership bylines, phone top-border identity, split-styled Details identity, and Medium/Phone Details wrapping fixes.
- `pull-request-state-and-attention`: Add faithful `Mergeability` variants, thread authorship and completeness metadata, role-specific blocker-first `RowStatus` explanation (own, teammate, bot, `With agent`, and agent interruptions), and typed readiness items.
- `github-read-only-refresh`: Map GitHub `mergeStateStatus` faithfully without collapsing `BLOCKED`/`BEHIND`/`UNSTABLE` into `Unknown`, fetch first-comment thread authors without comment bodies, and preserve explicit review and thread completeness.
- `ui-backend-and-list`: Render compact repository-aligned blocker-first plain `riposte list` output while retaining backwards-compatible JSON fields and adding additive `row_status`, `mergeability`, and `thread_summary`.
- `dashboard-interactions-and-phone`: Match Find queries against complete source fields (including bylines, compact status clauses, and watching/activity labels) and render Find previews and phone cards with the shared repository-first geometry.
- `skill-workflow-cli`: Make backend hold verification action-aware so `Approve` holds verify cleanly on protected (`Blocked`/`Behind`) branches and pre-existing open review threads/change requests while latching full review/thread fingerprints to supersede on any subsequent change, keeping `Merge` and `ApproveAndMerge` strictly fail-closed.

## Impact

- Pure domain model and classification rules in `crates/riposte-core` (`pull.rs`, `board.rs`, `agent.rs`).
- Read-only GitHub decoding, hold verification, snapshots, and demo fixtures in `crates/riposte-app` (`github.rs`, `flows.rs`, `store.rs`, `demo.rs`, `backend.rs`).
- Responsive TUI views, Details, Find previews, `OSC 8` emission, and golden `insta` snapshots in `crates/riposte-tui` (`views.rs`, `dialogs.rs`, `interaction.rs`, `terminal.rs`, `tests/`).
- Plain and JSON `riposte list` output in `crates/riposte/src/main.rs`.
- Documentation updates in `docs/design.md`, `docs/architecture.md`, and `docs/product.md`.
