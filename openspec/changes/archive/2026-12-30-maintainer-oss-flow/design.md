# Design

Shared crate layering, SQLite WAL isolation, strictly read-only GraphQL guards, and the isolated direct-merge executor are settled in [`docs/architecture.md`](../../../../docs/architecture.md). This design covers only the new decisions for maintainer and open-source pull request flows.

## Read-Only GitHub Capability Fields (0 Extra Detail Cost)

Verified live via read-only `gh api graphql` against `gh` (`nodeCount = 0` scalar additions on detail queries):

- On `repository(owner, name)` in `build_batched_detail_query`: `viewerPermission` (`ADMIN`, `MAINTAIN`, `WRITE`, `TRIAGE`, `READ`).
- On `DetailPrFields` (`PullRequest`): `isCrossRepository` (`bool`) and `authorAssociation` (`OWNER`, `MEMBER`, `COLLABORATOR`, `CONTRIBUTOR`, `FIRST_TIME_CONTRIBUTOR`, `FIRST_TIMER`, `MANNEQUIN`, `NONE`).

In `riposte-core::pull`, `PullRequest` gains three backward-compatible `#[serde(default)]` fields (`viewer_permission: Option<ViewerPermission>`, `author_association: Option<AuthorAssociation>`, `is_cross_repository: bool`) so cached SQLite JSON snapshots deserialize cleanly without a schema migration.

## Opt-In Maintainer Repository Discovery & Query Budgeting

Adding `maintainer: bool` (default `false`) to `[[repo]]` keeps org-wide triage opt-in:

- `Config::maintainer_repos(&self)` returns configured `[[repo]].name` entries with `maintainer = true` (deduplicated case-insensitively).
- In `GhCliReader::fetch_overview`, when at least one `maintainer = true` repository belongs to configured `owners`, Riposte adds a `maintainerPrs` search bucket (`is:pr is:open repo:<slug> ... sort:updated-desc`, falling back to owner-scoped + strict post-filtering when the 256-character GitHub search limit would be exceeded, mirroring `build_bot_search_query`).
- Repositories covered by `maintainerPrs` already fetch all open pull requests (including bots), so `botPrs` scopes only to remaining non-maintainer configured repositories (omitting `botPrs` completely when every configured repository is a maintainer repository).
- Verified live via `gh api graphql`: 4 buckets with `commits(last: 1)` cost **2 points** (`nodeCount = 400`), while 5 buckets (`authored`, `reviewRequested`, `reviewed`, `botPrs`, `maintainerPrs`) cost **3 points** (`nodeCount = 500`). `RefreshEngine` therefore reserves 3 worst-case points only when both `botPrs` and `maintainerPrs` buckets are included, and 2 points otherwise.

## Pure Domain Classification & Direct-Merge Guardrails

In `riposte-core::pull` and `riposte-core::board`:

- `is_external_contributor_pr(pr)` is `true` when `author_association` is `Contributor | FirstTimeContributor | FirstTimer | Mannequin | None`, or when `is_cross_repository` is `true` and `author_association` is unknown (`None`, fail-closed). Trusted org forks (`Member | Owner | Collaborator`) return `false`.
- `landing_owner(pr, role, maintainer_repos)`:
  - `Role::Lander` -> `LandingOwner::Maintainer`.
  - `Role::Author` -> `LandingOwner::Maintainer` if `viewer_permission == Some(Read | Triage)`, else `LandingOwner::Author`.
  - `Role::Reviewer` -> `LandingOwner::Maintainer` if `is_maintainer_repo(&pr.key, maintainer_repos)` or `is_external_contributor_pr(pr)`, else `LandingOwner::Author`.
- `viewer_can_land(pr, role, maintainer_repos)`:
  - `Role::Author` -> `viewer_permission.is_none_or(ViewerPermission::can_merge)` (backward-compatible for legacy snapshots/fixtures while failing closed whenever GitHub reports `Read` or `Triage`).
  - `Role::Reviewer` -> `landing_owner == LandingOwner::Maintainer` AND `viewer_permission.is_some_and(ViewerPermission::can_merge)` (strictly fail-closed: requires affirmative `Admin | Maintain | Write`).
  - `Role::Lander` -> `viewer_permission.is_none_or(ViewerPermission::can_merge)`.
