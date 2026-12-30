# github-read-only-refresh Specification

## Purpose

Executes external programs through one shell-free boundary, enforces read-only GitHub GraphQL access, and keeps cached pull request snapshots fresh within strict hourly point budgets.

## Requirements

### Requirement: Single argv-only subprocess execution boundary

The system MUST spawn external programs solely through explicit executable and argument arrays without invoking a shell, terminate streaming child processes when dropped, enforce explicit timeouts on request-response commands, and support an injectable clock for deterministic timing.

#### Scenario: Command timeout and missing binary return typed errors without shell interpolation

- **WHEN** a command exceeds its timeout or references a non-existent executable or argument containing shell metacharacters
- **THEN** execution never invokes a shell, terminates timed-out commands, and returns a structured timeout or binary-not-found error

### Requirement: Strict read-only GraphQL query guard

The system MUST lex every GraphQL document skipping `#` comments, double-quoted strings with escapes, and triple-quoted block strings, and MUST reject any `mutation` or `subscription` operation before contacting GitHub while permitting read-only `query` operations and anonymous query shorthand.

#### Scenario: Mutations and subscriptions are rejected while comments and strings are allowed

- **WHEN** a GraphQL document contains `mutation { ... }`, `subscription { ... }`, or `query A {} mutation B {}`
- **THEN** the read-only guard rejects the document
- **AND** a query containing the word `mutation` only inside a `#` comment, quoted string, or triple-quoted block string is accepted

### Requirement: Read-only GitHub CLI integration and error classification

The system MUST invoke `gh api graphql` strictly with guarded read-only queries, parse GraphQL `rateLimit` cost, remaining points, and reset timestamp, classify missing or expired GitHub credentials distinctly as authentication-required (exit code 3), and distinguish network offline and rate-limit failures cleanly.

#### Scenario: Unauthenticated GitHub CLI maps to auth-required classification

- **WHEN** `gh api graphql` exits non-zero reporting missing login or expired authentication token
- **THEN** the reader returns an authentication-required error distinct from generic offline or rate-limit errors

### Requirement: Two-step overview and incremental batched detail refresh

The system MUST run a 4-bucket aliased overview query filtered to configured owners and update bots without comment bodies while capturing `mergeStateStatus` in the overview fingerprint. It MUST batch up to 4 pull requests per detail query capturing `mergeStateStatus`, `reviewDecision`, `reviewRequests` completeness, `reviews` truncation, and `reviewThreads` IDs, resolution, and opening authors without comment bodies, failing closed on missing or mismatched thread payloads.

#### Scenario: Changed and stale pull requests batch up to 4 per detail query without storing comments

- **WHEN** 6 pull requests require detail refreshes (changed fingerprints including `mergeStateStatus` transitions, active PRs with pending checks or unknown mergeability aged at least 30 seconds, or quiet stale entries aged at least the quiet stale threshold)
- **THEN** the engine issues 2 batched detail queries (4 then 2 pull requests), sanitizes titles, authors, branches, check names, and thread opener logins, and persists snapshots with zero comment bodies

#### Scenario: Merge state transitions trigger immediate detail refresh without waiting for staleness

- **WHEN** an open pull request's overview `mergeStateStatus` changes (for example from `UNKNOWN` to `CLEAN` or from `CLEAN` to `BEHIND`) while `updatedAt` and counts remain unchanged
- **THEN** the overview fingerprint changes and the pull request enters the changed detail batch on that refresh cycle

#### Scenario: Detail query captures review-request completeness metadata

- **WHEN** a detailed pull request has `reviewRequests` with `totalCount = 24` and `pageInfo.hasNextPage = true`, `mergeStateStatus = BLOCKED` or `BEHIND`, `reviews.pageInfo.hasPreviousPage = true`, or `reviewThreads` with resolved/unresolved threads authored by Mina and Jonas
- **THEN** Riposte records `review_requests_total = Some(24)`, `review_requests_truncated = true`, faithful `Mergeability::Blocked` or `Mergeability::Behind` (never overwritten by `reviewDecision`), independent `review_decision`, sanitized thread `id` and opening author logins with `threads_truncated` and `reviews_truncated` flags (failing closed on missing/malformed `reviews` or `reviewThreads` connections, missing pagination metadata, count mismatches, or duplicate thread IDs), and `detail_loaded = true`

