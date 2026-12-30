# Riposte

A personal Rust terminal dashboard and CLI workflow engine for managing pull requests across multiple teams and coding agents (Claude Code, Antigravity, Codex, and Grok Build).

## Where things are

| Question | Home |
|---|---|
| What should a feature do, as testable behavior? | `openspec/specs/` (built) and `openspec/changes/` (planned). These win over everything else. |
| Why does it exist, and for whom? | [`docs/product.md`](docs/product.md) |
| How does it look, move, and speak? | [`docs/design.md`](docs/design.md) |
| What can be configured? | [`docs/configuration.md`](docs/configuration.md) |
| How is the Rust workspace built, and why? | [`docs/architecture.md`](docs/architecture.md) |
| What could go wrong? | [`docs/security.md`](docs/security.md) |
| How are milestones and issues organized? | [`docs/roadmap.md`](docs/roadmap.md) |

Each fact has one home. Link to it instead of duplicating it.

## AI harness setup

This repository is configured universally for **Claude Code**, **OpenAI Codex**, **Antigravity**, and **Grok Build**:

- **Instructions:** `AGENTS.md` is the single source of truth (`CLAUDE.md` delegates via `@AGENTS.md`). Never duplicate project rules into harness-specific files.
- **Project skills:** `.agents/skills/` is the single source of truth for OpenSpec and repository skills, symlinked into `.claude/skills/` and `.grok/skills/` so every harness discovers them natively.
- **OpenSpec commands:** Use `/openspec-propose`, `/openspec-apply-change`, and `/openspec-archive-change` (or `$openspec-*` in Codex).

## Working here

- Run `mise run check` before considering any work done. Run `mise run audit` after changing dependencies, `mise.toml`, or `.github/` workflows.
- Follow Spec-Driven Development with OpenSpec:
  1. Pick a GitHub issue.
  2. Create or refine its change proposal under `openspec/changes/<slug>/` before writing application code.
  3. Implement the tasks in one or more focused pull requests.
  4. Archive the completed change into `openspec/specs/` in the final pull request.
- Behavior not covered by a spec requires an OpenSpec change first.
- **Prove-first** spikes come before any feature that depends on an unverified external CLI, terminal protocol, or API assumption. Record findings in the Prove-First table in [`docs/architecture.md`](docs/architecture.md).

## Non-negotiable rules

- **Keep GitHub GraphQL strictly read-only and isolate the single direct-merge write path.** Never add GraphQL mutations (`ReadOnlyQuery` enforces this) or unconfirmed writes. The sole permitted GitHub write from Riposte's own code is an explicitly user-confirmed, freshly verified, `--match-head-commit`-pinned `gh pr merge` on an idle, ready-to-merge pull request you can land (your own PR with merge permission, or an approved maintainer-landed PR with explicit merge permission), strictly isolated in `riposte-app::merge`.
- **Never pass untrusted external text into a shell or render it unsanitized.** All subprocesses go through `riposte-app::program` (enforced by Clippy `disallowed-types`), and all external strings pass `riposte-core::clean`.
- **Keep `riposte-core` pure.** No I/O, no network, no filesystem, no wall-clock calls, no async runtime, and no UI crates. Rules take time as an explicit parameter.
- **Never commit private names:** no employer, customer, colleague, private repository, or real issue key in code, tests, fixtures, specs, commits, or issues. Use `acme/web-app`, `acme/api`, `acme/design-kit`, teams `WEB`, `API`, `KIT`, and people Mina, Jonas, and Aiko.
- **Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code** (workspace lints enforce this).
- **Comments explain why**, not what changed.
- **Every new dependency earns its place:** document it in [`docs/architecture.md`](docs/architecture.md) and justify it in the pull request.
