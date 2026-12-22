## MODIFIED Requirements

### Requirement: Two-step overview and incremental batched detail refresh

The system MUST run a 4-bucket aliased overview query (authored, review-requested, reviewed, and bot pull requests) filtered to configured owners and update bots without comment bodies (marking overview-only snapshots as not yet detailed), then fetch incremental details batched up to 4 pull requests per query including `reviewRequests` completeness metadata (`totalCount` and `pageInfo { hasNextPage }`), sanitizing all external text before caching.

#### Scenario: Changed and stale pull requests batch up to 4 per detail query without storing comments

- **WHEN** 6 pull requests require detail refreshes (changed fingerprints and stale entries aged at least 5 minutes)
- **THEN** the engine issues 2 batched detail queries (4 then 2 pull requests), sanitizes titles, authors, branches, and check names, and persists snapshots with zero comment bodies

#### Scenario: Detail query captures review-request completeness metadata

- **WHEN** a detailed pull request has `reviewRequests` with `totalCount = 24` and `pageInfo.hasNextPage = true`
- **THEN** Riposte records `review_requests_total = Some(24)`, `review_requests_truncated = true`, and `detail_loaded = true`
