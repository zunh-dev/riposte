## ADDED Requirements

### Requirement: Faithful check-rollup decoding when commits have no status checks

When a detailed pull request's head commit explicitly returns a null check rollup, the system MUST decode an empty check list (`No required checks`) unless branch protection requires specific status check contexts that have not reported yet. Missing head commits, omitted check-rollup fields, truncated check pages, malformed check nodes, or missing required status checks MUST continue failing closed as unknown checks.

#### Scenario: Null check rollup on a repository without required status checks decodes cleanly

- **WHEN** a detailed pull request's head commit returns `statusCheckRollup: null` and branch protection is absent, disables status checks, or configures zero required status check contexts
- **THEN** Riposte records an empty check list rather than unknown checks, displays `No required checks` in readiness, and leaves mergeability gating intact (`Blocked` pull requests remain not merge-ready)

#### Scenario: Null check rollup fails closed when branch protection requires specific checks

- **WHEN** a detailed pull request's head commit returns `statusCheckRollup: null` while branch protection requires status checks with non-empty or omitted required check lists, or when the commit omits `statusCheckRollup`
- **THEN** Riposte fails closed with unknown checks so merge readiness and holds wait until required check evidence arrives
