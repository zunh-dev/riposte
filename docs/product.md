# Product spec

What Riposte is, who it is for, and how it should behave. Testable, requirement-level behavior lives in [`openspec/`](../openspec). Visual and interaction design lives in the [design spec](design.md); Rust workspace architecture and multi-agent internals live in the [tech spec](architecture.md).

## The problem

A pull request is rarely hard. It is just never finished. Someone comments, you fix it, they look again, the base branch moves, CI goes red, and each handoff waits for whoever forgot it was their turn. Across several teams and repositories — as both author and reviewer — a large share of the day disappears into polling GitHub tabs to figure out whose turn it is.

Three agent skills handle the mechanical follow-through:

- **`/defend`** takes your own PR from open to merged: addresses review comments with fixes, replies, resolves threads, re-requests reviews, handles branch updates and CI failures, and merges once ready.
- **`/attack`** takes a teammate's PR from review requested to merged: reviews in an isolated worktree, posts proved findings, re-reviews fixes across rounds, approves, re-approves if a push resets approval, and stays on the PR until it merges.
- **`/fleche`** takes a bot-authored package update (Renovate, Dependabot, or custom update bots) to merged: performs a focused changelog and diff check, asks the bot to rebase on conflict, approves, and merges.

What is missing is the personal command center across all of them: which pull requests need me right now, which coding agent is already handling which PR, and whether an agent stopped to ask a question or wait for my go-ahead.

## What Riposte is

Riposte is a fast, local Rust terminal dashboard and CLI workflow engine that:

1. Shows every pull request you are involved in across your configured organizations and teams.
2. Explains in plain English what each PR is waiting for and for how long.
3. Launches `/attack`, `/defend`, or `/fleche` in your chosen coding agent (**Claude Code**, **Antigravity**, **Codex**, or **Grok Build**) with one key or tap.
4. Keeps you in control of every decision that carries your name.

A *riposte* is a quick, clever reply — the same quality a good code review response should have.

## Who it is for

A single developer working across multiple teams and repositories who uses terminal coding agents throughout the day and wants one calm, keyboard- and tap-friendly overview. Riposte is strictly a personal tool: no hosted server, no user accounts, no team rankings, and no telemetry.

## Principles

