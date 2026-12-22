## MODIFIED Requirements

### Requirement: Sanitized metadata storage without comment bodies

The system MUST persist sanitized pull request metadata snapshots (including review-request completeness and detail-loaded flags), refresh and rate-limit state, per-role seen markers, linked sessions (including `unexpected_exit_at` lifecycle evidence for confirmed unexpected exits while releasing active PR reservations), holds, questions, timeline events, report checksums, alert deduplication keys, and GraphQL budget entries while never persisting comment bodies.

#### Scenario: Pull request snapshot and seen marker round-trip cleanly

- **WHEN** a sanitized pull request snapshot and per-role seen marker are stored and read back
- **THEN** all structured metadata, readiness fields, and `was_merge_ready` markers match exactly with no comment body fields persisted

#### Scenario: Confirmed unexpected exit persists across reloads without blocking a replacement launch

- **WHEN** a linked session is marked unexpectedly exited in local storage
- **THEN** the unexpected exit timestamp survives database reopen for recovery display while reserving a replacement active session for the same pull request succeeds cleanly and supersedes the prior exit record