- Board classification (`BoardContext` carries `maintainer_repos: &'a [String]`):
  - **Inclusion:** Open/draft pull requests in `maintainer_repos` are included even without a review request or prior review; `is_relevant_pr` checks `maintainer_repos` alongside `configured_repos` for bots.
  - **Incoming triage (`Role::Reviewer`):** On a `maintainer = true` repository, if the viewer has not reviewed yet (`last_submitted.is_none()`), has no direct/team review request, there are no open review threads and no active change requests, and no effective approvals exist yet (or the PR is not yet merge-ready with viewer landing rights), classify in `NeedsYou` (`AttentionReason::NeedsTriage`, primary `"Needs triage"`, optional secondary `"Checks failed"` or `"Merge conflicts"`).
  - **Maintainer merge-ready (`Role::Reviewer`):** When `viewer_can_land` is `true`, `is_merge_ready(pr)` is `true`, and at least one effective approval exists (`!reviews.approvers.is_empty()`), classify in `NeedsYou` (`AttentionReason::ReadyToMerge`, primary `"Ready to merge"`, secondary `"You approved"` when the viewer is an effective approver) instead of `Waiting` (`Waiting for @author to merge`).
  - **Read-only external author (`Role::Author`):** When `viewer_permission` denies merge (`Read | Triage`) and `is_merge_ready(pr)` is `true`, classify in `Waiting` (`AttentionReason::WaitingForMaintainerToMerge`, primary `"Waiting for maintainer to merge"`).
- **Direct merge (`is_direct_merge_eligible`):**
  - Permits `Role::Author` only when `viewer_permission.is_none_or(ViewerPermission::can_merge)`.
  - Permits `Role::Reviewer` only when `viewer_can_land` is `true` (requiring affirmative `Admin | Maintain | Write`), `is_merge_ready(pr)` is `true`, and `!reviews.approvers.is_empty()` (preventing an unreviewed PR on a `required_approvals == 0` repo from presenting a primary Merge CTA before review/approval).
  - Remains `false` for `Role::Lander`, drafts, stacked PRs, queued PRs, active sessions/holds/questions, and invalid SHAs.
  - Live pre-flight verification in `LiveBackend::spawn_direct_merge` re-checks all fresh conditions (including `viewer_permission` and `!approvers.is_empty()` for non-author PRs) before invoking `riposte-app::merge`.

## Finish Clamping, Skill CLI Context, and Workflows

- **Auto-finish safety clamp:** When building `NextLaunchInfo`, if `is_external_contributor_pr(pr)` is `true`, `effective_finish` is clamped to `FinishMode::Hold` even if the assigned team sets `finish = "auto"`. Users may still explicitly trigger `auto` with confirmation, and Desktop's auto-launch dialog accurately states `"approve and merge"` when `Attack` runs on a maintainer-landed PR.
- **`riposte state` context:** `StateReport` carries `landing_owner`, `viewer_can_land`, and `external_contributor`, printing `Landing: ...` and (when external) `Origin: external fork (untrusted code — review statically before running local commands)` so `/attack` and `/defend` act truthfully without extra GitHub calls.
- **`/attack` & `/defend` skills:**
  - `/attack` preserves its isolated `git worktree` and `"Never push commits"` invariants, adds the static-review-first guardrail for external forks (requiring `riposte ask` before executing untrusted local builds/tests), and when `Landing: maintainer (you can merge)` finishes via `approve_and_merge` (when clean) or `approve` followed by re-verification and `merge` (on protected `Blocked` branches, keeping `flows.rs`'s fail-closed `ApproveAndMerge` verification intact) with `--match-head-commit <40-char-sha>`.
  - `/defend` checks `Landing:` and when the viewer lacks merge permission watches until a maintainer merges instead of calling `gh pr merge`.
- **Direct-merge UI fallback:** Both `riposte-gui` and `riposte-tui` resolve the post-error fallback workflow from `item.eligible_workflows` (`Defend` for author PRs, `Attack` for maintainer-landed reviewer PRs) instead of hardcoding `Defend`.

## Rust-Specific Concerns

- All newly persisted fields on `PullRequest`, `BoardItem`, and `RepoConfig` use `#[serde(default)]` to keep existing SQLite WAL snapshots and serialized JSON backward compatible with zero destructive migration.
- No new subprocesses or GraphQL mutations are introduced; `riposte-app::merge` continues to execute `gh pr merge --match-head-commit <40-char-sha>` strictly via argv without `--admin`, `--auto`, or `--delete-branch`, which already works safely on cross-repository fork PRs.
- All untrusted strings continue passing `riposte_core::clean`; new enum variants (`ViewerPermission`, `AuthorAssociation`) decode strictly from known GraphQL literals and fail closed to `None` on unrecognized values.
