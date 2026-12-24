# Product spec

What Riposte is, who it is for, and how it behaves. Testable, requirement-level scenarios live in [`openspec/`](../openspec). Visual and interaction design lives in the [design spec](design.md); Rust workspace architecture and multi-agent internals live in the [tech spec](architecture.md); every setting lives in [configuration](configuration.md); security boundaries live in the [threat model](security.md).

## The problem

A pull request is rarely hard. It is just never finished. Someone comments, you fix it, they look again, `main` moves, CI fails, and every handoff waits on whoever did not notice it was their turn. Doing that across several teams and repositories — as author, reviewer, and maintainer of automated dependency updates — turns a large part of the day into checking GitHub tabs just to answer one question: *whose turn is it?*

Three agent workflow skills already handle the mechanical rounds:

- **`/defend`** takes your own PR from open to merged: addresses review comments with fixes, replies, resolves threads, re-requests reviews, resolves conflicts or flaky CI, and merges once ready.
- **`/attack`** takes a teammate's PR from review requested to merged: reviews in an isolated git worktree, posts proved findings, verifies fixes across rounds, approves, re-approves if a push resets approval, and stays on the PR until it merges.
- **`/fleche`** takes a bot-authored package update (Renovate, Dependabot, or custom update bots) to merged: performs a focused changelog and diff review, asks the bot to rebase on conflict, approves, and merges.

A fourth skill, **`/riposte`**, lets you maintain Riposte's own configuration conversationally ("add this repo to riposte", "mark next week as days off") with strict safeguards around auto-merge settings.

What is missing is the personal command center across all pull requests and coding agents: which PRs need you right now, which agent is already handling which PR, whether an agent paused to ask for your judgement or go-ahead, and how your review flow is trending week over week.

## What Riposte is

Riposte is a fast, local Rust terminal dashboard and CLI workflow engine that:

1. Shows every pull request you participate in across your configured organizations and teams.
2. Explains in one plain-English sentence what each PR is waiting for and for how long.
3. Launches and tracks `/attack`, `/defend`, and `/fleche` across **Claude Code**, **Antigravity**, **Codex**, and **Grok Build** with a single key or tap.
4. Keeps every decision that carries your name — product trade-offs, approvals, and merges — explicitly in your hands by default.

A *riposte* is a quick, clever reply — the same quality a good code review response should have.

## Who it is for

