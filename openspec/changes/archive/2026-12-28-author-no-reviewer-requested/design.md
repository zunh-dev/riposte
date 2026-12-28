# Design

## Context

See [proposal.md](proposal.md) for motivation and [architecture.md](../../../../docs/architecture.md) for workspace boundaries (`riposte-core` stays pure with explicit time and no I/O).

In `crates/riposte-core/src/board.rs`, `classify_author_pr` currently sends every approval shortfall (`approval_count < pr.required_approvals`) to `waiting_for_review_classification`, which returns `AttentionGroup::Waiting` with `Waiting for approval` even when no reviewer is requested at all.

## Goals / Non-Goals

**Goals:**

- Route authored open non-draft pull requests with an approval shortfall and verified zero pending reviewers into `AttentionGroup::NeedsYou` with a dedicated `AttentionReason::NoReviewerRequested` and `RowClauseKind::NoReviewerRequested`.
- Preserve `AttentionGroup::Waiting` fail-closed whenever review-request data is truncated, incomplete, or reports unmapped reviewer totals (`PendingReviewsCompleteness != Complete`), or when drafts, running checks, overview-only snapshots, or pending reviewers apply.
- Preserve existing alert suppression (`Role::Author` PRs never emit `AlertReason::New`).

**Non-Goals:**

- Moving drafts, checks-running PRs, or PRs with active reviewers out of `Waiting`.
- Changing teammate (`Role::Reviewer`) or update-bot (`Role::Lander`) classification rules.
- Mutating GitHub review requests from Riposte.

## Decisions

1. **Use `summarize_pending_reviews(pr, None)` completeness for the fail-closed check.**
   - *Rationale:* `summarize_pending_reviews` already checks `!pr.detail_loaded`, `pr.review_requests_truncated`, and `pr.review_requests_total > reviewers.len()` (covering both paginated lists and unmapped GraphQL reviewer types such as bots or mannequins where `totalCount > 0` but parsed user/team nodes are empty). Only `PendingReviewsCompleteness::Complete && reviewers.is_empty()` proves zero pending reviewers.
   - *Alternative considered:* Checking `pr.review_requests.is_empty() && !pr.review_requests_truncated` directly. Rejected because `review_requests_total = Some(1)` with an unparsed reviewer node would falsely claim no reviewer is requested.

2. **Add dedicated `AttentionReason::NoReviewerRequested` and `RowClauseKind::NoReviewerRequested` variants with `RowClauseTone::Action`.**
   - *Rationale:* Keeps `BoardItem` / `AttentionReason` serialization (`"no_reviewer_requested"`), diagnostics, and overview-fact logic distinct from `WaitingForReview` (`riposte list --json` keeps its custom schema unchanged). Both TUI (`ThemeRole::Text`) and desktop (`c.second`) already style `RowClauseTone::Action` consistently with `Needs your review` and `Review package update`, and compact text `Request review` fits tight terminal viewports without losing meaning.
   - *Secondary clause priority:* When `approval_count > 0`, show `Needs N more approval(s)`; otherwise if all threads are resolved, keep optional `N thread(s) resolved` (shed first under width pressure).

3. **Keep optional pending checks in `Waiting` (`Checks running`) on protected branches before flagging `NoReviewerRequested`.**
   - *Rationale:* GitHub's `mergeStateStatus` prioritizes `BLOCKED` over `UNSTABLE` whenever required approvals are missing, so optional checks running on a protected branch do not surface as `Mergeability::Unstable`. Checking `pr.checks` for any `CheckConclusion::Pending` before returning `NoReviewerRequested` keeps newly opened PRs in `Waiting` (`Checks running`) until CI finishes without altering `Waiting for <reviewer>` or `ReadyToMerge`.

4. **Compute `wait_started_at` from `max(ready_at.unwrap_or(created_at), latest_review_event_at)` while ignoring bot comment-only reviews.**
   - *Rationale:* For brand-new PRs, the wait begins at `ready_at` (or `created_at`) and does not reset on routine pushes, edits, or automated bot `Commented` reviews. When a human review, substantive review, or review dismissal occurs later (e.g. `1 of 2` approvals, a human comment-only review clearing the request, or a dismissed approval), starting the wait at that later event avoids falsely marking freshly cleared PRs overdue.

5. **Keep Step 10 (approval shortfall) ahead of Step 11 (`StackedBase`), and fail closed in `parse_review_request_completeness`.**
   - *Rationale:* Stacked PRs are commonly reviewed in parallel while open (Draft marks not-ready-for-review); keeping Step 10 before Step 11 preserves existing author-step ordering where `StackedBase` gates merging after approval. In `crates/riposte-app/src/github.rs`, matching `parse_detail_reviews` and `parse_thread_details` by failing closed whenever `reviewRequests`, `nodes`, `pageInfo.hasNextPage`, or `totalCount` is missing/mismatched or contains unparsed nodes prevents partial GraphQL payloads from falsely reporting zero reviewers.

6. **Rust-specific concerns:**
   - Pure synchronous logic in `riposte-core`; zero `unsafe`, zero `unwrap`/`expect`/`panic`, zero hidden wall-clock reads. All strings are static ASCII literals (`No reviewer requested`, `Request review`, `Needs N more approval(s)`), avoiding terminal escape injection or Unicode width ambiguity.

## Risks / Trade-offs

- **Risk:** Existing unit tests constructing authored PRs via helpers with empty `review_requests` may have relied on `Waiting for approval` as the default fallback. → **Mitigation:** Audited all tests across the workspace and updated affected fixtures (`acme/web-app#98` watched PR in `board.rs` unit tests).
- **Risk:** A PR with `review_requests` empty because the user intentionally has not requested review yet will now increment the `Needs you` badge count. → **Mitigation:** Intended behavior for non-draft open PRs once checks complete; users can mark unready PRs as Draft to keep them in `Waiting`.
- **Risk:** `ReviewRequestRemovedEvent` is not currently queried in GitHub timelines, and pre-`v0.5.0` cached SQLite rows omit `review_requests_total`. → **Mitigation:** If a reviewer unassigns themselves without submitting a review, `wait_started_at` safely falls back to `ready_at`; live refresh immediately populates `review_requests_total` for any legacy cache entry.
