# Riposte

**Know which pull requests need you. Let your coding agents do the rounds.**

Riposte is a personal Rust terminal dashboard for developers who write and review code across multiple teams and repositories. It shows every pull request you are part of, explains in plain words what each one is waiting for, and launches your coding agent on it with one key — supporting **Claude Code**, **Antigravity**, **Codex**, and **Grok Build**.

> [!NOTE]
> **Early foundation.** The repository skeleton, Rust workspace boundaries, specifications, and OpenSpec workflow are in place. Implementation is tracked milestone by milestone in [GitHub issues](https://github.com/zunhdev/riposte/issues) and the [roadmap](docs/roadmap.md).

## Why Riposte

A pull request is rarely hard. It is just never finished. Someone comments, you fix it, they look again, `main` moves, CI fails, and each time it waits for whoever forgot it was their turn.

Riposte always knows where every open pull request stands:

| Group | Meaning |
|---|---|
| 🔔 **Needs you** | Someone or an agent is waiting for you, and Riposte says for what |
| 🤖 **With agent** | Claude, Antigravity, Codex, or Grok is reviewing, fixing, or watching for news |
| ⏳ **Waiting** | Nothing for you to do right now |
| 🎉 **Done today** | Merged since this morning |

## How it works

1. 👀 **Attack** a teammate's pull request with `a`. An agent reviews it in its own tab or session, follows the fixes, verifies each one, and stays until the PR is merged.
2. 🔧 **Defend** your own pull request with `d`. An agent answers review comments with fixes, resolves threads, and re-requests reviews until it is ready to merge.
3. 📦 **Flèche** a bot-authored package update with `f`. An agent reviews the changelog quickly, asks the bot to rebase on conflict, then approves and merges.
4. 🙋 **Get called in.** Agents work independently and call you in only when human judgement is genuinely required — product ambiguity, reviewer disagreement, risky changes, or external actions.
5. ✅ **Decide.** By default, agents hold right before an approval or merge and show you the exact commit and action. You give the go-ahead or send it back.

## Multi-agent by design

Riposte works with four terminal coding agents out of the box:

- **Claude Code** (`claude`)
- **Antigravity** (`agy`)
- **OpenAI Codex** (`codex`)
- **Grok Build** (`grok`)

Set one default agent globally, override it per team or repository in `~/.config/riposte/config.toml`, or pick another agent when starting a session. Every agent uses the same read-only `riposte` CLI commands (`state`, `watch`, `hold`, `ask`, `history`, `done`), so hold approvals, questions, and live tracking behave consistently across providers.

## Good to know

- ⚡ **Best in [Rex](https://www.superlogical.com/rex), good anywhere.** Deepest integration with Rex tabs, notifications, command palette, and mobile taps; every feature also works in standard terminals.
- 🔔 **Three alerts, no more.** A new PR for you, a person is needed, and merged.
- 🔒 **Strictly read-only toward GitHub.** Riposte never mutates pull requests, approvals, or merges. Only your coding agent acts, and only after your go-ahead when holding.
- 🏠 **Local-only.** One Rust binary, one local SQLite database, no server, no account, no analytics.
- 📊 **The week.** Working-hours metrics across eight weeks and a fact-checked weekly report draft.
- 🖥️ **Desktop GUI planned separately.** The Rust workspace isolates core rules and workflows from the terminal UI so a native desktop GUI client can be specced and built as a dedicated follow-up workstream.

## Development setup

Riposte uses [mise](https://mise.jdx.dev) to pin Rust and all check, lint, audit, docs, and OpenSpec tools:

```sh
mise trust
mise install
mise run setup   # installs Git hooks via lefthook
mise run check   # lint, test, build, OpenSpec validation, and docs checks
```

## Read more

- [Product spec](docs/product.md) — what Riposte does, who it is for, and what it refuses to do
- [Design spec](docs/design.md) — terminal layout, phone ergonomics, colors, words, and planned UX overhaul
- [Tech spec](docs/architecture.md) — Rust workspace architecture, multi-agent adapters, Rust-specific challenges, and verification
- [Configuration](docs/configuration.md) — every TOML setting and its default
- [Threat model](docs/security.md) — security boundaries, threat mitigations, and residual risks
- [Roadmap & GitHub issues](docs/roadmap.md) — milestones, labels, OpenSpec workflow, and backlog
- [Contributing](CONTRIBUTING.md) — local workflow and project rules

---

*Riposte: a quick, clever reply.*