One software developer who works across multiple teams and repositories, uses one or more terminal coding agents throughout the day, and wants a calm, high-signal overview from a desktop terminal or a phone via [Rex](https://www.superlogical.com/rex).

Riposte is strictly a personal tool: no hosted server, no shared accounts, no team leaderboards, and no telemetry.

## Product principles

1. **What needs me comes first.** Every screen answers "does anything wait on me right now?" in one second. Everything else stays quiet.
2. **You decide.** Riposte never starts an agent, posts a review, approves, or merges without your explicit action.
3. **Multi-agent by default.** Claude Code, Antigravity, Codex, and Grok Build are first-class citizens sharing one uniform workflow contract.
4. **Plain words over status codes.** Every status reads like a colleague talking to you, never raw API enums.
5. **Color and emoji assist; words carry meaning.** Stripping all color and emoji loses zero information.
6. **Best in Rex, reliable anywhere.** Rex receives native tab focus, notifications, mobile tap ergonomics, and command palette integration; every core workflow works in standard terminals too.
7. **Local-only and read-only toward GitHub.** Data stays in a user-only local SQLite database, and Riposte's own code never mutates GitHub.

## Which pull requests appear

Riposte includes open pull requests inside your configured `owners` when any of the following holds:

- You are the PR author.
- Your review is directly requested (or requested via a team you belong to).
- You previously submitted a review and the PR is still open.
- The PR is a package update opened by Renovate, Dependabot, or a login listed in `update_bots` inside one of your configured repositories (listed in `[[team]].repos` or `[[repo]]`). A minimal `owners`-only configuration with no configured repositories omits org-wide unrequested package updates and shows bot PRs only when your review is requested or you have already reviewed them.

Pull requests from other organizations or unrelated teammates are excluded. Recently merged PRs that you authored or reviewed appear in **Done today** until the next local day.

## Attention groups and ordering

Every shown PR belongs to **exactly one** group at any moment:

| Group | Meaning | Typical situations |
|---|---|---|
| 🔔 **Needs you** | Waiting on your action, answer, or confirmation | Review requested; author pushed fixes to re-check; review points on your PR to answer; CI failed or merge conflicts on your PR; ready to merge; package update ready to land; agent asks a question; agent holds for go-ahead; agent asks for permission/sign-in; agent stopped unexpectedly. |
| 🤖 **With agent** | A linked coding agent is actively working or watching | Claude reviewing; Codex re-reviewing fixes; Antigravity fixing comments; Grok watching for news. |
| ⏳ **Waiting** | Waiting on someone else, CI, or draft completion | Waiting for a review from Aiko; author is addressing comments; CI is running; PR is a draft. |
| 🎉 **Done today** | Merged since local midnight | Your PRs and PRs you reviewed that merged today, selectable to inspect their summary and timeline. |

### Ordering, progress, and overdue rules

- **Group priority:** `Needs you` → `With agent` → `Waiting` → `Done today`.
- **Within `Needs you`:** Longest wait appears at the top so stale obligations never hide beneath fresh notifications.
- **Overdue threshold:** Any PR waiting on you longer than `[me].respond_within` (default `8h`, counted strictly in your working hours) is marked **overdue**.
- **Blocker-first status and review threads:** Each board row leads with a fixed repository and PR number column and explains the immediate blocker or next step (plus concise right-aligned provider/activity under `With agent`), surfacing viewer-owned and aggregate thread counts only when they explain the wait (`2 open threads`, `You have 2 open threads`, `Review changes · Your 2 threads resolved`, `Waiting for Aiko · 3 threads resolved`). Complete readiness, mergeability, approvals, pending reviewers, and thread breakdowns (`2 of 5 threads resolved · 3 open`, `Your threads · 1 resolved · 2 open`) stay in Details.
- **Done today:** Shows the five most recently merged PRs by default (`m` expands the rest) so a productive day never pushes active PRs off screen.

## Teams

A PR maps to a team by matching a configured `[[team]].key` prefix in its title (for example, `WEB-311 Mark months` → `WEB`), falling back to `[[team]].repos` when no title key matches. A PR matching no team appears only under `All`.

- The header shows `All` plus every configured team (when two or more teams exist), each with its live **Needs you** count regardless of which team is currently selected.
- Switching teams takes one key (`1`–`9`, `0`, `←`, `→`, `Tab`).
- Each team may define its own `finish` default (`"hold"` or `"auto"`) and default coding `agent`.
- If a reload newly allows automatic completion, the warning identifies the affected teams and repositories. Acknowledging an earlier change cannot silence a later one.

## Multi-agent workflows

### Supported coding agents

Riposte supports four terminal coding agents through one unified model:

- **Claude Code** (`claude`)
- **Antigravity** (`agy`)
- **OpenAI Codex** (`codex`)
- **Grok Build** (`grok`)

### Selecting which agent runs

When starting a workflow on a PR, Riposte resolves the agent in strict precedence order:

1. Explicit ad-hoc override (`--agent <provider>` on the CLI, or the dashboard's agent picker `p`).
2. Repository override (`[[repo]].agent`).
3. Team override (`[[team]].agent`).
4. Global default (`[agent].default`, defaulting to `claude`).

Before launch, the picker shows which setting chose the provider and whether each of the four agents can run here. A choice applies to the next launch on this PR. It leaves the configuration and linked sessions alone. If a binary is missing from `PATH`, not signed in, or has mismatched skills, Riposte explains the exact missing prerequisite and remediation command without launching a broken session.

### Attack, Defend, and Flèche

| Workflow | Applicable PRs | Role | What it does |
|---|---|---|---|
| **Attack** (`a` / `A`) | Teammate's PR (also optional on bot updates needing deep review) | `reviewer` | Reviews in an isolated worktree, posts proved findings, verifies fixes across rounds, approves, re-approves after resets, and stays until merged. Never pushes to or merges the author's branch. |
| **Defend** (`d` / `D`) | Your own PR | `author` | Fixes review feedback, replies, resolves threads, re-requests reviews, handles branch updates and CI failures, flags pre-merge deploy conditions, and merges once approved and green. |
| **Flèche** (`f` / `F`) | Bot-authored package update (Renovate, Dependabot, `update_bots`) | `lander` | Reviews version bump and release notes quickly, asks the bot to rebase on conflict before touching the branch, approves, and merges. If an update requires a code fix by the agent, it never self-approves — it calls you in to choose who reviews or whether to merge anyway. |

Key workflow invariants across all four agents:

- **Contextual actions only:** Riposte never offers `defend` on a teammate's PR or `attack` on your own PR.
- **At most one active session per PR:** Starting a workflow when a session is already linked focuses or attaches to that session instead of spawning a duplicate.
- **Stay until merged or closed:** Approvals are not exit points because subsequent pushes can dismiss them. If only the base branch is merged in without changing the PR's own diff, `/attack` re-approves without redundant review churn.
- **Hand-started sessions integrate automatically:** Starting `/attack`, `/defend`, or `/fleche` directly inside any of the four agent CLIs registers the session with Riposte automatically via the skill CLI commands.
- **Draft and stacked PR guardrails:** `/defend` checks before acting on a draft PR or a stacked PR targeting a non-default base branch (which could otherwise appear mergeable without full review).
- **Completion report:** On merge, close, or early stop, the agent cleans up any worktrees it created and produces a concise report with observed numbers (rounds, points, approvals, resets, elapsed time — never guessed) and a short local-time history.

### Calling you in (`riposte ask`)

Agents handle routine work autonomously: nits, style, flaky CI retries, clean conflicts, and straightforward technical clarifications. An agent calls you in **only** when human judgement or authority is genuinely needed:

1. Product intent is ambiguous and unsettled by both issue and specifications.
2. Reviewers hold conflicting positions, or the same point loops for a third round.
3. A change carries unverified or irreversible risk (such as a data migration or access control rule).
4. Only you can perform an external step (adding a secret, granting permissions, coordinating a deploy prerequisite).
5. A bot package update required a code change authored by the agent.

When called in:

- The PR immediately moves into 🔔 **Needs you** showing the question itself.
- Opening the PR displays the full question, concise context, and 2–4 concrete options with the agent's recommendation first.
- You reply with one key, one tap, a custom sentence, or by delegating back to the agent.
- Meanwhile, the agent continues any independent work and picks up your answer automatically through `riposte watch`.

### Your go-ahead (Hold vs Auto)

Approvals and merges carry your name, so every launch explicitly picks a finish mode:

| Trigger | Finish mode | Behavior at the final step |
|---|---|---|
| Lowercase `a` / `d` / `f` (default) | **Hold** | Agent completes all work up to ready, writes the exact planned approval text and/or merge summary pinned to the full head commit SHA, and waits for your decision. |
| Uppercase `A` / `D` / `F` | **Auto** | Agent approves and/or merges automatically once all checks, threads, and repo rules pass. |
| `Enter` / `riposte start` (without `--auto`) | **Team default** | Follows `[[team]].finish` (default `"hold"`). |

Hold guarantees:

- On `/fleche`, a single go-ahead authorizes both the approval and the merge for that exact commit.
- Choosing **Not yet** lets you attach a note (preset or custom, such as "wait for Thursday's release") so the agent acts on it and holds again later.
- If a new commit, review, or status change arrives before you decide, the hold immediately turns **stale** and the agent re-evaluates — you never approve or merge unseen code.
- The confirmation identifies the agent and shows the planned action, full commit, checks, approvals and impact. You see the complete proposed review for an approval and the method and destination for a merge. While the saved data catches up, confirmation stays disabled. If fresh evidence invalidates the plan, the dialog explains what changed and waits for dismissal. A reply or decision applies only to the version of the question or hold you saw, even when a replacement concerns the same commit.
- Riposte itself never executes a GitHub write; it signals `GO <sha>` to the holding agent, which executes the action with commit-SHA verification (`--match-head-commit`).

## Getting your attention

Exactly **three** events warrant an interruption:

1. 👀 **New:** Another person's pull request appears in your list.
2. 🙋 **Person needed:** An agent calls you in (`ask`), holds for go-ahead (`hold`), waits for a terminal permission/sign-in, or stops unexpectedly.
3. 🎉 **Merged:** One of your PRs or a PR you reviewed is merged.

Everything else (CI failures, routine comments, pushes) updates the dashboard silently.

- Each condition fires **once** across restarts and across multiple open windows.
- Simultaneous triggers coalesce into a single alert.
- While you are actively looking at the dashboard, events are marked seen without interrupting you.
- During `[alerts].quiet`, interruptions hold silently and summarize whatever still waits on you once quiet hours end.
- While the dashboard is open, agents defer notifications to Riposte by default (unless `[alerts].phone = true` is enabled so agent push alerts also reach your phone).

## Mobile ergonomics (via Rex)

When viewing the running terminal through Rex's mobile app, Riposte stays fully operable with thumbs alone in portrait orientation:

- Glance at what needs you, read details and questions, answer with one tap, give go-ahead or send back with preset notes, start or stop sessions, and open PR links directly in the phone's browser.
- No keyboard, hover state, drag gesture, or modifier key is ever required for the core decision loop.

## The week

A dedicated second screen summarizes personal delivery and review flow across a rolling **eight-week** window:

- **Your PRs:** Merged count per team, median time from ready to merged, median wait for first human review, and median review rounds until merge.
- **Your reviews:** Reviews given and median time to respond to direct review requests.
- **Agents' share:** Rounds and PR lifecycles handled while an agent session was active (with optional per-agent visibility across Claude, Antigravity, Codex, and Grok) and how often human intervention was needed.
- **Stuck:** Open PRs quiet for too long and who or what they wait on.

### Counting rules

- **Working hours only:** Elapsed times count solely within `[me].work_days` and `[me].work_hours`, excluding `[me].days_off`. A PR marked ready Friday at 16:00 and merged Monday at 10:00 (with 09:00–17:00 hours) took 2 working hours.
- **Medians, not means:** One holiday outlier never distorts an entire week. A merged PR belongs to the ISO week it merged in; a completed wait belongs to the week it ended.
- **Drafts and closed periods excluded:** Clocks run only while a PR is open and ready for review.
- **Rounds and bots:** A round occurs when someone raises points and the author responds with fixes. Bot review remarks count as rounds because they create real work, but a bot never counts as a *first human review*.
- **Direct review requests only:** Your personal review response clock starts only when your individual login is requested, never on a team-wide request.
- **Trend wording:** "Faster" or "slower" appears only when a week has at least **3 PRs** and differs by at least **20%** from your recent baseline. Teammates are never ranked.

### Weekly report draft

On the afternoon of your last working day (3 hours before `work_hours` ends), Riposte shows a subtle reminder to draft your weekly summary (`Shipped`, `Reviewed`, `Stuck`, `Next`):

1. Riposte gathers every PR and computes every metric deterministically.
2. Your configured report agent (`[agent].report` or `[agent].default`) runs in sandboxed, tool-free print mode to turn those facts into concise prose.
3. Riposte fact-checks the draft: every PR reference, URL, and number (including spelled-out numbers) is verified against the input facts; unverified claims are marked for review, unauthorized links are stripped, and omitted PRs or numbers are appended.
4. The report saves locally as a user-only Markdown file (never overwriting a file you edited by hand; a fresh run creates `YYYY-WNN-2.md`) and is never sent anywhere. If the agent is unavailable or times out (45 s), Riposte writes the clean facts file directly.

## First run and diagnostics

- **`riposte setup`** scans recent PRs (last 90 days), local git clones, installed coding agents (`claude`, `agy`, `codex`, `grok`), and Rex sessions; previews a clean TOML configuration; saves only after confirmation; and offers to install embedded skills. Running it again later appends only newly discovered teams/repos without altering comments or existing lines.
- **`riposte doctor`** checks `gh` sign-in, `git`, `rex`, installed agent CLIs, configuration validity, local repo folders, teams with `finish = "auto"`, and embedded skill version alignment.
- Time from installation to a working dashboard should stay under two minutes.

## Future GUI client (separate workstream)

A native desktop GUI client is planned as an independent workstream built on **GPUI (`gpui-cn`) + embedded `libghostty-vt`** (verified in `#21`; see [Future GUI client boundary](architecture.md#future-gui-client-boundary-separate-workstream)):

- **Design-led GPUI implementation:** Desktop GUI UX, visual craft, and living design/architecture docs are authored directly in GPUI (`crates/riposte-gui`, isolated from the TUI workspace) with ChatGPT Astra 6.3 (`#21`).
- **Universal embedded agents + optional Rex:** Coding agent sessions run inside embedded `libghostty-vt` terminal panes by default (zero external terminal or Rex lock-in), with an optional Rex host mode for users who also want Rex Server persistence and phone access.
- **Shared core guarantee:** The GUI will consume the exact same pure domain rules (`riposte-core`), local SQLite event store, multi-agent adapters, read-only GitHub boundary, and workflow engine (`riposte-app`) so TUI and GUI can even run side by side against the same data without divergence.

## Non-goals

- Reviewing code, pushing commits, or fixing review comments inside Riposte itself.
- Performing any GitHub or issue-tracker (Linear, Jira, etc.) mutations from Riposte's own code.
- Showing unrelated team-wide PRs or comparative developer statistics.
- Running a background daemon when closed.
- Supporting GitLab, Bitbucket, GitHub Enterprise Server, or native Windows in the initial 1.0 scope (macOS primary; Linux and Windows via WSL 2 supported; native Windows deferred until demand in `#36`).

## Success criteria

- You stop keeping GitHub tabs open to track what waits on you.
- No pull request waits on you past your working-day target without your awareness.
- You dispatch, monitor, answer, and approve PR workflows smoothly across Claude Code, Antigravity, Codex, and Grok Build from one keyboard- and tap-friendly dashboard.

## Release milestones

Full issue tracking and OpenSpec workflow details live in [`docs/roadmap.md`](roadmap.md):

| Version | Name | Outcome |
|---|---|---|
| **0.1** | Core & Engine | Pure rules, read-only GitHub client, SQLite WAL store, config, and core skill CLI (`state`, `watch`, `hold`, `ask`, `history`, `done`) |
| **0.2** | Multi-Agent & Skills | Unified adapters for Claude Code, Antigravity, Codex, and Grok Build; embedded skills installer; `setup` and `doctor` |
| **0.3** | TUI Dashboard | Astra 6.3 TUI design overhaul (`#19`) + full responsive Ratatui dashboard (desktop & Rex phone), `--demo`, alerts, Rex integration, hold/question dialogs, `list` |
| **0.4** | The Week & Reports | Working-hours metrics, 8-week trends, and fact-checked multi-agent weekly reports |
| **0.5** | TUI Dogfooding & Polish | Post-daily-use ergonomic refinements based on real multi-agent workflows |
| **1.0** | Public Release | Hardened macOS/Linux (and Windows WSL 2) releases, performance benchmark gates, checksums, and install guides |
| **Future** | Desktop GUI | Separate product, design, and tech specs plus native Rust GUI client |
