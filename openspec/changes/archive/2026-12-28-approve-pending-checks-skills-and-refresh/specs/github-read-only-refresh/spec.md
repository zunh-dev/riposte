## MODIFIED Requirements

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
