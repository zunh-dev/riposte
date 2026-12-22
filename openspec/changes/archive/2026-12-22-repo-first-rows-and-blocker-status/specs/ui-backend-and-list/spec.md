## MODIFIED Requirements

### Requirement: Pull request board listing CLI

`riposte list [--json] [--team <KEY>] [--known] [--demo]` MUST display pull requests in board order using aligned canonical slugs, ownership bylines, and blocker-first `RowStatus`, or sanitized JSON preserving existing fields while adding `row_status`, `mergeability`, and `thread_summary`. `--demo` uses the demo backend; `--known` reads cache only; `--team <KEY>` filters case-insensitively and exits 2 when unknown.

#### Scenario: List honors demo, cache-only, team filter, and JSON modes cleanly

- **WHEN** a user runs `riposte list --demo`, `riposte list --demo --json`, `riposte list --known`, or `riposte list --demo --team WEB`
- **THEN** plain mode outputs sanitized board-ordered groups with aligned canonical slugs, ownership bylines, and blocker-first status clauses, `--json` outputs valid sanitized JSON preserving existing fields alongside `row_status`, `mergeability`, and `thread_summary`, `--known` makes zero GitHub calls, and `--team UNKNOWN` exits with code 2