### Requirement: Refresh cadence, coalescing, budget, and rate-limit backoff

The system MUST refresh on the configured `[refresh].focused` cadence (default 30 seconds) while focused and `[refresh].unfocused` cadence (default 2 minutes) while unfocused, coalesce immediate refreshes to a 5-second minimum interval except per-revision hold verifications, apply focus and config cadence changes immediately without retaining stale longer delays, honor the rolling 60-minute budget ledger, back off below 500 remaining quota points, and defer backfill below 1,000 remaining points.

#### Scenario: Coalescing, rolling budget, and low-quota thresholds govern refresh execution

- **WHEN** an immediate refresh is requested within 5 seconds of the prior refresh, or remaining GitHub quota drops below 500 or 1,000 points
- **THEN** duplicate non-hold refreshes coalesce without reverting the next scheduled delay to an unfocused interval, hold-verification reads bypass the non-hold cooldown per revision, quota below 500 backs off refresh cadence, and quota below 1,000 sets backfill deferral

#### Scenario: Focus gain and live config reload reschedule promptly

- **WHEN** the window regains focus after an unfocused refresh or `[refresh]` is shortened via live configuration reload
- **THEN** the backend reschedules the next refresh against the active focused or reloaded interval instead of waiting out the earlier longer delay

### Requirement: Immediate cached startup and event-stream fallback

The system MUST load sanitized cached pull request snapshots and the last complete refresh timestamp immediately on startup without hitting the network, and MUST probe optional event-stream support cleanly, defaulting to 90-second read-only polling when `gh event listen` is unavailable.

#### Scenario: Startup serves cached snapshots offline and falls back to 90-second polling

- **WHEN** Riposte starts with previously stored snapshots and no verified event-stream extension is installed
- **THEN** cached snapshots and last refresh time load immediately without invoking `gh`, and event-stream detection falls back to 90-second polling

### Requirement: Configured-repository scoping for update-bot overview queries

The overview update-bot search bucket MUST include only pull requests belonging to configured repositories (the case-insensitive union of `[[team]].repos` and `[[repo]].name`) under configured `owners`. When no configured repositories exist under `owners` (including minimal `owners`-only configurations), the overview query MUST omit the update-bot bucket while keeping `authored`, `reviewRequested`, and `reviewed` buckets owner-scoped.

#### Scenario: Update-bot overview bucket scopes to configured repositories and omits unconfigured repos

- **WHEN** `owners = ["acme"]`, configured repositories contain `acme/web-app` and `acme/api`, and `acme/other-tool` has an open Dependabot pull request without a viewer review request
- **THEN** the update-bot overview query scopes to configured repositories and drops `acme/other-tool` update-bot nodes before detail fetches and snapshot persistence
- **AND** an open Dependabot pull request in `acme/other-tool` returned in `reviewRequested` or `reviewed` is retained

#### Scenario: Minimal owners-only configuration omits the update-bot overview bucket

- **WHEN** `owners = ["acme"]` with zero `[[team]].repos` and zero `[[repo]]` entries
- **THEN** the overview query runs with only the `authored`, `reviewRequested`, and `reviewed` buckets and omits the update-bot search bucket

### Requirement: Faithful check-rollup decoding when commits have no status checks

When a detailed pull request's head commit explicitly returns a null check rollup, the system MUST decode an empty check list (`No required checks`) unless branch protection requires specific status check contexts that have not reported yet. Missing head commits, omitted check-rollup fields, truncated check pages, malformed check nodes, or missing required status checks MUST continue failing closed as unknown checks.

#### Scenario: Null check rollup on a repository without required status checks decodes cleanly

- **WHEN** a detailed pull request's head commit returns `statusCheckRollup: null` and branch protection is absent, disables status checks, or configures zero required status check contexts
- **THEN** Riposte records an empty check list rather than unknown checks, displays `No required checks` in readiness, and leaves mergeability gating intact (`Blocked` pull requests remain not merge-ready)

#### Scenario: Null check rollup fails closed when branch protection requires specific checks

- **WHEN** a detailed pull request's head commit returns `statusCheckRollup: null` while branch protection requires status checks with non-empty or omitted required check lists, or when the commit omits `statusCheckRollup`
- **THEN** Riposte fails closed with unknown checks so merge readiness and holds wait until required check evidence arrives

### Requirement: Read-only repository merge-method and merge-queue metadata

