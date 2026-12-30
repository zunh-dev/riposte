## MODIFIED Requirements

### Requirement: Direct commit-pinned merge modal and phone sheet

When an idle open PR is eligible for direct merge (authored or approved maintainer-landed with merge access), the terminal dashboard MUST expose `M Merge` in Details and `Merge…` on Phone Details while keeping workflow launch controls available and `Enter` read-only. Activating Merge MUST open a commit-pinned **Confirm merge** modal/sheet with method selection, inert `Enter`, scroll-to-confirm gating, stale freeze, and a dynamic error fallback (`d Start Defend` or `a Start Attack`).

#### Scenario: TUI direct merge modal verifies method selection, inert Enter, stale freeze, and Defend fallback

- **WHEN** the user presses `M` (or clicks Merge) on an idle ready-to-merge author pull request
- **THEN** the TUI opens the **Confirm merge** modal displaying the full 40-character commit SHA, allowed merge methods, checks, and reviews with `Enter` inert
- **AND** pressing `y` dispatches `UserAction::MergePullRequest` for the displayed commit, target branch, and selected method
- **AND** if the commit or readiness changes while open, the modal freezes without auto-closing; if the merge is refused, the modal shows the error and offers `d Start Defend`

#### Scenario: TUI direct merge modal supports approved maintainer-landed PRs with Attack fallback

- **WHEN** the user presses `M` on an idle approved maintainer-landed pull request with merge access
- **THEN** the TUI opens the **Confirm merge** modal and if the merge is refused offers `a Start Attack` as the fallback control
- **AND** an authored pull request with read-only repository permission hides `M Merge`
