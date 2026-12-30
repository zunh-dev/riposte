# Riposte on the web

[Riposte](https://riposte.zunh.dev/) is a free, open-source GitHub PR inbox. The homepage shows a native desktop app and a terminal dashboard, including the phone layout in Rex. Visitors can compare the same PR, try a decision and choose how to get started. The manual helps readers find a command, key or rule that stopped a merge.

Use the [shipped specifications](../openspec/specs/), [release README](../README.md) and [command parser](../crates/riposte/src/main.rs) as the release baseline. [Product](product.md) owns behavior, [desktop design](gui-design.md) and [terminal design](design.md) cover the two interfaces, [configuration](configuration.md) owns settings, [architecture](architecture.md) owns integration limits and [security](security.md) owns the trust model. The instructions below define how to present them. Keep future clients and roadmap promises off both pages.

## 1. Information architecture and routing decision

**Publish two documents.** Use `/` for the working example and installation, and `/docs/` for one complete, searchable manual. Derive both sets of installation commands from the same release inputs. Someone landing on the manual from a search result can get started without visiting the homepage.

| Approach | What works | Cost for this release |
|---|---|---|
| One combined page | One download, browser Find across everything, no jump between pitch and first run | After the first five minutes the task changes. Looking up a case-sensitive key, any of 18 top-level commands, a provider exception or a TOML default calls for a persistent index. Adding that index beside the opening board shrinks its text. Hiding the reference in disclosures makes it harder to scan, link and print. |
| Two documents | The board gets the full width. The reference keeps its place, permanent links, a local index, browser Find and one print action. | One navigation for a deeper question. Keep install, demo and the safety boundary in context on both pages. Share their facts at build time. |
| Separate pages per chapter | Shorter individual documents | Following a single hold would cross session, keymap, CLI and security pages. The whole reference fits in a modest text download. Avoid a router and a multi-page search index. |

### Address book

Use root-relative internal links with trailing directory slashes. The fragment order below is also the reading order. IDs are stable even if headings change. Use `#top` on the top landmark and `#main` on the main landmark of every page.

| Location | Contents and destinations |
|---|---|
| `/` | Intro, `#board` with `#desktop` and `#terminal`, `#workflows`, `#walkthrough` with `#question`, `#go-ahead`, `#phone` and `#week`, then `#install`, `#demo`, `#how-it-works` and `#next` |
| `/docs/` | Title, `#contents`, `#install`, `#demo`, `#desktop`, `#first-run`, `#board`, `#agents`, `#workflows`, `#decisions`, `#phone`, `#alerts`, `#week`, `#configuration`, `#keymap`, `#cli`, `#security`, `#troubleshooting`. Section 4 assigns the subordinate anchors. |
| Both install modules | `#installer`, `#mise`, `#manual`, `#cargo` select and reveal that method. Empty fragment or `#install` selects Installer; unrelated fragments retain the current selection. `#demo` is always outside the method panels. |
| Unknown path | Root `404.html` with real 404 status, Home, Install and Docs links. Never rewrite missing paths to the homepage. |
| Public files | `/robots.txt`, `/sitemap.xml`, `/favicon.svg`, `/og.png`, `/assets/…`. No app API, account, per-version routes or remote search. |

### Shared chrome

The first link skips to the main content. Docs adds a shortcut to the CLI reference. Both pages use the desktop app’s folded R, current release link, navigation, appearance controls and license footer. On small screens the menu keeps navigation within reach.

[The builder](../site/build.mjs) assembles HTML partials, validates links and copies fonts, licenses, media and scripts into `site/dist`. Run `mise run site` to build and `mise run site-test` to rebuild and exercise release and layout invariants. [The site README](../site/README.md) covers hosting.

## 2. Visual system and design tokens

[Shared styles](../site/src/assets/site.css) define the palette, typography, spacing and responsive breakpoints. Use Geist for prose, Geist Mono for small labels and JetBrains Mono for terminal rows and code. Ship each font license alongside its local files.

Use blue for actions and location, amber for attention, and green for successful outcomes. Pair state colors with descriptive text or symbols. Maintain a visible keyboard focus ring in both themes.

Use a transparent blue wireframe fencer in the opening spread. Keep the mask rim and foil distinct against the dotted background in both themes. Serve responsive WebP files at 384, 768 and 1536 pixels wide, preserving the 3∶2 ratio. The manual uses the smallest image for its return link.

## 3. Promo page blueprint

### One inbox, two interfaces

Lead with GitHub pull requests and link directly to each setup path. The CLI includes the terminal dashboard. The native Inbox builds from the main branch. Make this distinction beside the download and in the manual.

Use the Desktop and Terminal tabs to compare web-app #95. Start with the native demo on wide screens and the interactive terminal at 44 rem and below. Explicit links win over the default. Keep the chosen preview on resize. Allow keyboard selection and Back. Without JavaScript, show both captures and a link to the transcript.

Label the keyboard and pointer example as an interactive preview. Keep the queue, selected PR, readiness, history and shortcuts in one terminal. The preview has its own theme and expand controls. It uses fictional examples, makes no requests to GitHub and resets locally. Offer the 12-second walkthrough and transcript in the viewer.

### Agent workflows

Choose a PR in either interface. Distinguish embedded desktop sessions from separate Rex tabs. Show three distinct outcomes.

- **Attack** (`a`) reviews a teammate’s PR. After approval, the author merges it.
- **Defend** (`d`) addresses feedback on your own PR and brings it to merge.
- **Flèche** (`f`) reviews a bot’s package update. The reviewer can approve and merge it.

Each handoff opens its own agent tab in Rex. Visitors can start several rounds, inspect the agent tabs and follow each outcome on the dashboard. Use the guide for details about finish modes and optional command-line shortcuts.

### Product tour and installation

Group questions, merge checks, the phone layout and weekly reports into directly linkable tabs. Preserve full-size access to the demo captures. The illustrated combined plan comes from the offline demo. In the interactive author example, show a hold for merge only.

Keep the homepage setup short. Offer Installer, mise, Manual and Cargo for the CLI on both pages. Share the desktop demo command and link to build prerequisites. Share each pinned command, archive URL and checksum command through the builder. Require a successful checksum before extraction. Include platform support and a credential-free `riposte --demo`. Put installation troubleshooting and upgrade guidance in the manual, with direct links from the homepage. Finish with common questions about GitHub access, alerts, storage and setup.

## 4. Documentation experience blueprint

### Reading and navigation

The desktop manual has a grouped chapter index, a central reading column and a short outline for the active chapter. At intermediate widths nest the outline beside the current chapter. At phone widths use a sticky chapter button and search shortcut. Keep deep links stable and clear of the header. Reflow wide reference tables with their column labels and keep long code samples horizontally scrollable and keyboard accessible.

Each command has a stable target. Copy controls use the exact underlying code, independent of wrapping and highlighting. Use the same release, support and verification requirements as the homepage, with more detailed instructions.

### Chapter inventory and copy slots

Use one action-led summary (≤24 words), task steps or a table, then an observed outcome and the next useful link. Budgets cover explanatory prose per chapter, excluding code, reference rows, headings and captions. Within tables allow up to 24 words per explanatory cell. Render the facts as useful instructions. Keep routine details in plain sight.

| Chapter and anchors | Required coverage |
|---|---|
| `#install`, `#demo` | Full installation reference from section 3, including Manual verification and Cargo, with wide and narrow terminal demo instructions. Link to the current release using the workspace version. |
| `#desktop` · `#desktop-build`, `#desktop-launch`, `#desktop-keys`, `#desktop-settings` | Show the native app, link to build requirements and explain demo vs live setup. Cover choosing an agent and finish mode, keyboard focus, session lifetime and editing the shared config. |
| `#first-run` · `#setup`, `#doctor` · 110–160 words | Ordered blocks for `gh auth login`, `riposte setup`, `riposte doctor`, `riposte`. Explain 90 days of recent PRs, clone, agent and Rex discovery, preview before save, optional skills and additive reruns through symlinks. Show how to decline, specify another scan directory, inspect skills, check installed versions, or run with no agent. End with `?`, `Esc`, `q` and link to troubleshooting. |
| `#board` · `#scope`, `#groups`, `#find`, `#freshness` · 170–240 words | Owners plus involvement (author, direct or team review request, previously reviewed). Renovate, Dependabot and configured update bots appear unrequested only for mapped repos in team repos or repo entries. Explain requested, reviewed and active linked-session exceptions, including cached reads. Show four mutually exclusive groups with action, status and example each. Longest wait leads Needs you. Explain working-time overdue threshold, resolved/total, merged since local midnight, five shown and `m`. Team title key wins over repository fallback, unmatched stays under All. Tabs from two teams, counts unaffected by selection or Find. Explain selection, details/history, main action, search below and offline/retry. |
| `#agents` · `#providers`, `#picker`, `#skills`, `#sessions` · 140–210 words | Matrix below. Require signed-in binary on PATH, installed matching skills and mapped local Git clone for dispatch. Show picker readiness, source, reset, override order and how to fix an unavailable winner. Explain hand-started skills, one active session per PR, return/attach, terminal handoff and confirmed stop, leaving the PR open. Distinguish stale status from an active watcher. |
| `#workflows` · `#attack`, `#defend`, `#fleche`, `#riposte-skill` · 45–75 words per skill | For each PR workflow give eligible PR, default key, slash invocation inside the agent, CLI launch, changes the agent may make, hold point, and how it ends. Use the role rules below. Separate `/riposte` as a config editor. Never offer `riposte start riposte`. |
| `#decisions` · `#finish`, `#ask`, `#hold`, `#not-yet` · 220–300 words | Compare the Finish selector, lower/upper case, Enter and CLI in one table. Disclose auto scope before examples. Explain questions, permission prompts, commit review, stale cases, deferral and escalation below. Link to the pictured question and confirmation, CLI file formats and branch protection. |
| `#phone` · `#narrow`, `#rex` · 100–160 words | Show P1–P3 as a worked example. Narrow terminal means 38–69 columns, minimum 38×16. At 70–109 list sits above details, at 110+ alongside. Describe thumb-sized cards, three-row buttons, Back, History, more, Find and Menu, launch and stop, browser and agent links, questions, presets and explicit confirmation. Mention the 500 ms stability guard and retry after layout change. Describe Rex tab focus, optional palette, Remote Control requirement for client actions, session-name and OS opener fallbacks. Keyboard remains available. Link [remaining host checks](https://github.com/zunh-dev/riposte/issues/12). Avoid promises about tap delivery, link routing or phone push on every device. |
| `#alerts` · `#interruptions`, `#quiet` · 90–140 words | Three events only. New is another person's PR appearing. Needed includes question, hold, permission/sign-in or unexpected stop. Merged covers authored or reviewed. CI, comments and pushes update quietly. Explain focus suppression, deduplication across windows/restarts, simultaneous coalescing, quiet-hour summary of unresolved items, Rex status, OS fallback and terminal bell. Mention agent notification opt-in, dashboard-open lifetime and `riposte alert` preview. |
| `#week` · `#metrics`, `#reports` · 200–300 words | Use the Week calculation, exact sample values and report rules below. Give one metrics command, one explicit draft command, output directory and what happens on editing. |
| `#configuration` · 100–160 words plus reference | Show location, creation, reload, minimal example, complete safe example, field reference and keys link below. |
| `#keymap` · `#board-keys`, `#decision-keys`, `#week-keys`, `#editing-keys` · 80–140 words plus all bindings | Use the full context tables and remapping constraints below. Link back to `#cfg-keys`. |
| `#cli` · 60–100 words plus command entries | Provide the full syntax and behavior inventory below. Lead with `riposte list --demo --team WEB --json` and `riposte week --demo`. |
| `#security` · `#permissions`, `#local-data`, `#outbound` · 150–220 words | Reuse the trust line. Explain what the program reads, who can write, data locations, report outbound facts, mitigations and residual risks below. |
| `#troubleshooting` · `#installation-help`, `#missing-pr`, `#launch-help`, `#decision-help`, `#terminal-help`, `#report-help` | Symptom, check, recovery. Give each group its own link. Close with **Run diagnostics** → `#doctor`, **Install or upgrade** → `#install` and the tagged release notes. |

In `#find` explain case-insensitive whitespace-separated terms. Each term is an ordered subsequence within one field (title, team, repo, number, author, agent or status). Example `api fix`. Preview with arrows, Enter applies, Esc restores or clears. In `#freshness` cover cache first, nominal focused/unfocused refresh of 60 seconds / five minutes, focus gain, agent state changes, `r`, rate limiting and stale data. Use `riposte list --known` for cached reads. A saved board cannot authorize a hold.

### Agents, workflows and decisions

Use [the adapter matrix](architecture.md#provider-capability-matrix) for version-sensitive details. In the manual separate the provider name, accepted CLI/config value and actual executable. Every row supports all three PR skills plus watching, asking and holding. Add the common 30-second heartbeat fallback for waiting sessions. Show the skill directory list alongside the matrix, with one `<name>/SKILL.md` per skill.

| Provider · value · executable | Session support outside Rex | Weekly writing | Skill directories |
|---|---|---|---|
| Claude Code · `claude` · `claude` | Native background, attach/stop/resume, JSON status | Tool-free prose if available | `~/.claude/skills` |
| Antigravity · `antigravity` · `agy` | Interactive / conversation resume, heartbeat | Facts only | `~/.gemini/config/skills`, `~/.agents/skills` |
| OpenAI Codex · `codex` · `codex` | Interactive / resume, heartbeat | Facts only | `$CODEX_HOME/skills` or `~/.codex/skills`, plus `~/.agents/skills` |
| Grok Build · `grok` · `grok` | Persistence with `tmux` on PATH, otherwise interactive / resume, heartbeat | Facts only | `~/.agents/skills`, `~/.grok/skills` |

Picker or `--agent` → repo → team → global → Claude default. `p` affects the next launch for that PR only, cleared by success, changing PR or reset. No silent fallback when blocked. A new start on a linked active PR focuses or attaches. Distinguish availability of a native stop from closing the local session and its questions and holds. Show how `skills status` distinguishes missing, current, outdated and hand-edited files, and how install previews differences and backs up hand edits.

- [Attack](../skills/attack/SKILL.md) · reviewer · isolated worktree on teammate or deeper bot review. Prove findings, post, recheck fixes and approve. A base-only reset with unchanged diff can be re-approved subject to finish mode. Stay through merge or close. Never push to, rebase or merge the author's branch.
- [Defend](../skills/defend/SKILL.md) · author · your PR. Check draft intent and non-default stacked bases first. Fix, test, push, reply, resolve, re-request, handle conflicts and flaky CI, surface deployment conditions and merge when ready.
- [Flèche](../skills/fleche/SKILL.md) · lander · bot PR. Check release notes, diff, lockfile and CI. If the PR has merge conflicts, ask the update bot to rebase before touching its branch. A single combined hold covers approval and merge on that commit. If the agent writes a fix it must call you in, with no self-approval or automatic merge.
- [Riposte](../skills/riposte/SKILL.md) · edit config through the symlink, preserve comments, consult installed `config docs` and `config path`, change only requested fields, validate with `config check`. Enabling or extending auto requires an explicit request for that exact change.

For PR workflows end with temporary worktree cleanup, `history`, `done` and a summary of observed counts. The skills instruct the agent. They cannot revoke its access.

In `#ask` name the reasons to involve a person (unclear product intent, conflicting or recurring feedback, irreversible risk, an external step or a bot fix). Use 2–4 options with recommendation first, numbered or tapped reply, custom text, or delegation. State that unrelated work may continue. Permission or login prompts require **Open agent**. A replacement question invalidates a prior answer target.

In `#hold` explain that **Go ahead** opens review. Show the PR, agent, full 40-character head, checks, approvals, impact and applicable review or merge details. Confirmation requires fresh evidence for that revision and reading to the end. Offline, incomplete or loading evidence keeps it disabled. A changed head, plan, checks, reviews or session invalidates the displayed decision, even at the same SHA. Dismiss and inspect the fresh plan. Riposte rechecks GitHub before returning `GO <sha>` to the agent. The agent checks the SHA and uses `--match-head-commit` when merging. In `#not-yet` list **Wait for me**, **After the release**, **I want to look first**, or **Write note**. Explain that the agent must hold again. Link to `#permissions`.

### Week and report contents

In [Week metrics](../openspec/specs/weekly-numbers/spec.md) cover the selected local ISO week, rolling eight cells oldest first, missing versus zero, no future weeks, and cached numbers during backfill or quota deferral. Explain team merges, medians for ready to merged, first human review, rounds and direct-request response, and reviews given. Count time only while open and ready within work hours, excluding days off. Count bot feedback rounds but exclude bots from first human review. Exclude team requests from the personal response clock. Give the 3-sample minimum and 20% threshold for faster/slower. Count agent rounds, distinct PRs, per-provider participation and calls for help. Stuck means quiet at least two working days, longest first. Avoid teammate rankings.

For [reports](../openspec/specs/weekly-report/spec.md), state the reminder starts three hours before the last working day ends and clears on visiting Week or writing. `r` or Enter in Week writes, `o` opens a saved file. Show **Shipped**, **Reviewed**, **Stuck**, **Next**. Facts are computed first. Only Claude Code can draft prose on request, in a fresh empty directory with tools disabled (`--tools ""`). Explain what facts go to Claude. Antigravity, Codex, Grok Build, missing or failed Claude, empty output or a 45-second timeout yield facts-only Markdown. Strip unknown links, mark unverified PRs and numbers (including spelled-out numbers) for review and append missing PRs or headline facts. Do not promise that every sentence is true.

Give `$XDG_DATA_HOME/riposte/reports/YYYY-WNN.md` with `~/.local/share` as the data-home default. Files stay local and unpublished. Only an unchanged tracked file may be replaced. Preserve edits and untracked files with `-2.md`, `-3.md` and so on. Distinguish the in-memory dashboard demo from **`riposte week --demo --report` writes a real local file**.

### Configuration and keymap inventory

Open with `riposte config path`, `--config <PATH>` precedence over `$XDG_CONFIG_HOME/riposte/config.toml`, then `~/.config/riposte/config.toml`. Show the entire minimal file `owners = ["acme"]`, followed by one annotated, complete TOML example using WEB, API and mapped clones. Keep example teams on hold. Put auto in a separately explained opt-in example outside copyable setup. A valid save reloads within a second. An invalid edit retains the last valid settings and reports a line and suggested fix. A newly exposed auto scope gets a fresh pinned warning. Use `!`, inspect all affected teams/repos and acknowledge with `y`.

Give **every field** a row with literal name, type, default or required state, example, constraints and effect. Derive examples from [Configuration](configuration.md) and verify against [the parser](../crates/riposte-app/src/config.rs). Search must find qualified names such as `me.respond_within`.

| ID and scope | Required entries and defaults |
|---|---|
| `#cfg-scope` top level | `owners` required nonempty array of GitHub owner strings. `update_bots` extra login strings, default `[]`. |
| `#cfg-agent` · `[agent]` | `default` = `"claude"`, `report` inherits default. Use the four provider values in the matrix. Link the report limitation here. |
| `#cfg-me` · `[me]` | `work_days` string array, mon–fri by default, mon through sun allowed. `work_hours` same-day `"09:00-17:00"`. `respond_within` = `"8h"`, show `"90m"` or `"1h30m"`. `days_off` = `[]`, ISO date strings. Host zone or `TZ` governs local time. |
| `#cfg-team` · `[[team]]` | `key` required unique title prefix. Config order sets tab order. `repos` fallback slug array, default `[]`. `finish` = `"hold"` or explicit `"auto"`. `agent` inherits global default. |
| `#cfg-repo` · `[[repo]]` | `name` required unique owner/repo. `folder` required local clone path beginning `/` or `~/`. `rex_session` defaults to repository name. `agent` inherits team then global. Launch needs a mapped clone. |
| `#cfg-alerts` · `[alerts]` | Booleans `notify` true, `sound` true, `phone` false. Rex controls its own sound. Phone allows agent notifications while the dashboard is open. Optional `quiet` string, e.g. `"18:00-08:30"`, may cross midnight. |
| `#cfg-look` · `[look]` | Booleans `emoji` true and `motion` true. Plain labels survive, motion controls group-change highlights. On desktop explain the title emoji and reduced motion. |
| `#cfg-keys` · `[keys]` | Action name to key string or array of key strings, replacing defaults. Show `browser = "b"` and `up = ["up", "k"]`. Link each context table. |

Give each entry in [Default keymap](design.md#default-keymap) its context, visible key, action in words and configurable name. Expand ranges in the searchable content. These are all 58 names. The same key can mean different things in exclusive contexts.

| Context | Defaults → configuration names |
|---|---|
| Board navigation | ↑ or k → `up`, ↓ or j → `down`, ← or Shift+Tab → `previous_team`, → or Tab → `next_team`, 0–9 → `team_0` through `team_9`, Enter → `main`, Space → `details` |
| Board workflows | a or d by role → `start`, A or D → `start_auto`, f → `fleche`, F → `fleche_auto`, M → `merge`, g → `go_ahead`, n → `not_yet`, x → `stop`, p → `pick_agent`, t → `agent`, o → `browser` |
| Board and shared controls | / → `find`, m → `more`, r → `refresh`. Board and Week share w → `week`, ! → `notices`, ? → `help`, q → `quit`. |
| Week | ← → `previous_week`, right arrow → `next_week`, Enter or r → `write_report`, o → `open_report` |
| Choices | 1–4 → `option_1` through `option_4` when shown (1–3 for Not yet). Question r → `reply`, l → `delegate`. Picker 0 → `reset_agent`. Not yet r → `note`. |
| Confirmation | y → `confirm` in Go ahead, `confirm_stop` in Stop or `acknowledge` in the auto notice |
| Editing and Find | Enter → `send` in editor or `apply_filter` in search, ↑ / ↓ → `previous_result` / `next_result` |
| Scrolling and return | ↑ or k → `scroll_up`, ↓ or j → `scroll_down` on panels and Week. PgUp / PgDn → `page_up` / `page_down`. Esc → `back` one layer. |

Explain Enter in order. A narrow list opens Details. In a wide terminal inspect a pending question, terminal prompt, stopped session, hold or merged summary as applicable, attach to active work, otherwise start the eligible workflow with the displayed finish. Enter never accepts a picker, question option or confirmation. Esc backs out one layer, then clears a filter, then handles the auto warning. Mention the fully visible warning's final Back shortcut and the need to inspect a collapsed list.

Named keys are `enter`, `space`, `tab`, `backtab`, `up`, `down`, `left`, `right`, `pageup`, `pagedown`, `esc`. Allow single case-sensitive printable characters where applicable. Reject collisions in one focus context, including retained defaults. Physical Enter is reserved for `main`, `send`, `apply_filter` and `write_report`. Any action available in Editor or Search requires a named non-printable key to keep typing and paste safe.

### CLI inventory

Use the installed `riposte help` and each subcommand's `--help` to validate this list. Include global `--config <PATH>`, `-h` / `--help`, root `-V` / `--version` and `riposte help [command]` in `#cli-global`. Give each entry a synopsis, behavior, flags and one realistic example. Provide sanitized sample results for list, Week and palette, including one compact JSON example from offline output. Label any excerpt explicitly. Mark filesystem writes, possible agent actions, waits and confirmation bypasses before their examples. In the CLI reference leave placeholder syntax and side-effecting examples selectable without a Copy button.

The following forms follow `riposte`. Expand alternatives in the rendered synopsis. PR accepts `acme/api#118` or the canonical GitHub PR URL. Role is `author`, `reviewer` or `lander`. Provider is `claude`, `antigravity`, `codex` or `grok`. Use `#cli-user` and `#cli-protocol` as group headings. Use child IDs below. For each nested subcommand append its literal name, e.g. `#cli-skills-install`, `#cli-config-check`, `#cli-palette-list`.

| User command ID | Syntax and effect |
|---|---|
| `#cli-dashboard` | `[--demo]` opens live or offline dashboard. Demo is specific to the indicated command, never a global dry-run switch. |
| `#cli-list` | `list [--team KEY] [--known] [--json] [--demo]` prints board order. Team matching ignores case. Known uses only cached data. |
| `#cli-week` | `week [YYYY-WNN] [--report] [--json] [--demo]` defaults to current week. Invalid or future weeks return 2. Repeat the real file warning for demo reports. |
| `#cli-setup` | `setup [--scan-dir DIR] [--skip-skills] [-y]`. Repeat scan directories. `-y` / `--yes` accepts the proposal and skills unless skipped. |
| `#cli-doctor` | `doctor` checks auth, tools, timezone, Rex, configuration, folders, auto teams and skill alignment. Explain 0, 1 and 3. |
| `#cli-config` | `config path`, `config docs`, `config check` locate, print embedded documentation or validate settings and environment. |
| `#cli-skills` | `skills status` and `skills install` both accept `[--agent PROVIDER] [--from DIR]`. Install alone accepts `-y` / `--yes` for replacement with timestamped backups. |
| `#cli-start` | `start WORKFLOW PR [--auto] [--agent PROVIDER]`, workflow `attack`, `defend` or `fleche`. Launch or return to an existing session. |
| `#cli-sessions` | `sessions` lists linked sessions with provider, PR, role, finish, status and ID. |
| `#cli-go` | `go PR` focuses or attaches to a session. It never grants Go ahead. |
| `#cli-stop` | `stop PR [-y]` asks to stop the session. `-y` / `--yes` bypasses that prompt. |
| `#cli-alert` | `alert [KIND]` previews one channel, with `needed` as default, or `new`, `merged`. |
| `#cli-palette` | `palette list [--json] [--demo]` returns active rows, tab-delimited by default. `palette choose PR [--demo]` focuses a linked session or opens the canonical PR URL in live mode. |

All six skill commands also accept `[--agent PROVIDER] [--session-id ID]` for explicit linking. Show both on each synopsis. Explain session discovery from provider environment, 30-second heartbeats during watch/hold, local state changes and read-only GitHub access. Cross-link [the workflow contract](../openspec/specs/skill-workflow-cli/spec.md) as a tagged source link for advanced readers.

| Skill command ID | Syntax and effect |
|---|---|
| `#cli-state` | `state PR --role ROLE [--all]` returns incremental or full state and marks it seen for the role. |
| `#cli-watch` | `watch PR --role ROLE [--checks] [--max-hours N]` waits for news or a reply. Positive whole hours. Default fallback GitHub polling 60 s (`[watch].poll`), local answer and dashboard snapshot checks 2 s. Settle comment/push bursts for `[watch].settle` (default 60 s) capped at `[watch].max_settle` (default 3 m). Replies, formal review decisions (approved, changes requested, dismissed), merge/close, and completed required checks with `--checks` skip settling. |
| `#cli-history` | `history PR [--role ROLE]` shows condensed local-time events and observed counts. |
| `#cli-hold` | `hold PR --role ROLE --head SHA --text-file PATH` blocks on the plan. Explain `GO <sha>`, `NOT YET` with optional note, `STALE` and `GONE`, with the next safe action for each. |
| `#cli-ask` | `ask PR --role ROLE --text-file PATH` returns the question ID immediately. `ask PR --settled ID [--role ROLE]` closes it. The two forms are exclusive. |
| `#cli-done` | `done PR [--role ROLE]` clears seen and waiting state, ends holds and settles questions. |

Add `#cli-files` with one valid UTF-8 TOML question and one plan per workflow based on the skills. For a question give `prompt`, optional `context` and `independent_work`, and 2–4 ordered `[[option]]` tables with nonempty `label`, optional `explanation`, optional unique `id` (the parser generates `opt-1`, `opt-2`, and so on when omitted), and zero or one `recommended = true` (putting the single recommended option first is the skill convention shown in the example). For holds require a 40-character lowercase hexadecimal head argument. Show explicit `action` (`approve`, `merge`, `approve_and_merge` respectively for Attack, Defend and Flèche examples) and `impact`. Supply exact `review_lines` or multiline `review` for approval, `[merge]` with `method` (squash, merge, rebase), `base_branch` and `summary` for merging, both for combined. Reject unsafe preview text. End with `#cli-exits` mapping 0 success, 1 error, 2 usage, 3 GitHub sign-in needed, 130 interrupted.

### Trust, recovery and reading conventions

In Security, keep the actionable limitation first. Agents run under the user's workstation and `gh` permissions. They may post, push, approve or merge. Holds require agent cooperation. GitHub branch protection enforces repository rules. Distinguish a stopped dashboard from still-running agents. Explain unlocked paired-device risk and why readers should inspect reports before sharing.

- **Permissions** · authentication stays with `gh` and the agent CLIs. Cover read-only queries, sanitized terminal strings, validated PR links, argument arrays without a shell and the requirement to treat PR and changelog text as untrusted. Do not promise immunity to prompt injection.
- **Local data** · show `$XDG_DATA_HOME/riposte/riposte.db` or `~/.local/share/riposte/riposte.db`, WAL sidecars, sanitized metadata, sessions, decisions and history. No stored comment bodies. Private directories 0700, database, sidecars and reports 0600. Link the report location, config and [vulnerability reporting](../SECURITY.md).
- **Outbound** · distinguish read-only GitHub queries from normal provider traffic for launched agents and on-request weekly facts sent to Claude (titles, PR URLs, wait actors, metrics, no code or comment bodies). The generated draft stays local. No product telemetry, unsolicited update checks or report publishing.

Build the following recovery table as six headed groups. Start with `riposte doctor`, then a concrete next step. Never advise weakening branch protection or bypassing verification.

| Problem | Check and recovery |
|---|---|
| Installation | CPU, glibc, archive and digest, PATH and `--version`. On mismatch stop, re-download the matching release files in an empty directory and recheck. |
| Missing PR or tab | Owners, involvement, bot scope, title prefix versus fallback repo, minimum two teams, selected team and filter. Try All, clear Find, refresh and compare `list --known`. |
| Launch | `gh auth login`, Git and clone folder, binary on PATH, provider sign-in, `skills status`, `skills install`, picker, active session and Grok's optional `tmux`. |
| Decision or invalid config | Check offline/cache lag, new head, changed evidence, replaced question or session. Reopen only a current verified plan. Inspect `!`, run `config check`, fix the named line. A timed-out confirmation needs a session check before retrying. |
| Terminal and phone | Resize to at least 38×16, inspect `NO_COLOR` or unknown background fallback, use the keyboard if taps fail. Verify Rex client and Remote Control, terminal sound, quiet hours, focus and detected zone including UTC fallback. |
| Week and reports | Explain history backfill, offline and rate limits, working days, time zone and days off, missing samples, Claude-only prose, marked claims, protected edits and report location. |

Use `pre` with a `code` child for commands or files, visible language/action labels outside copied text, no shell prompt. Wrap long single commands visually without inserting characters. Keep indentation for files and output. Use native `kbd` for physical keys and `code` for commands, slugs and field names. Keep table captions, row and column headers with scope, top-aligned cells and 12 px vertical padding. Break URLs, slugs and SHAs safely. Split wide provider and keymap tables by subject first. If still wider than the column, use a named, keyboard-focusable scrolling region with a visible scroll cue. Keep essential context in the first column.

Use a 3 px left rail, plain heading and one or two sentences for **Before you run this**, **Check before confirming** or **If this fails**. Use ink for neutral notes, bad for an actual blocked state. Keep warnings adjacent to their affected action. Print the whole manual in light mode with all panels expanded, repeated table headers and wrapped code. Remove navigation, controls and video from print. Keep warnings and captions with their subject.

## 5. Manufactured media specification

### Shot list

Use nine paired stills, one short paired film and one universal social card. The board and decisions stay still for inspection. The film answers a different question, how a reply moves work off your list. The phone sequence advances only when asked. Keep the interactive simulation separate from the real captures.

All paired filenames use `<stem>-dark` and `<stem>-light` with the extension shown. Dimensions include chrome. Grid measures the terminal or the isolated dialog in cells. Pixel dimensions and ratios reflect the PNG files inspected for this release. Limits are per file, per theme, in KiB. Publish copies under `/assets/`.

| ID · stem | Source and format | Grid | Pixel dimensions · ratio | Cap | Placement and essential alt content |
|---|---|---|---|---|---|
| D · `desktop` | Native demo PNG | 1280×800 pt | 2560×1600 · 8:5 | 500 | Desktop preview and manual. Claude waits on web-app #95 above the embedded terminal. |
| B · `board` | Reuse PNG | 120×36 | 2256×1436 · 564:359 | 285 | Wide terminal fallback and film poster. Three PRs need you. Claude waits on web-app #95, Antigravity asks about archives and a bot update is ready. |
| Q · `question` | Reuse PNG | 64×19 panel | 1216×748 · 304:187 | 70 | Question. Antigravity recommends leaving archived items out while testing the export. Alternatives include adding an opt-in flag. |
| H · `go-ahead` | Reuse PNG | 64×19 panel | 1216×748 · 304:187 | 85 | Go ahead. The sample plan shows the full commit, review, squash into main and deployment impact above separate confirm and cancel actions. |
| P1 · `phone-list` | Reuse PNG | 42×24 | 816×924 · 68:77 | 65 | Narrow Home board and first phone step. Three cards under Needs you, #95 first, plus team counts, Find and Menu. |
| P2 · `phone-details` | Reuse PNG | 42×24 | 816×924 · 68:77 | 55 | Second phone step. Three points resolved on #95. Go ahead and Not yet are separate from Stop session. |
| P3 · `phone-not-yet` | New PNG | 42×24 | 816×924 · 68:77 | 65 | Third phone step. Claude will wait and ask again. Show the three preset notes and Write note. |
| W · `week` | Reuse PNG | 120×28 | 2256×1148 · 564:287 | 145 | Week from 768 px. Six PRs merged, nine reviews, median 4.2 working hours to merge, two stuck. |
| WN · `phone-week` | New PNG | 42×24 | 816×924 · 68:77 | 90 | Narrow Week. Same Week 51 numbers and Write report. |
| V · `answer` | New H.264 MP4 | 120×36 | 2256×1436 · 564:359 | 1536 | Optional 12-second Home walkthrough, B poster, text equivalent below. |
| OG · `og.png` | Static PNG | D and B | 1200×630 · 40:21 | 220 | Shared social image, fixed dark palette. |

Show full frames at up to half intrinsic width with automatic height. No second window frame, color filters, CSS text overlay, blur or cropped decision. For H also print the selectable example SHA `3f9c2ab49786adc0a21b56c0a556ea2193eb5d10` in the caption, wrapping without ellipsis. Give each still a labelled **Open full size** link to its current image. On small screens Q and H need the adjacent text explanation and this link even if the image appears to fit.

**Demo accuracy.** The shipped board and H show a combined plan on the synthetic #95 author session. Label the picture “Offline demo · combined plan”. The caption must state that live Defend holds for merge and the Flèche workflow combines approval and merge on bot updates. Never teach self-approval. Show #95 as a decision to inspect in the demo. Do not depict the demo PR completing a live merge. The [live plan parser](../crates/riposte-app/src/flows.rs) restricts an author plan to merge. Use the actual PNG files over illustrative wireframes where counts, names or row heights differ.

### Rendering instructions

1. Use [DemoBackend](../crates/riposte-app/src/demo.rs), its frozen time, demo ISO week, default bindings, emoji enabled and narrow ambiguous characters. Capture with [UiState](../crates/riposte-tui/src/app.rs), `sync_with_snapshot_at`, `render_at` and Ratatui `TestBackend`. Render once before the first event to establish the breakpoint. Feed real key presses through `handle_key_event_at`. Dispatch any returned backend intent to the demo, consume its outcome and latest snapshot, synchronize and redraw. Advance monotonic time only for the specified input or timer. Use independent fresh state for each take and theme.
2. Use macOS Swift CoreGraphics and CoreText at 2×, sRGB, opaque RGB, 18×36 physical pixel cells, 30 px mono type (Menlo regular/bold, system emoji fallback). Reproduce the existing glyph metrics, rules, underline, weight and tint from the styled cell buffer. Match B with 48 px left/right and 100 px top, 40 px bottom outer space including title bar. Match P1 with 30 px on all sides and no new OS chrome. Check the first rendered still against the original before encoding. Reuse originals byte-for-byte where listed.
3. **P3** · render P1, open the selected #95 with Enter (equivalent to a card tap), render P2, then `n` for Not yet. Stop before choosing a preset. Verify rows against `not_yet__presets__42x24__dark_rgb.snap`. **WN** · fresh P1, `w`, consume the Week load and synchronize, advance monotonic time by 3,001 ms and call `expire_timers` to clear the three-second `Loaded 2026-W51 (demo).` feedback bar, then redraw and capture the populated current week with no report written. Compare `week__populated__42x24__dark_rgb__emoji_on.snap` and its light counterpart in [the golden frames](../crates/riposte-tui/tests/snapshots/). No need to run an agent, fetch a PR or write a report.
4. Use only `acme/web-app`, `acme/api`, `acme/design-kit`, WEB, API, KIT, Mina, Jonas and Aiko in work examples. Preserve the invented demo titles. Exclude shell prompts, home paths identifying a person, device chrome, extraneous metadata, sound and real work data from captures. Check both rendered pixels and metadata.

### V · One reply, 12 seconds

Encode both variants with AVFoundation, H.264 High, SDR Rec. 709, 4:2:0, no audio track, 12 fps constant, 144 frames. Use a sync frame at each cut and fast start. Render changed states and hold identical buffers between changes. Frame ranges are inclusive. No simulated typing or pan. Use the real board as the poster and first frame.

| Seconds | Frames | Input at start and expected frame |
|---|---|---|
| 0–2 | 0–23 | Fresh B. All (3), #95 selected. Let the reader locate the three waits. |
| 2–4 | 24–47 | `2` selects API. Its first Needs you item is Export history, #121. Keep all team counts visible. |
| 4–9 | 48–107 | `Enter` opens Antigravity's question, inside the original board. Show all three choices and the line about testing the export. |
| 9–10 | 108–119 | `1` sends the recommended answer to the demo backend. Show “Reply sent.”, All (2), API (0) and #121 moving into Delegated with its one-second highlight. |
| 10–12 | 120–143 | Advance past the one-second highlight, holding the updated list through the end. The row reads “Antigravity is reviewing”. Stop here. |

Render the reply outcome at the cut. Assert #121 leaves Needs you in the refreshed snapshot. If the renderer and desired narrative disagree, keep the genuine state, investigate and reconcile the caption before release. Never patch words or counts into a frame.

Play the paired recording in a dialog only after the visitor chooses the demo. Offer the text walkthrough and a full-size board in the same viewer. Use a transcript immediately with reduced motion, unsupported video or media failure. Stop playback on dismissal, loss of page visibility, a theme change or a new request to reduce motion.

### Phone steps, theme and social card

List, Details and Not yet are user-paced and default to List. Use the matching light or dark captures, descriptions and full-size links. The narrow Week screenshot has a separate aspect ratio. Preserve the original pixels for all terminal media.

**Social card.** Render OG locally in sRGB on a dark background with the folded R and Riposte name. Pair the desktop Inbox and terminal dashboard with web-app #95 selected in both. Keep the release number out of the image. Describe the shared PR in the alt text.

## 6. Progressive enhancement and interaction matrix

- Without scripts, provide ordinary chapter links, all installation methods, a static dashboard, a text walkthrough and selectable examples. Keep print styles independent of the selected tab.
- Read the stored `riposte.theme` choice early. System follows the OS. Persist only an explicit selection. Use the same choice on the homepage, manual and error page.
- Arrows, Home and End focus tabs. Enter or Space activates the selection. Restore the selected installation method from the URL on history navigation. Keep unrelated fragments independent.
- Enable copying only for eligible examples in a secure context. On clipboard denial select the source and explain how to copy it.
- Use `/` or the search button to open the manual finder. Search locally across fields, commands, shortcuts, headings and aliases. Fold accents and rank exact identifiers first. Escape restores the prior context. Choosing a result closes the dialog and focuses the destination.
- Determine chapter and outline selection from scroll position without writing history on scroll. Keep selected links in view and avoid obscuring targets beneath sticky navigation.

## 7. Cloudflare Workers Static Assets, security, SEO and performance

### Publish contract and version source

Use [Cloudflare Workers Static Assets](https://developers.cloudflare.com/workers/static-assets/) and [Workers Builds](https://developers.cloudflare.com/workers/ci-cd/builds/) configured via root `wrangler.jsonc` (`name: "riposte"`, `assets.directory: "./site/dist"`, `html_handling: "auto-trailing-slash"`, `not_found_handling: "404-page"`, `workers_dev: false`, `preview_urls: true`, `previews: {}`, and `routes` binding `riposte.zunh.dev` as a custom domain). Set production branch `main`, repository root working directory, build command `node site/build.mjs`, deploy command `npx -y wrangler@4 deploy`, preview command `npx -y wrangler@4 preview`, and `NODE_VERSION` to the repository's pinned Node 24 version (keeping preview builds enabled). No platform-specific media generation during deploy. Produce media locally and check in the new source assets. Use build inputs from `site/`, `docs/assets/`, the workspace manifest, installer and any other referenced source. Never upload the repository root or the source templates. Serve HTTPS on `riposte.zunh.dev` and use its canonical origin everywhere.

- Read exactly one `version` from `[workspace.package]` in [Cargo.toml](../Cargo.toml). Derive the release tag once from the version. Read `rust-version` for the Cargo prerequisite. Validate the release or release-candidate format accepted by [bump-version.sh](../scripts/bump-version.sh). Fail the build on missing, duplicate or invalid input or a mismatch with the default `RIPOSTE_VERSION` in [install.sh](../scripts/install.sh).
- The existing bump script already updates both sources. Use this as the sync hook. Generate version labels, binary output, release and source URLs, download and checksum paths, raw installer, Cargo tag and metadata from those two derived values. No copied version constant in templates, JS, images or environment. Future release review still checks targets, features and dependencies. Keep the previous published site live until the release workflow finishes delivering the tag, three archives, `checksums.txt`, and pinned installer; only then trigger production deployment of the reviewed commit and verify the live URLs.
- Clean only the generated directory, emit deterministic UTF-8 output and verify the site with the network disabled. Reject unresolved variables, duplicate IDs, missing local targets, unmatched media pairs or unapproved hosts. Do not fetch a “latest” version or render external text at runtime. Use [Workers Static Assets routing](https://developers.cloudflare.com/workers/static-assets/routing/) (`auto-trailing-slash` and `404-page`) with top-level `404.html`. Check `/docs/index.html` resolves to `/docs/`. Use root-relative assets even on nested error URLs. Keep default revalidation for unversioned assets and HTML. No long-lived immutable cache on changing filenames.

### Response headers

Emit this literal [Workers Static Assets headers file](https://developers.cloudflare.com/workers/static-assets/headers/) in the publish root. Keep the [content security policy](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy) on one line. The header applies to the site, including direct entry to the manual. The CSP permits only local scripts, styles, images and film. All behavior uses local external files and class or attribute changes. No inline script, inline style, eval, analytics beacon, form submission, third-party embed or background API call.

```text
/*
  Content-Security-Policy: default-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; connect-src 'none'; font-src 'self'; worker-src 'none'
  Referrer-Policy: no-referrer
  X-Content-Type-Options: nosniff
  X-Frame-Options: DENY
  Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()
  Strict-Transport-Security: max-age=31536000
```

Use a standalone same-origin favicon file. No `data:` URLs, embedded styles or inline event attributes. Site search requires no form submission. Disable optional host analytics, injected scripts and media rewriting. Verify production and preview responses for the actual headers. No cookies, storage beyond the theme choice or third-party requests on page load. Distinguish the static host receiving HTTP requests from the binary's telemetry policy.

### Discovery and errors

| Route | Title and description intent |
|---|---|
| `/` | “Riposte — A GitHub PR inbox for desktop and terminal”. Mention coding agents and phone access via Rex. |
| `/docs/` | “Riposte manual — Desktop Inbox, terminal dashboard and CLI”. Mention installation, desktop build, demos, settings and shortcuts. |
| Missing | “Page not found — Riposte”. Use the shared header and theme, a 404 mono label, one plain sentence and **Home**, **Install** and **Docs**. Set `noindex`, omit canonical and social card. Never echo the failed path. |

Set English language, UTF-8, responsive viewport without zoom restrictions, a distinct 120–155 character description, a local favicon and matching light/dark theme colors. Canonical and `og:url` are exactly `https://riposte.zunh.dev/` or `https://riposte.zunh.dev/docs/`, no query or fragment. Supply `og:type=website`, `og:site_name=Riposte`, title, description, `og:image=https://riposte.zunh.dev/og.png`, PNG type, width 1200, height 630 and alt from section 5. Mirror title, description, image and alt on the Twitter tags, with `twitter:card=summary_large_image`. No invented account. No client-side meta injection. Nonproduction previews get `noindex` and production canonicals.

Generate a standard XML sitemap containing exactly the two production canonical URLs. Omit dates unless sourced from real changes. Serve this production robots file.

```text
User-agent: *
Allow: /
Sitemap: https://riposte.zunh.dev/sitemap.xml
```

### Budgets

Measure compressed transfer with a cold cache, one theme, no extensions and no playback. Test desktop and mobile separately. Retain native PNG sizes and reserve exact space for each art direction.

| Item | Maximum or target |
|---|---|
| HTML, compressed | Home 14 KiB, Docs 50 KiB, error 5 KiB |
| CSS and JS, compressed | Total CSS 14 KiB per route. Total scripts 14 KiB on Docs and 16 KiB on Home. Early theme script within 1 KiB. |
| Initial resources | Home wide ≤490 KiB, narrow at 2× ≤370 KiB, Docs ≤245 KiB. Count HTML, page styles, scripts, fonts and the illustration. Exclude lazy images and explicitly requested media. |
| Complete scroll | Load only the selected screenshot variants. Request zero video bytes before playback. |

| Experience | Median of three cold mobile lab runs at 1.6 Mbps, 150 ms RTT and 4× CPU slowdown. LCP ≤2.5 s, CLS ≤0.1 and main-thread blocking ≤150 ms. Local interactions and search rendering within 100 ms before the optional announcement delay. |

Discover the opening illustration in HTML. Defer scripts other than the early theme preference. Keep dashboard simulation code on the homepage and search code on the manual. Lazy-load the desktop capture. Load the static terminal board only in the fallback or viewer. Measure both narrow and wide layouts. Avoid field telemetry.

## 8. Acceptance and review checklist

Use two reviews. First verify the design against the tag and actual frames. Then test the built output from a clean checkout and a preview deployment. Record the route, viewport, theme, input mode, expected result and observed result for each discrepancy. Keep design decisions, build evidence and untested host behavior distinct.

### Design and copy

- [ ] The Home visitor can answer what Riposte does, who acts next, who can write to GitHub and how to try it without credentials. A returning visitor can reach a setting, key or command by a stable Docs link.
- [ ] Check Home and Docs independently for macOS Apple Silicon ARM64, Linux x86_64 and ARM64 glibc, source prerequisites, Windows status with #36, four methods, verification stop condition, PATH, offline demo, `git`, signed-in `gh`, four optional agent binaries and optional Rex.
- [ ] Verify desktop and terminal preview defaults, direct links, switching, expansion, history and both theme variants. Search for GUI and TUI and try both demo commands.
- [ ] Compare one-liner, manual filenames, checksum link, verification commands, extracted filename and Cargo command byte-for-byte with the tagged README and installer. Verify SHA-256 language applies to the archive and atomic replacement to the script installation.
- [ ] Compare the four providers, three roles, `/riposte`, lowercase/uppercase, Enter, `--auto`, ask, stop, stale plan and deferral against the shipped skills. The illustrated combined demo plan never teaches self-approval. Enter never confirms. `riposte go` opens a session.
- [ ] Cross-check all configuration fields and 58 binding names against the parser, including retained defaults and focus conflicts. Compare 18 user and skill commands, nested forms, global options and exit codes against `--help`. Verify demo JSON examples and test key sequences offline.
- [ ] Verify working-hour arithmetic and Week 51 numbers. Check the report disclosure names Claude alone for prose, lists facts-only fallback and warns that the CLI demo report writes to disk. No claim of guaranteed prose accuracy, agent isolation during normal workflows, verified universal phone taps or a shipped GUI.
- [ ] Inspect prose, alt text, image pixels, transcripts, filenames and metadata for invented work data only. Do not copy real PRs, tokens, team names, personal paths or issue keys.

### Interaction and layout

- [ ] At 320, 390, 767, 768, 1023, 1024, 1279, 1280 and 1440 px, check both themes, portrait and landscape, large text, 200% zoom and reflow at 320 CSS px. No page overflow, covered anchors, clipped SHA, hidden warnings or unreadable nested table traps.
- [ ] Test JS off, failed script, denied storage, denied clipboard, missing image, unsupported video, forced colors and reduced motion. Copy reproduces one clean command. Deep-link directly to Manual and Cargo on each route, test Back from the first Cargo activation on a fragmentless page (restoring Installer without extra history entries), then test Forward and print.
- [ ] Complete navigation by keyboard, touch and a screen reader. Check skip links, nav names, hierarchy, visible focus, tab activation, disclosure state, announcement timing, Escape, mobile contents return, video dismissal and image descriptions. Verify native browser Find, zoom and text selection.
- [ ] Search for `agy`, `fleche`, `--session-id`, `respond_within`, `confirm_stop`, `Windows` and an absent term. Verify accurate links, empty state, clearing, no history churn on scroll and no outgoing request. Check direct loading of every chapter and nested command anchor.
- [ ] Recompute contrast on computed styles including hover, focus and selected states in both themes. Confirm every status survives without color. Check all eight still pairs, the single film pair and the 1200×630 card against the manifest, frame counts, poster, duration, observed states, budgets and safe area. Change theme and reduce motion during playback.

### Build and delivery

- [ ] Build twice from clean inputs with Node 24 and no network or installed packages. Compare output names and bytes. Check generated links and files, poster variants, unique IDs, root-relative paths, titles, canonical tags, OG/Twitter fields, sitemap, robots and preview indexing.
- [ ] Exercise a release bump in a disposable copy. Verify every generated release string follows the manifest, a mismatched installer fails the build, and `main` deploys cleanly via `npx -y wrangler@4 deploy`.
- [ ] Check the actual hosted response on both routes and a nested unknown path for status, headers, MIME types and clean URLs. Confirm no CSP errors, host-injected script, outside resource, third-party cookie, telemetry, speculative video or broken link. Measure initial and complete weights, LCP, CLS and input latency.
- [ ] Run `mise run check` including `typos`, `markdownlint-cli2` and offline `lychee` with fragments. Run `mise run audit` if dependencies, `mise.toml` or GitHub workflows change. Record separate site build and browser results alongside repository checks.