Batched detail GraphQL queries MUST fetch read-only scalar fields `mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, and `viewerDefaultMergeMethod` on each repository alongside `isMergeQueueEnabled` and `isInMergeQueue` on each pull request without increasing query point cost.

#### Scenario: Detail query decodes repository merge methods and merge-queue flags without extra GraphQL cost

- **WHEN** a batched detail response returns `mergeCommitAllowed = false`, `squashMergeAllowed = true`, `rebaseMergeAllowed = false`, `viewerDefaultMergeMethod = "SQUASH"`, `isMergeQueueEnabled = false`, and `isInMergeQueue = false`
- **THEN** Riposte records `repo_merge_methods` allowing only `Squash` with default `Squash` and `merge_queue_enabled = false`, `in_merge_queue = false`

### Requirement: Guarded direct merge execution via gh CLI

The system MUST isolate direct GitHub merges inside a single argv-only executor invoking `gh pr merge <number> --repo <owner>/<repo>` with `--match-head-commit <40-char-sha>` (and strategy flag unless queued) without a shell, `--admin`, `--auto`, `--delete-branch`, or a local repository folder, while keeping GraphQL strictly read-only.

#### Scenario: Guarded merge executor constructs shell-free SHA-pinned arguments and rejects invalid SHAs

- **WHEN** executing a direct squash merge for `acme/web-app#95` at a valid 40-character commit SHA versus an invalid or truncated SHA
- **THEN** the valid request invokes `gh pr merge 95 --repo acme/web-app --squash --match-head-commit <40-char-sha>` directly via argv without `--admin`, `--auto`, or `--delete-branch`
- **AND** a merge-queue request omits the merge strategy flag while retaining `--match-head-commit <40-char-sha>`
- **AND** an invalid or short commit SHA is rejected before spawning `gh`

### Requirement: Read-only repository permission and external-contributor metadata

Batched detail GraphQL queries MUST fetch read-only scalar fields `viewerPermission` on each repository alongside `isCrossRepository` and `authorAssociation` on each pull request without increasing detail query point cost, and overview queries MUST carry `isCrossRepository` and `authorAssociation` at zero extra node cost so overview-only external fork pull requests clamp default finish mode before details load.

#### Scenario: Detail query decodes viewer permission and external fork association cleanly

- **WHEN** a batched detail response returns `viewerPermission = "ADMIN"`, `isCrossRepository = true`, and `authorAssociation = "FIRST_TIME_CONTRIBUTOR"`
- **THEN** Riposte records `viewer_permission = Admin`, `is_cross_repository = true`, and `author_association = FirstTimeContributor` at zero additional GraphQL detail cost

### Requirement: Opt-in maintainer repository overview discovery

When at least one configured `[[repo]]` with `maintainer = true` belongs to configured `owners`, the overview query MUST include a paginated `maintainerPrs` bucket (omitting those repos from `botPrs` and reserving 3 points only when both buckets are active). Follow-up pages MUST stay within rolling budget and page caps; incomplete discovery MUST preserve unseen cached open snapshots in maintained repos as a partial refresh.

#### Scenario: Maintainer repositories discover unrequested external pull requests without flooding other repos

- **WHEN** `owners = ["acme"]`, `acme/design-kit` sets `maintainer = true`, `acme/web-app` leaves `maintainer = false`, and an external contributor opens an unrequested pull request in each repository
- **THEN** the overview query includes the `acme/design-kit` external pull request via the maintainer bucket while excluding the unrequested `acme/web-app` pull request
- **AND** `acme/design-kit` is not duplicated in the update-bot bucket

#### Scenario: Maintainer-only repository setup keeps 4 overview buckets

- **WHEN** every configured repository under `owners` sets `maintainer = true`
- **THEN** the overview query omits the redundant update-bot bucket and stays within 4 buckets (2 worst-case points)

#### Scenario: Paginated and incomplete maintainer discovery preserves open PRs past 50 results

- **WHEN** `maintainerPrs` returns `pageInfo.hasNextPage = true` across maintained repositories
- **THEN** Riposte fetches follow-up pages within rolling budget and per-refresh page bounds and merges PRs beyond the first 50 results
- **AND** if pagination stops early due to budget, page limits, or a missing cursor, Riposte preserves unseen active cached snapshots (including bot PRs) in maintained repositories and returns a partial refresh without advancing `last_complete_refresh_at`
