# Proposal

## Why

When a user's own pull request is already approved, conflict-free, and passing all required checks (`Ready to merge`) with no active coding agent session, Riposte only offers **Start Defend**. Launching a full coding agent just to merge a ready PR adds 15–40 seconds of cold start, consumes tokens, requires a mapped local repository folder, and causes double confirmation in hold mode. Users fall back to opening GitHub in the browser instead of finishing PRs inside Riposte.

## What Changes

- Carve out one narrow, explicitly user-confirmed exception to Riposte's read-only GitHub boundary: Riposte may execute a commit-pinned `gh pr merge` (`--match-head-commit <40-char-sha>`) solely for an idle, open, non-draft, non-stacked, author-owned pull request that is verified merge-ready. All GraphQL queries stay strictly read-only (`ReadOnlyQuery`), and approvals, reviews, comments, and edits remain exclusively in coding agents.
- Fetch read-only repository merge capabilities (`mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, `viewerDefaultMergeMethod`) and pull request merge-queue flags (`isMergeQueueEnabled`, `isInMergeQueue`) in the existing detail GraphQL query with zero additional point cost.
- Add a pure direct-merge eligibility rule in `riposte-core` and a guarded `GitHubMerger` + `UserAction::MergePullRequest` flow in `riposte-app` that performs a fresh read-only GitHub verification before merging, supports offline `DemoBackend`, and refreshes the board into `Done today` on success.
- Add a `[keys]` shortcut `merge` (default `"M"`, never bound to `Enter`) and expose a primary **Merge…** action alongside secondary **Start Defend** on eligible ready-to-merge PRs in both Desktop Inbox and TUI (including phone), backed by a commit-pinned **Confirm merge** modal with repository-allowed merge-method selection and a one-click **Start Defend** fallback if merging fails.
- Update project documentation (`AGENTS.md`, `docs/product.md`, `docs/security.md`, `docs/architecture.md`, `docs/configuration.md`, `docs/design.md`, `docs/gui-design.md`) and website manual (`site/build.mjs`, `site/test.mjs`) to reflect this narrow, auditable merge exception and the `merge` keybinding.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `pull-request-state-and-attention`: adds repository merge-method capabilities, merge-queue exclusion from ready-to-merge, and pure direct-merge eligibility rules.
- `github-read-only-refresh`: captures read-only repository merge-method and merge-queue fields in batched detail queries and defines the single guarded `gh pr merge --match-head-commit` executor while keeping GraphQL strictly read-only.
- `ui-backend-and-list`: adds `UserAction::MergePullRequest` with fresh read-only pre-flight verification, stale/refused outcomes, and deterministic `DemoBackend` handling.
- `configuration`: adds configurable board keybinding `[keys].merge` defaulting to `"M"` and rejecting `Enter`.
- `desktop-inbox`: surfaces a primary **Merge…** callout alongside secondary **Start Defend** on idle ready-to-merge author PRs, opens a commit-pinned **Confirm merge** modal with allowed merge methods and **Start Defend** fallback on merge error, and updates the read-only wording for direct merge.
- `dashboard-interactions-and-phone`: adds `M` Merge and phone Merge controls, commit-pinned **Confirm merge** modal/sheet with method selection, `Enter`-inert gating, stale freeze, and `d` Defend fallback on failure.

## Impact

- Workspace crates: `riposte-core`, `riposte-app`, `riposte-tui`, `riposte-gui` (isolated package).
- Docs & website: `AGENTS.md`, `docs/product.md`, `docs/security.md`, `docs/architecture.md`, `docs/configuration.md`, `docs/design.md`, `docs/gui-design.md`, `site/build.mjs`, `site/test.mjs`.
- Dependencies: zero new third-party crates.
