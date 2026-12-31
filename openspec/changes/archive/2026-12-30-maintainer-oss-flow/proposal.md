# Proposal

## Why

Riposte currently assumes human pull requests are always merged by their author after a reviewer approves. That breaks open-source maintenance and inner-source repository ownership—where external contributors cannot request reviewers or merge their own pull requests, so the repository maintainer must discover, triage, review, approve, and merge them—and also breaks the mirror case where the user contributes a pull request to an external repository without merge permission.

## What Changes

- Fetch three read-only GitHub GraphQL scalar capability fields (`viewerPermission` on `Repository`, plus `isCrossRepository` and `authorAssociation` on `PullRequest`) in the existing batched detail query at zero additional GraphQL point cost.
- Add an opt-in boolean `maintainer` setting (default `false`) on `[[repo]]` entries so maintainers can watch all open pull requests in selected repositories without flooding their inbox from unmaintained org repos, deduplicating the update-bot overview bucket and reserving 3 points only when both `botPrs` and `maintainerPrs` buckets are active.
- Model repository merge capability, external-contributor fork detection, and landing ownership (`author` vs `maintainer`) in pure domain rules:
  - Unreviewed incoming pull requests on `maintainer = true` repositories without active change requests or open threads appear in `Needs you` (`Needs triage`).
  - Approved, merge-ready maintainer-landed pull requests where the viewer has merge permission move to `Needs you` (`Ready to merge`) instead of deadlocking in `Waiting` (`Waiting for author to merge`), and become eligible for guarded commit-pinned Direct Merge (`M`) with an Attack error fallback.
  - Authored pull requests where the viewer lacks merge permission (`read` or `triage`) move to `Waiting` (`Waiting for maintainer to merge`) instead of `Needs you` (`Ready to merge`) and hide Direct Merge.
  - External-contributor pull requests clamp their default launch finish mode to `hold` even when their team defaults to `finish = "auto"`.
- Surface landing ownership and external-fork trust guidance in `riposte state` output.
- Update `/attack` to support maintainer landing (combined `approve_and_merge` when clean or approve-then-merge on protected branches with `--match-head-commit`, while still never pushing to or rebasing the author's branch) and enforce a static-review-first guardrail on untrusted external fork pull requests before running local builds or tests; update `/defend` to watch rather than merge when the viewer lacks merge permission.
- Update project documentation (`AGENTS.md`, `docs/product.md`, `docs/security.md`, `docs/architecture.md`, `docs/configuration.md`, `docs/design.md`, `docs/gui-design.md`) and website manual (`site/`).

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `configuration`: adds optional boolean `maintainer` (default `false`) on `[[repo]]` entries with span-accurate validation.
- `github-read-only-refresh`: captures read-only `viewerPermission`, `isCrossRepository`, and `authorAssociation` fields in batched detail queries and adds an opt-in `maintainerPrs` overview search bucket scoped to `maintainer = true` repositories.
- `pull-request-state-and-attention`: adds repository permission, external-contributor fork detection, landing ownership classification, maintainer triage and merge-ready reviewer states, read-only external-author waiting states, and maintainer direct-merge eligibility.
- `skill-workflow-cli`: surfaces landing ownership and external-fork trust context in `riposte state` output.
- `skills`: updates `/attack` for maintainer landing and untrusted-fork local execution safety, and `/defend` for read-only external contributions.
- `ui-backend-and-list`: wires `maintainer` repositories through refresh, board classification, external-PR finish clamping to `hold`, and guarded direct merge for maintainer-landed pull requests in both live and demo backends.
- `desktop-inbox`: enables primary **Merge…** and **Confirm merge** on eligible maintainer-landed pull requests with **Start Attack** error fallback, reflects maintainer-landing permission wording in the launcher and auto-launch confirmation, and hides Direct Merge on read-only authored pull requests.
- `dashboard-interactions-and-phone`: enables `M Merge` and phone `Merge…` on eligible maintainer-landed pull requests with `a Start Attack` error fallback and hides `M Merge` on read-only authored pull requests.

## Impact

- Workspace crates: `riposte-core`, `riposte-app`, `riposte-tui`, `riposte`, `riposte-gui` (isolated package).
- Embedded skills: `skills/attack/SKILL.md`, `skills/defend/SKILL.md`.
- Docs & website: `AGENTS.md`, `docs/product.md`, `docs/security.md`, `docs/architecture.md`, `docs/configuration.md`, `docs/design.md`, `docs/gui-design.md`, `site/`.
- Dependencies: zero new third-party crates.
