## MODIFIED Requirements

### Requirement: Direct commit-pinned merge for ready author pull requests

When an idle open PR is eligible for direct merge (authored or approved maintainer-landed with merge access), Desktop Details SHALL show a primary **Merge…** callout alongside its secondary launcher (**Start Defend** or **Start Attack**) and keep `Enter` read-only. Opening **Merge…** (click, `M`, or Commands) SHALL open a **Confirm merge** modal pinning SHA and target branch with allowed methods, inert `Enter`, stale freeze, and a workflow error fallback.

#### Scenario: Ready author PR exposes primary Merge callout and secondary Start Defend

- **WHEN** an idle author-owned pull request is merge-ready with squash and merge commits allowed
- **THEN** Desktop Details displays a primary **Merge…** callout above a secondary **Start Defend** launcher and works even without a linked local repository folder
- **AND** pressing `Enter` on the board focuses Details without launching Defend or merging
- **AND** an authored pull request with read-only repository permission hides **Merge…**

#### Scenario: Approved maintainer-landed PR exposes primary Merge callout and Attack launcher authority

- **WHEN** an idle approved maintainer-landed pull request with merge access is merge-ready
- **THEN** Desktop Details displays a primary **Merge…** callout above a secondary **Start Attack** launcher whose explanation and auto-launch confirmation state that the agent can approve and merge

#### Scenario: Confirm merge modal pins SHA, filters allowed methods, freezes on stale updates, and falls back to Defend on error

- **WHEN** the author opens **Confirm merge** on a ready pull request
- **THEN** the modal displays the full 40-character commit SHA, full target branch, readiness summary, and only the repository's allowed merge methods (pre-selecting the viewer default), ignores plain `Enter`, and confirms on explicit click or `y`
- **AND** if a new commit or readiness loss arrives while open, confirmation freezes without auto-closing
- **AND** if the merge command is refused (for example because the branch fell behind), the modal displays the sanitized error alongside a **Start Defend** fallback button

#### Scenario: Confirm merge modal falls back to Start Attack on refused maintainer-landed PRs

- **WHEN** the maintainer confirms merge on an eligible maintainer-landed pull request and GitHub refuses the merge
- **THEN** the modal displays the sanitized error alongside a **Start Attack** fallback button
