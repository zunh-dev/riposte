## MODIFIED Requirements

### Requirement: Three exact interrupt reasons

Riposte MUST generate alerts ONLY for three conditions: (1) New — another person's open pull request appears in the user's list (never the user's own), (2) Person needed — a linked agent asks a question, holds for go-ahead, waits for terminal permission or sign-in, or is confirmed to have stopped unexpectedly, and (3) Merged — one of the user's or reviewed pull requests merges. CI failures, routine comments, pushes, unconfirmed agent inactivity, and waiting states MUST NOT produce alerts.

#### Scenario: Only the three interrupt reasons produce alerts

- **WHEN** Riposte evaluates a board containing a newly appeared teammate pull request, an agent hold, a merged pull request, a CI failure on the user's pull request, and a waiting pull request
- **THEN** Riposte produces alert events only for the teammate pull request, the agent hold, and the merged pull request
- **AND** the CI failure, waiting pull request, and the user's own newly opened pull request produce no alerts

#### Scenario: Unconfirmed agent inactivity and normal wakeups produce no stopped alert

- **WHEN** a linked agent returns from `watch` or goes silent for 15 minutes without a confirmed unexpected exit
- **THEN** Riposte emits no stopped alert
