## MODIFIED Requirements

### Requirement: Commit-pinned go-ahead confirmation and scroll-to-confirm gating

Go-ahead confirmation MUST display agent, action, full 40-character commit SHA, checks, reviews, impact, full unellipsized review text, and `"Only {Agent} will act on this commit."`. Cancel MUST start underlined, Enter MUST remain inert, and confirmation MUST stay disabled until backend verification succeeds, the hold heartbeat is younger than 90 seconds, and any overflowing plan is scrolled to the end. Expired holds MUST fail closed with `Hold expired. Nothing sent.`.

#### Scenario: Verification lag, overflow scrolling, and stale commit freeze

- **WHEN** a go-ahead dialog opens under lagging cache, offline, missing evidence, overflowing plan text, or a fresh superseding commit, check change, or review change
- **THEN** lagging cache displays `Latest checks and approvals are still loading for this commit.` with confirmation disabled, and overflowing verified plans keep confirmation disabled until scrolled to the bottom
- **AND** any superseding change freezes the dialog without auto-closing or retargeting, displaying the exact invalidation reason, any latest 40-character commit SHA, and only Close

#### Scenario: Expired hold fails closed even when previously verified

- **WHEN** a hold's heartbeat reaches 90 seconds or older while the dialog is open or on dispatch
- **THEN** confirmation is disabled and rejected with `Hold expired. Nothing sent.`
