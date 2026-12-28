# Tasks

## 1. Pure core classification and alerts

- [x] 1.1 Add `AttentionReason::NoReviewerRequested` and `RowClauseKind::NoReviewerRequested` and update `classify_author_pr` in `crates/riposte-core/src/board.rs` so open non-draft authored PRs with an approval shortfall and complete zero pending reviewers classify in `NeedsYou` (`No reviewer requested`, compact `Request review`), keeping partial-approval / resolved-thread secondary clauses and truthful wait-start timestamps; verify with `cargo test -p riposte-core`.
- [x] 1.2 Add pure unit tests in `crates/riposte-core/src/board.rs` and `crates/riposte-core/src/alert.rs` covering brand-new authored PRs with no reviewer requested, partial approvals (`1 of 2`) with no remaining reviewers, comment-only/dismissed reviews clearing pending requests, truncated/unmapped review requests staying in `Waiting`, active direct/team reviewers, drafts, running checks, overview-only snapshots, `required_approvals == 0`, and zero `New`/`PersonNeeded` alerts for authored `NoReviewerRequested` PRs; verify with `cargo test -p riposte-core`.

## 2. Docs and cross-workspace verification

- [x] 2.1 Update `docs/product.md` and `docs/design.md` status wording tables to include `No reviewer requested` for authored PRs needing a reviewer; verify docs links and wording consistency.
- [x] 2.2 Run `mise run check` and `mise run gui-check` across the workspace and desktop package, verifying all unit, integration, TUI, CLI, and GPUI tests pass without regressions.

## Workflow follow-up

- Perform adversarial self code review against `main` and resolve any valid findings.
- Archive the change into `openspec/specs/pull-request-state-and-attention/spec.md` and re-run `mise run check` and `mise run gui-check`.
