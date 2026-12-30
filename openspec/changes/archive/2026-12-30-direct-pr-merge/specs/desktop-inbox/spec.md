## MODIFIED Requirements

### Requirement: Verified confirmation

Reviewing a hold MUST open a separate confirmation showing the provider, PR, action, 40-character commit, check status (including in-progress checks on approval-only holds), approvals, impact and complete applicable review and merge plan. Only explicit confirmation of the verified version may signal the agent. Plain Enter MUST never confirm, and hold confirmation MUST never write to GitHub directly.

#### Scenario: Evidence changes

- **WHEN** evidence is loading, offline, incomplete or superseded during confirmation
- **THEN** confirmation is disabled with the reason and the original dialog stays open
- **AND** a superseded plan can never be confirmed

#### Scenario: Approval confirmation shows running checks without blocking go-ahead

- **WHEN** a verified approval-only hold has in-progress CI checks with zero failures
- **THEN** the confirmation dialog displays the running check status and enables explicit confirmation without requiring checks to finish first

#### Scenario: Expired or abandoned holds do not advertise go-ahead

- **WHEN** a stored hold has an expired heartbeat (>= 90 seconds old), is superseded, belongs to a closed PR or a stopped or watching session, or mismatches the current commit after verification
- **THEN** Details hides the decision callout
- **AND** if a hold expires while its confirmation dialog is already open, confirmation stays disabled with `Hold expired. Nothing sent.`

#### Scenario: An agent requests approval, merge or both

- **WHEN** the reviewer inspects a hold and opens the confirmation
- **THEN** both titles SHALL identify the agent and the requested action, including the merge method and destination when supplied. Titles may shorten destinations beyond 32 display columns. The confirmation shows the full branch in the plan.
- **AND** the review and confirmation buttons, available command and session indicator distinguish approval alone, merge alone and approval followed by merge

## ADDED Requirements

### Requirement: Direct commit-pinned merge for ready author pull requests

When an idle, open, non-draft, non-stacked author pull request is merge-ready, Desktop Details SHALL show a primary **Merge…** callout alongside secondary **Start Defend** and keep `Enter` read-only. Opening **Merge…** (click, `M`, or Commands) SHALL open a **Confirm merge** modal pinning the commit SHA and target branch with allowed methods, inert `Enter`, stale freeze, and a **Start Defend** fallback on error.

#### Scenario: Ready author PR exposes primary Merge callout and secondary Start Defend

- **WHEN** an idle author-owned pull request is merge-ready with squash and merge commits allowed
- **THEN** Desktop Details displays a primary **Merge…** callout above a secondary **Start Defend** launcher and works even without a linked local repository folder
- **AND** pressing `Enter` on the board focuses Details without launching Defend or merging

#### Scenario: Confirm merge modal pins SHA, filters allowed methods, freezes on stale updates, and falls back to Defend on error

- **WHEN** the author opens **Confirm merge** on a ready pull request
- **THEN** the modal displays the full 40-character commit SHA, full target branch, readiness summary, and only the repository's allowed merge methods (pre-selecting the viewer default), ignores plain `Enter`, and confirms on explicit click or `y`
- **AND** if a new commit or readiness loss arrives while open, confirmation freezes without auto-closing
- **AND** if the merge command is refused (for example because the branch fell behind), the modal displays the sanitized error alongside a **Start Defend** fallback button
