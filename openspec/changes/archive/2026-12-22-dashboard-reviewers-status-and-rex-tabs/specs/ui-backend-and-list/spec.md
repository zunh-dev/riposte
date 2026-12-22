## MODIFIED Requirements

### Requirement: Coherent frontend-agnostic dashboard snapshots

The UI backend MUST publish coherent dashboard snapshots with a strictly monotonic generation counter and zero terminal or GUI framework types. Each snapshot MUST expose configuration state (including `agent_tab_owner`), refresh metadata, full pre-filtered board classification (including typed readiness overview facts and pending review summaries), team counts, provider readiness, alerts, action outcomes, host capabilities, and week/report snapshots.

#### Scenario: Startup publishes cached state immediately before network refresh

- **WHEN** the live backend starts with previously cached pull requests in local storage
- **THEN** subscribers immediately receive a coherent initial snapshot from cache with generation 1 before any GitHub request finishes
- **AND** subsequent refreshes or local changes publish snapshots with strictly increasing generation numbers

### Requirement: Pull request board listing CLI

`riposte list [--json] [--team <KEY>] [--known] [--demo]` MUST display pull requests in exact dashboard board order (`Needs you`, `With agent`, `Waiting`, `Done today`) with sanitized plain-English lead statuses and shared typed readiness overview clauses, or structured sanitized JSON with `--json`. `--demo` MUST use the offline demo backend; `--known` MUST read local cache with zero GitHub calls; `--team <KEY>` MUST filter case-insensitively and exit with code 2 when unknown.

#### Scenario: List honors demo, cache-only, team filter, and JSON modes cleanly

- **WHEN** a user runs `riposte list --demo`, `riposte list --demo --json`, `riposte list --known`, or `riposte list --demo --team WEB`
- **THEN** plain mode outputs sanitized board-ordered groups with lead status and typed readiness overview clauses, `--json` outputs valid sanitized JSON preserving existing fields alongside structured overview facts, `--known` makes zero GitHub calls, and `--team UNKNOWN` exits with code 2

## ADDED Requirements

### Requirement: Periodic live session liveness polling

The live backend MUST poll linked session liveness at startup and every 30 seconds while active sessions exist (never in demo mode), confirming unexpected Rex disappearance only after two consecutive complete inventories at least 30 seconds apart with no intervening positive heartbeat or live native process, and never inferring exit from unsupported, malformed, or failed probes.

#### Scenario: Two consecutive complete Rex misses confirm unexpected exit while a single miss does not

- **WHEN** the live backend observes an active Rex-hosted session missing on one complete Rex inventory versus two consecutive complete inventories 30 seconds apart with no intervening heartbeat or live native process
- **THEN** a single missing observation never marks the session unexpectedly stopped
- **AND** two consecutive complete missing observations confirm an unexpected exit, expose the recovery record, and emit the stopped alert once
