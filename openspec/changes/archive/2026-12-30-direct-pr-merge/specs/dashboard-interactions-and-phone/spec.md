## ADDED Requirements

### Requirement: Direct commit-pinned merge modal and phone sheet

When an idle, open, non-draft, non-stacked author pull request is merge-ready, the terminal dashboard MUST expose `M Merge` in Details and `Merge…` on Phone Details while keeping `d Defend` / `D Defend · auto` available and `Enter` read-only. Activating Merge MUST open a commit-pinned **Confirm merge** modal/sheet with method selection, inert `Enter`, scroll-to-confirm gating, stale freeze, and a `d Start Defend` error fallback.

#### Scenario: TUI direct merge modal verifies method selection, inert Enter, stale freeze, and Defend fallback

- **WHEN** the user presses `M` (or clicks Merge) on an idle ready-to-merge author pull request
- **THEN** the TUI opens the **Confirm merge** modal displaying the full 40-character commit SHA, allowed merge methods, checks, and reviews with `Enter` inert
- **AND** pressing `y` dispatches `UserAction::MergePullRequest` for the displayed commit, target branch, and selected method
- **AND** if the commit or readiness changes while open, the modal freezes without auto-closing; if the merge is refused, the modal shows the error and offers `d Start Defend`