1. **What needs me first.** Every view answers "does anything wait on me right now?" within a glance. Everything else stays quiet.
2. **You decide.** Riposte never starts an agent, approves a PR, or merges a PR without your explicit action.
3. **Agent-agnostic workflow.** Whether you prefer Claude Code, Antigravity, Codex, or Grok Build — or mix different agents per team or repository — the dashboard, hold flow, and questions work identically.
4. **Plain words over status codes.** Status lines read like a concise colleague, never raw GitHub enums.
5. **Color and emoji assist; words carry meaning.** Removing color or emoji never removes information.
6. **Best in Rex, reliable anywhere.** [Rex](https://www.superlogical.com/rex) gets native tab focus, notifications, mobile phone taps, and command palette hooks; every feature remains usable in standard terminals.
7. **Your data stays local.** State lives in a local SQLite database with user-only permissions. Riposte talks only to GitHub (read-only) and your local coding agent CLIs.

## What needs you

Every open pull request you participate in belongs to exactly one of three active groups:

| Group | Meaning | Examples |
|---|---|---|
| 🔔 **Needs you** | Waiting on your action or decision | Review requested. Fixes to verify. Comments to answer. CI failed. Agent asks a question. Ready to merge or approve. Agent stopped. |
| 🤖 **With agent** | An agent session is actively working on or watching it | Claude reviewing. Codex re-reviewing fixes. Antigravity addressing comments. Grok watching for news. |
| ⏳ **Waiting** | Waiting on someone else or background checks | Waiting for a review from Aiko. Author is fixing. CI is running. Draft. |

Within **Needs you**, the longest wait appears at the top. When a PR waits on you longer than your configured response target (default: 8 working hours), it is marked **overdue**.

Each PR displays its review **progress** (resolved review points out of total points) once review feedback exists.

A compact fourth group, 🎉 **Done today**, lists PRs merged since the start of the current local day (both yours and those you reviewed), allowing you to inspect their timeline and wrap up the day cleanly.

Only PRs that involve you are shown: your own open PRs, PRs where your review is requested, PRs you have reviewed that remain open, and eligible package updates in your configured repositories. Unrelated PRs are excluded.

## Teams

A PR is assigned to a team by the issue key prefix in its title (such as `WEB-311`), falling back to its repository mapping when the title contains no known key.

- The header lists each configured team with its own **Needs you** count, even while filtering another team.
- Switching between `All` and individual teams takes one key (`1`–`9`, `0`, `←`, `→`, `Tab`).
- Each team can configure its own defaults: whether agents hold before approval/merge (`finish = "hold"` vs `"auto"`) and which coding agent handles its PRs by default.

## Multi-agent workflows: Attack, Defend, and Flèche

- **Attack** (`a` / `A`) applies to a teammate's PR; **Defend** (`d` / `D`) applies to your own PR. Only valid actions are offered for the selected PR.
- **Flèche** (`f` / `F`) is the primary action on bot-authored package updates (Renovate, Dependabot, or `update_bots`), with **Attack** also available when an update warrants a full human-style code review.
- **Agent choice:** Pressing `a`, `d`, or `f` starts the resolved coding agent for that PR (repo override → team override → global default). Users can also choose another installed provider ad hoc (via CLI `--agent <claude|antigravity|codex|grok>` or the agent picker action in the dashboard).
- **One active session per PR:** At most one agent session tracks a given PR at a time. Triggering start when a session is already active focuses or attaches to that session instead.
- **Stay until merged:** Sessions remain attached until the PR is merged, closed, or explicitly stopped, because approvals can be dismissed by subsequent pushes. When finished, the agent reports concise numbers (rounds, points, approvals, resets, elapsed time) and a short timeline.
- **Hand-started sessions appear automatically:** Any session started directly in Claude Code, Antigravity, Codex, or Grok Build that invokes Riposte's skill commands registers itself and appears on the dashboard.

### Calling you in

Agents handle routine work autonomously — nits, style, flaky CI reruns, and straightforward technical responses. An agent calls you in via `riposte ask` only when:

- Product behavior is genuinely underspecified by both the issue and specs.
- Reviewers disagree or the same point loops for a third round.
- A change is high-risk and cannot be safely verified or reverted (for example, a destructive data migration or access policy change).
- An action requires your direct intervention (creating a secret, granting permissions, approving an external step).
- A bot package update required a code fix authored by the agent, so human judgement is needed on who reviews or lands it.

When called in, the PR moves immediately to 🔔 **Needs you** displaying the question itself. Selecting it presents the context, 2–4 concise options with the agent's recommendation first, and lets you reply with one key, one tap, or custom text while the agent continues independent work.

### Your go-ahead (Hold vs Auto)

Approvals and merges carry your identity, so you decide at launch time whether the agent pauses before the final step:

| Mode | Trigger | Behavior |
|---|---|---|
| **Hold** (default) | `a` / `d` / `f` | The agent completes all work up to "ready", records the exact commit SHA and planned review/merge summary, and pauses for your confirmation. |
| **Auto** | `A` / `D` / `F` | The agent approves and/or merges automatically once all checks and rules pass. |

On a package update (`/fleche`), a single go-ahead authorizes both the approval and the merge for that exact commit.

While holding, you can choose **Go ahead** (with a mandatory confirmation dialog showing commit SHA, approvers, and deployment/review impact) or **Not yet** with a note ("wait for Thursday's release"). If any new commit or review event arrives before your decision, the hold automatically becomes stale and the agent re-evaluates so you never approve unseen code.

Riposte itself never performs any GitHub write. It delivers your decision to the waiting agent process, and the agent executes the GitHub action.

## Alerts and quiet hours

Only three events interrupt you:

1. 👀 **New:** Another person's PR enters your list.
2. 🙋 **A person is needed:** An agent asks a question, waits for go-ahead, requests a terminal permission/login, or stops unexpectedly.
3. 🎉 **Merged:** Your PR or a PR you reviewed is merged.

Everything else — CI failures, routine comments, pushes — updates the dashboard silently.

Each condition alerts once, coalesces simultaneous events into a single notification, stays silent while you are actively viewing the dashboard, and queues during configured quiet hours to summarize whatever still needs you afterward.

## Mobile ergonomics (via Rex)

When viewing the running terminal through Rex on a phone, Riposte adapts into a single-column tap-friendly interface:

- Large row targets and full-width action buttons sized for thumbs.
- **Go ahead** separated from destructive actions like **Stop**.
- Zero reliance on modifier keys, hover states, or typing (preset reasons offered for **Not yet**, with free text optional).
- Real terminal hyperlinks so PR links open directly in the phone's browser.

## The week

A dedicated view summarizing personal flow metrics across an eight-week rolling window:

- **Your PRs:** Merged count per team, median time from ready to merged, median wait for first human review, and median review rounds.
- **Your reviews:** Count given and median response time to direct review requests.
- **Agents' share:** Review rounds and PR lifecycles handled by your coding agents (broken down by agent when useful) and how often human intervention was required.
- **Stuck:** Open PRs quiet for too long and who or what they are waiting on.

Counting rules:

- **Working hours only:** Durations count only inside your configured `work_days`, `work_hours`, and excluding `days_off`.
- **Medians over averages:** Prevents holidays or outlier PRs from distorting a week.
- **Drafts and closed periods excluded:** Time starts when a PR is ready for review.
- **Direct requests only for review response time:** Team-wide requests do not start your personal clock.
- **Human-first comparisons:** Trends ("faster", "slower", "steady") require at least 3 PRs and a >= 20% shift from your recent baseline. Colleagues are never ranked.

**Weekly report:** On the last working day afternoon, Riposte offers to draft a one-page Markdown summary (`Shipped`, `Reviewed`, `Stuck`, `Next`). Riposte computes every number and fact deterministically; a sandboxed, tool-free invocation of your configured agent drafts prose; Riposte verifies every PR reference, URL, and number against the source facts, flags unverified claims, appends any omitted facts, and writes a user-only local file without overwriting hand-edited reports.

## First run and diagnostics

- `riposte setup` inspects recent GitHub PRs, local Git clones, installed agent CLIs (`claude`, `agy`, `codex`, `grok`), and Rex sessions, proposes a clean TOML configuration, asks before writing it, and offers to install the embedded agent skills.
- `riposte doctor` verifies `gh` authentication, Git, Rex availability, installed coding agents, configuration validity, and skill version alignment.

## Future GUI client (separate workstream)

A native desktop GUI client is a planned follow-up workstream built on a modern Rust GUI framework (such as Rune; the final framework choice is intentionally deferred).

- **Separate specification track:** Product UX, visual design, and technical architecture for the GUI will be specced independently in dedicated documents after the core engine and TUI mature — including fresh desktop UI/UX research (with ChatGPT Astra 6.3) rather than porting terminal layouts verbatim.
- **Shared core guarantee:** Because domain rules (`riposte-core`) and workflows/persistence/agents (`riposte-app`) live behind a frontend-agnostic backend boundary, the future GUI client will reuse the exact same PR state engine, SQLite store, multi-agent runners, and security guarantees as the TUI.

## What Riposte will not do

- Review code, edit branches, or fix comments directly — that is the coding agents' responsibility.
- Mutate GitHub or issue trackers (Linear, Jira, etc.) from Riposte's own code.
- Display team-wide PRs unrelated to you or compute performance rankings of teammates.
- Require a persistent background daemon when closed.
- Support GitLab, Bitbucket, or GitHub Enterprise Server in the initial release scope.
- Support Windows initially (macOS primary, Linux supported).

## Success criteria

- You stop keeping GitHub tabs open to check what waits on you.
- No PR waits on you beyond your working-day target without your awareness.
- You can dispatch and monitor PR workflows seamlessly across Claude Code, Antigravity, Codex, and Grok Build from one interface.

## Release milestones

See [`docs/roadmap.md`](roadmap.md) for the full milestone and issue breakdown:

| Version | Name | Outcome |
|---|---|---|
| **0.1** | Core & Engine | Pure domain rules, read-only GitHub client, SQLite store, config engine, and CLI skill commands (`state`, `watch`, `hold`, `ask`, `history`, `done`) |
| **0.2** | Multi-Agent & Skills | Unified adapters for Claude Code, Antigravity, Codex, and Grok Build plus embedded skills installer, `setup`, and `doctor` |
| **0.3** | TUI Dashboard | Full responsive Ratatui dashboard (desktop & phone), Rex integration, alerts, go-ahead/question flows, and `--demo` mode |
| **0.4** | The Week & Reports | Working-hours metrics, 8-week trends, and fact-checked multi-agent weekly reports |
| **0.5** | TUI UX Overhaul | Dedicated polish pass elevating TUI visual hierarchy, multi-agent cues, ergonomics, and micro-interactions |
| **1.0** | Public Release | Hardened cross-platform releases, checksums, and one-command installation |
| **Future** | Desktop GUI | Separate product, design, and tech specs plus native Rust GUI client |
