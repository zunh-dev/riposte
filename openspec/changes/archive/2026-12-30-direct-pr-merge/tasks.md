# Tasks

- [x] 1. Add `RepoMergeMethods`, merge-queue fields, and `is_direct_merge_eligible` in `crates/riposte-core` with unit tests.
- [x] 2. Add `KeyAction::Merge` (`[keys].merge`, default `"M"`, rejecting `enter`) in `crates/riposte-app/src/config.rs` with validation tests.
- [x] 3. Extend batched detail GraphQL query and decoder in `crates/riposte-app/src/github.rs` to fetch `mergeCommitAllowed`, `squashMergeAllowed`, `rebaseMergeAllowed`, `viewerDefaultMergeMethod`, `isMergeQueueEnabled`, and `isInMergeQueue` with fixture tests.
- [x] 4. Implement isolated `GitHubMerger` / `GhCliMerger` in `crates/riposte-app/src/merge.rs` (argv-only `gh pr merge --match-head-commit`, strict SHA validation, error classification, zero shell/admin/auto/delete-branch flags) with unit tests.
- [x] 5. Add `DirectMergeRequest` and `UserAction::MergePullRequest` to `UiBackend`, `LiveBackend` (fresh pre-flight read-only verification + merge + post-merge refresh), and `DemoBackend` (offline in-memory merge) with integration tests.
- [x] 6. Add primary **Merge…** callout, secondary **Start Defend**, `Dialog::Merge`, `M` shortcut, Commands entry, stale freeze, and error **Start Defend** fallback in `crates/riposte-gui` with headless GPUI tests.
- [x] 7. Add `M Merge` Details action, Phone Merge button, `ModalKind::DirectMerge`, method selection, inert `Enter`, stale freeze, and `d Start Defend` fallback in `crates/riposte-tui` with unit and snapshot tests.
- [x] 8. Update `AGENTS.md`, `docs/product.md`, `docs/security.md`, `docs/architecture.md`, `docs/configuration.md`, `docs/design.md`, `docs/gui-design.md`, `site/src/docs.html`, `site/src/home.html`, `site/src/assets/search.js`, and `site/test.mjs`, and archive the completed OpenSpec change into `openspec/specs/`.
- [x] 9. Run `mise run check`, `mise run gui-check`, `mise run audit`, conduct independent code review, fix any findings, and publish the PR.
