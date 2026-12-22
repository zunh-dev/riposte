## MODIFIED Requirements

### Requirement: Session auto-linking and heartbeats

Every skill workflow command (`state`, `watch`, `hold`, `ask`, `history`, `done`) MUST accept a validated PR slug or GitHub URL, link or update a local session, and exit 2 on invalid input. Non-waiting commands (`state`, `history`, `ask`) MUST default activity to `Working` when absent. Waiting commands (`watch`, `hold`) MUST emit 30-second heartbeats and atomically resume `Working` on normal wakeups guarded by session and PR identity.

#### Scenario: Skill commands accept slugs and canonical URLs and emit 30-second heartbeats

- **WHEN** an agent invokes `state`, `watch`, or `hold` with `acme/web-app#95` or `https://github.com/acme/web-app/pull/95` and provider environment metadata
- **THEN** Riposte links or updates the local session for that pull request and waiting commands refresh heartbeats every 30 seconds until exit

#### Scenario: Skill commands default to Working and watch wakeups never flip to stopped

- **WHEN** a hand-started agent runs `riposte state acme/web-app#95 --role author` or `riposte watch acme/web-app#95 --role author` wakes up on newly arrived review feedback
- **THEN** the linked session records active `Working` with a fresh heartbeat rather than falling through to stopped
