# Riposte on the web

Design for [issue #38](https://github.com/zunhdev/riposte/issues/38) · [riposte.zunh.dev](https://riposte.zunh.dev/) · [v0.4.2](releases/v0.4.2.md) · terminal dashboard and CLI.

The first useful thing a visitor sees is a decision waiting on a real terminal board. The first useful thing they can do is try that decision offline. A returning reader can land directly on a command, a key or the rule that stopped a merge.

Use the [shipped specifications](../openspec/specs/), [release README](../README.md) and [command parser](../crates/riposte/src/main.rs) as the release baseline. [Product](product.md) owns behavior, [terminal design](design.md) owns the interface, [configuration](configuration.md) owns settings, [architecture](architecture.md) owns integration limits and [security](security.md) owns the trust model. The instructions below define how to present them. Keep future clients and roadmap promises off both pages.

## 1. Information architecture and routing decision

**Publish two documents.** Use `/` for the working example and installation, and `/docs/` for one complete, searchable manual. Give both the identical install component. Someone landing on the manual from a search result can get started without visiting the homepage.

| Approach | What works | Cost for this release |
|---|---|---|
| One combined page | One download, browser Find across everything, no jump between pitch and first run | After the first five minutes the task changes. Looking up a case-sensitive key, any of 18 top-level commands, a provider exception or a TOML default calls for a persistent index. Adding that index beside the opening board shrinks its text. Hiding the reference in disclosures makes it harder to scan, link and print. |
| Two documents | The board gets the full width. The reference keeps its place, permanent links, a local index, browser Find and one print action. | One navigation for a deeper question. Keep install, demo and the safety boundary in context on both pages. Share their facts at build time. |
| Separate pages per chapter | Shorter individual documents | Following a single hold would cross session, keymap, CLI and security pages. The whole reference fits in a modest text download. Avoid a router and a multi-page search index. |

### Address book

Use root-relative internal links with trailing directory slashes. The fragment order below is also the reading order. IDs are stable even if headings change. Use `#top` on the top landmark and `#main` on the main landmark of every page.

| Location | Contents and destinations |
|---|---|
| `/` | Intro, `#install`, `#demo`, `#board`, `#workflows`, `#question`, `#go-ahead`, `#phone`, `#week`, `#how-it-works`, `#next` |
| `/docs/` | Title, `#contents`, `#install`, `#demo`, `#first-run`, `#board`, `#agents`, `#workflows`, `#decisions`, `#phone`, `#alerts`, `#week`, `#configuration`, `#keymap`, `#cli`, `#security`, `#troubleshooting`. Section 4 assigns the subordinate anchors. |
| Both install modules | `#installer`, `#mise`, `#manual`, `#cargo` select and reveal that method. Empty fragment or `#install` selects Installer; unrelated fragments retain the current selection. `#demo` is always outside the method panels. |
| Unknown path | Root `404.html` with real 404 status, Home, Install and Docs links. Never rewrite missing paths to the homepage. |
| Public files | `/robots.txt`, `/sitemap.xml`, `/favicon.svg`, `/og.png`, `/assets/…`. No app API, account, per-version routes or remote search. |

### Shared chrome

- First focusable link **Skip to content** → `#main`. On Docs add **Skip to reference** → `#cli`. Then a 64 px masthead with a bottom hairline, brand left, **Install** (local `#install`, or `/#install` from an error), **Walkthrough** (`/#board`), **Docs** (`/docs/`), **GitHub** ([repository](https://github.com/zunhdev/riposte)) and **Theme** right. Brand → `/`. Underline the current page with a 2 px rule and set `aria-current="page"` on its link. The release tag beside the brand links to the tagged release.
- At 768–1023 px use 56 px height and 16 px link gaps. Below 768 use one 56 px row with brand, Install, Docs and **Menu**. Put Walkthrough, GitHub, release and Theme inside a native disclosure below Menu. Allow a second line at larger text settings. Keep the header in normal flow on Home. On Docs make it sticky from 1024 px when viewport height is at least 640 px. Never cover focus or the destination heading.
- Footer in document flow, separated by a rule. Brand, version, **First run** → `/docs/#first-run`, **CLI** → `/docs/#cli`, **Security** → `/docs/#security`, [GitHub](https://github.com/zunhdev/riposte), [MIT](../LICENSE-MIT) or [Apache-2.0](../LICENSE-APACHE), **Back to top** → `#top`. Use the tagged repository blob URLs for licenses on the site. Wrap into two logical groups on mobile. External links open in the same tab, with no tracking parameters.
- Home captions link to the relevant manual section. Manual links back to a pictured example use “See the … example” and a Home fragment. Only add these where the picture helps. Never make a visitor leave the manual to finish a task.

### Files and ownership

Build once with Node 24 built-ins from the repository root. Keep source and output separate, with the entire public tree under `site/`.

```text
site/
  .gitignore       excludes /dist/
  build.mjs
  src/
    home.html  docs.html  404.html
    shared/       head, header, footer, install, demo, trust, picture templates
    assets/       site.css, theme.js, site.js, docs.js
    media/        new paired captures and film, favicon.svg, og.png
    _headers
  dist/           generated, ignored, sole static publish directory
    index.html
    docs/index.html
    404.html  _headers  robots.txt  sitemap.xml  favicon.svg  og.png
    assets/       styles, scripts and all published media
```

Copy the named originals from [the screenshot directory](assets/) during build. Keep each binary source in one place. Expand shared templates, links, release variables, contents and metadata at build time. Assemble the index from the same heading and ID records as the chapters. No package install, browser template fetch, external fonts, client routing, hydration, server-side Worker scripts or runtime GitHub requests.

## 2. Visual system and design tokens

Use the cadence of a fencing exchange. A short question, space, then a precise response. Align the name, headlines, figure rails and chapter numbers to one left edge. A thin horizontal rule with a short, heavier segment under the current label echoes the board's team tabs. A small `▸` locates the current step. Let the terminal carry the density and color.

### Color

Use the [terminal RGB roles](design.md#theme-and-contrast) unchanged. The page matches the actual outer pixels of the screenshots. Use opaque fills throughout. The only muted border is decorative.

| CSS custom property | Dark | Light | Use |
|---|---|---|---|
| `--page` | `#0D1117` | `#FFFFFF` | Canvas, outside of captures, text on inverse buttons |
| `--surface` | `#171C25` | `#F5F7FA` | Code samples, menu and return links on hover |
| `--well` | `#1E1E2E` | `#EFF1F5` | Terminal interior, bounded reference headers |
| `--selected` | `#2E2F3E` | `#DEE0E5` | Active step, selected TOC hit, selected text background |
| `--rule` | `#343C49` | `#D5DAE1` | Nonessential section and row separators only |
| `--ink` | `#EBEDF2` | `#1C2028` | Titles, text, primary action fill |
| `--quiet` | `#B5BDCA` | `#515A67` | Captions, metadata, secondary text |
| `--line` | `#A3ACBA` | `#59606C` | Control outlines, required separators, graphical marks |
| `--need` | `#FFD270` | `#785000` | Needs you name/count and a warning that auto has become active |
| `--agent` | `#98BEFF` | `#234F9F` | All four provider names |
| `--yours` | `#68DBDE` | `#005E67` | Your PR reference |
| `--others` | `#FCA5DD` | `#90205F` | Teammate name when relevant |
| `--good` | `#76D89B` | `#136339` | Passing checks, positive trend or copied text, with words |
| `--bad` | `#FF928D` | `#AD221D` | Overdue, failure or blocked operation, with reason |

Set `--link: var(--yours)`, `--focus: var(--yours)`, `--action-bg: var(--ink)`, `--action-fg: var(--page)`. Underline prose links at 0.18 em offset, 1 px thick, 2 px on hover. Use ink on selected and hovered navigation. The primary action uses inverse ink and page only, with an underline on hover. Reserve yellow strictly for the two attention cues above. Never assign providers brand colors. Keep text at full opacity in every state.

### Contrast record

Measured from the hex values above using [WCAG relative luminance](https://www.w3.org/TR/WCAG22/#dfn-relative-luminance). Each pair is dark / light against the specified background, floored to two decimals, in units of contrast to one. The selected tint uses the terminal's rounded 92% well and 8% ink per sRGB channel.

| Foreground | Page | Surface | Well | Selected |
|---|---|---|---|---|
| Ink | 16.15 / 16.32 | 14.58 / 15.20 | 14.00 / 14.43 | 11.25 / 12.35 |
| Quiet | 9.99 / 6.98 | 9.02 / 6.50 | 8.66 / 6.17 | 6.96 / 5.28 |
| Line | 8.26 / 6.33 | 7.45 / 5.90 | 7.15 / 5.60 | 5.75 / 4.79 |
| Need | 13.25 / 7.12 | 11.96 / 6.64 | 11.48 / 6.30 | 9.23 / 5.39 |
| Agent | 10.04 / 7.80 | 9.06 / 7.27 | 8.70 / 6.90 | 6.99 / 5.90 |
| Yours, link, focus | 11.51 / 7.50 | 10.39 / 6.99 | 9.97 / 6.63 | 8.02 / 5.68 |
| Others | 10.42 / 8.21 | 9.40 / 7.65 | 9.03 / 7.26 | 7.26 / 6.21 |
| Good | 10.87 / 7.31 | 9.81 / 6.81 | 9.42 / 6.46 | 7.57 / 5.53 |
| Bad | 8.78 / 6.94 | 7.93 / 6.47 | 7.61 / 6.14 | 6.12 / 5.25 |

Gate unrounded ratios at 5:1 for regular text, 4.5:1 for selected text and 3:1 for required graphical cues against adjacent fills. Actual selected text bottoms out at 5.25:1. Line is for geometry. Inverse buttons retain 16.15 / 16.32. Use a 3 px focus outline with a 3 px page-colored gap on inverse buttons. In forced colors let the browser supply system colors, preserve marks, outlines and underlines, and give selected items an explicit border.

### Type, geometry and rhythm

- `--sans` = `system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif`. `--mono` = `ui-monospace, "SFMono-Regular", Menlo, Consolas, "Liberation Mono", monospace`. Use sans for the question and explanation, mono for the wordmark, short labels, keys, code, PRs, counts and times. Use tabular numerals for comparisons. Disable code ligatures. No font downloads.
- Wordmark “Riposte” in mono 20/24, 700. Precede it with a custom 24 px mark in ink. On a 24×24 grid draw a 2 px stroke from (3,19) to (20,2), a short guard from (4,12) to (11,19) and a 2 px radius pommel at (3,19). Round caps. Keep the mark decorative beside text. Use the same silhouette on a fixed dark square in the favicon with a light stroke. Keep the fencer emoji inside real terminal captures.
- Use the following type scale. Numbers are CSS px at a 16 px root, size / line height. Implement in rem with unitless leading. Honor browser text preferences. Left align and balance short headings. No forced line breaks in prose.

| Token | ≥1280 | 1024–1279 | 768–1023 | <768 | Weight and tracking |
|---|---|---|---|---|---|
| `--display` | 56/58 | 48/52 | 46/50 | 36/40 | 700, −0.04 em |
| `--chapter` | 36/42 | 32/38 | 30/36 | 28/34 | 650, −0.025 em |
| `--subhead` | 22/29 | 22/29 | 21/28 | 20/26 | 650, −0.01 em |
| `--lead` | 20/30 | 19/29 | 18/28 | 18/27 | 400, normal |
| `--body` | 17/27 | 17/27 | 16/26 | 16/25 | 400, normal |
| `--code` | 14/22 | 14/22 | 14/22 | 14/22 | 450, normal |
| `--label` | 14/20 | 14/20 | 14/20 | 14/20 | 550, normal |

Use `--space-1` through `--space-10` = 4, 8, 12, 16, 24, 32, 48, 64, 80, 112 px. Leave 112/80/64/48 px between Home sections in descending breakpoint order. Within a section use 12 px from label to heading, 16 to copy, 24 to its action, 32 to the figure, 12 to its caption. Max prose 66ch, lead 45ch. `--hairline` = 1 px, `--active` = 2 px, `--radius-key` = 4 px, `--radius-control` = 6 px, `--radius-code` = 8 px. Controls at least 44×44 px, inline prose links excepted. No shadows, gradient fills, nested panels, device mockups, decorative statistics or floating badges.

Use `--feedback-time` = 120 ms with `--ease` = `ease-out` on control background or underline only. `--copy-time` = 2000 ms until the original label returns. Switch theme, images and sections immediately. No scroll animation, typing effect, pulsing or idle playback. Under `prefers-reduced-motion: reduce` set feedback duration to zero, retain readable status time and follow the static media rules in section 5.

## 3. Promo page blueprint

### Composition

Center a maximum 1128 px Home column. Use 12 equal tracks with 24 px gutters at ≥1024 and at least 48 px outer margins, 8 tracks with 20 px gutters and 32 px margins at 768–1023, and one track with 20 px margins below 768 (16 px at ≤359). At 1280 the side margins are 76 px and each six-track half is 552 px. Keep all grid children shrinkable. Use 24 px gaps between split columns. From 1024–1279 follow desktop composition with the smaller type scale. Keep room for a third headline line.

```text
Desktop                                  Tablet                     Mobile
brand   version      navigation          brand   navigation         brand Install Docs Menu
───────────────────────────────          ───────────────────        ───────────────────────
what / why    │ Install + OS             what / why                 what / why
next action   │ method + command         OS / method / command      OS / method / command
trust + live  │ demo                     demo + live setup          demo + live setup
01  Needs you 3 ──────── Demo            01  Needs you 3            01  Needs you 3
full board · optional film               full board                 narrow list + wide link
triage caption + controls                caption + controls         caption + transcript
02  workflows │ three rows               three rows                 workflow rows
03  reply     │ question                 reply then question        reply then question
04  verify    │ full plan                verify then plan           verify then plan
05  Rex       │ card / details / note    Rex │ phone frames         Rex then phone frames
06  Week clock + full Week               clock + full Week          clock + narrow Week
07  how it works / safeguards            how it works               how it works
next steps + footer                      next steps + footer        next steps + footer
```

At the top use 48 px desktop, 32 px tablet or 24 px mobile after the header. Start the board 32 px below the opening block, overriding the normal section gap. At 1280×800 with the default method enhanced, default text size, aim to show the board header and the entire first selected row without scrolling. At 390×844 show the platform list, installer and demo command before the board. No viewport-height hero or sticky bottom bar. On phones link to the narrow board from the intro. Wide and narrow views each need native-size image links. Honor content growth over first-screen targets at large type sizes, in expanded methods or without JS.

### Opening copy

Use one H1, 4–8 words, anchored on who needs a response. Working line “Which pull requests need you?” Follow with 22–32 words naming Riposte as a personal GitHub terminal dashboard and CLI, teams, agent handoff and a decision tied to a commit. Put **See the board** → `#board` and **First run** → `/docs/#first-run` on a single text line that can wrap. Add a 16–24 word trust line naming the reader (Riposte), the writer (the agent with your permissions) and branch protection. Give the primary visual action to the installer copy button. No second download button or separate hero illustration.

### Installation on both pages

On Home at 1024 px and above, place `#install` in the right six columns for Installer, mise and Cargo. When Manual is visible, including without JS, use the full width below a two-column introduction. Put download and verification side by side, followed by the checksum warning and extraction command on the next row. Keep the live setup note directly beneath the trust line even when disclosures open. On smaller screens and Docs, stack the steps in order and place the live note after the demo, as in the source.

Use subhead size for the install heading, label size for the support list and helper text, and 8 px gaps inside the module. At desktop put the short demo command and its label on one row. On Docs start the module immediately under the H1 and one-line scope. Label it **Install Riposte** with the release link. Use a definition list with three permanently visible rows. Method and architecture choices never hide the support matrix. Do not infer platform or CPU from the browser.

| Row | Required visible information |
|---|---|
| Prebuilt | **macOS** Apple Silicon (ARM64) · **Linux** x86_64 and ARM64, glibc. Break between systems as needed. |
| Source | **Intel macOS / other Unix** · try Cargo with Rust 1.100.0+ and a C compiler for bundled SQLite. No prebuilt or tested-platform promise for these targets. |
| Windows | **Not yet supported** · link [#36](https://github.com/zunhdev/riposte/issues/36). |

After 16 px, place a tab row **Installer · mise · Manual · Cargo** above one inset code surface. Left-align the labels. Mark the active label with the heavy underline. Give active panels their natural height. The default method needs one 14 px command, an adjacent **Copy** button and one sentence of no more than 24 words. Keep the demo visible below any selected method and the live prerequisites outside the panels.

1. **Installer** (`#installer`). Use this literal one-line command. Allow visual wrapping anywhere in the URL. Link **Read installer** to [the pinned script](https://github.com/zunhdev/riposte/blob/v0.4.2/scripts/install.sh). State that the script verifies the **archive** against the release SHA-256 checksum, checks the binary version and atomically replaces `~/.local/bin/riposte`. The downloaded shell script itself runs on trust. Avoid implying signature verification.
2. **mise** (`#mise`). Show `mise use -g github:zunhdev/riposte@0.4.2` and `mise upgrade github:zunhdev/riposte --bump`. Note that [mise](https://mise.jdx.dev) fetches the prebuilt GitHub release archive for macOS ARM64 or Linux and verifies `checksums.txt`, and that pinning installs immediately whereas `@latest` respects `minimum_release_age`.
3. **Manual** (`#manual`). Give numbered steps and a platform/file table. Download [checksums.txt](https://github.com/zunhdev/riposte/releases/download/v0.4.2/checksums.txt) and **one archive** into a new empty directory. Resolve file links against the same release download directory. Show the OS-specific check first, then a separate instruction to continue only if the selected filename says `OK`, followed by the extraction and install block. A mismatch or missing result means stop. No combined copy across the verification boundary.
4. **Cargo** (`#cargo`). Restate the toolchain prerequisite and pin the Git tag with `--locked`. The default executable path here is `~/.cargo/bin/riposte`. Mention the Cargo bin directory in PATH guidance.

#### Installer command

```sh
curl -fsSL https://raw.githubusercontent.com/zunhdev/riposte/v0.4.2/scripts/install.sh | sh
```

#### Manual downloads

| System | Archive filename |
|---|---|
| macOS ARM64 | `riposte-darwin-arm64.tar.gz` |
| Linux x86_64 glibc | `riposte-linux-amd64.tar.gz` |
| Linux ARM64 glibc | `riposte-linux-arm64.tar.gz` |

Keep both check commands as individually labelled blocks. On macOS use `shasum -a 256 -c --ignore-missing checksums.txt`. On Linux use `sha256sum -c --ignore-missing checksums.txt`. In that same directory, after a match, show the following commands together.

```sh
tar -xzf riposte-*.tar.gz
mkdir -p "$HOME/.local/bin"
install -m 755 riposte "$HOME/.local/bin/riposte"
```

#### Cargo command

```sh
cargo install --git https://github.com/zunhdev/riposte --tag v0.4.2 --locked riposte
```

**After any method** offer `riposte --version` (expect `riposte 0.4.2`), a small **Command not found?** disclosure (`~/.local/bin`, `~/.cargo/bin`, and `mise activate` / shims), and a concise **Updating Riposte** disclosure linking to `/docs/#upgrade` (covering `mise upgrade`, re-running the latest `install.sh`, manual/Cargo upgrades, and checking `riposte skills status` / `riposte skills install`). Keep the demo out of these disclosures.

**Try it offline in 10 seconds** (`#demo`) gets a separate, short, copyable `riposte --demo` line. The timer refers to exploring after install. No sign-in, config, network or agent required. In a wide terminal press `g` to inspect the first plan, `Esc` to return, `?` for help and `q` on the board to quit. In a narrow terminal open the top card, choose **Go ahead** to inspect and **Back** to return. Reserve 25–40 words for live mode on both pages. Require `git` and GitHub CLI `gh` signed in to GitHub.com with `gh auth login`. Offer `claude`, `agy`, `codex` or `grok` and Rex as optional. Link **Set up my board** → `/docs/#first-run`.

### Walkthrough and copy contract

Each numbered stop starts with a quiet two-digit mono number, a human heading (≤8 words) and a trailing fine rule. Use the same baseline for number and heading. Make the headings meaningful without the sequence numbers. Captions describe what changed, with a specific key or observed result, in 10–22 words. Keep commands, captions, labels and link text outside the paragraph budgets below. Prefer verbs, actual wait reasons and local times from [Words and symbols](design.md#words-and-symbols). Distinguish fictitious demo facts from product guarantees.

| Stop and layout | Story and required content | Manual links |
|---|---|---|
| 01 · `#board`, all tracks | Start with **Needs you · 3** and a quiet **Offline demo** label. Give the figure the full width. Below it place a 40–55 word caption and explanation. Lead with the 9 working hours of waiting on web-app #95, then the export question and package update. Explain longest wait first, team counts, `Tab`, `↓`, `Space` and `/`. Name With agent, Waiting and Done today in order. Offer the film and transcript here. | `/docs/#board`, `/docs/#keymap` |
| 02 · `#workflows`, 4 + 8 | Left, 30–42 words about choosing a signed-in agent with `p`, with Claude Code, Antigravity, OpenAI Codex and Grok Build in that order. Right, three ruled rows with key, skill, target and outcome. Give each 16–25 words and one command. Close with the finish rules in 30–45 words. Include the separate `/riposte` configuration skill in one short line. | `/docs/#workflows`, `/docs/#agents`, `/docs/#riposte-skill` |
| 03 · `#question`, 5 + 7 | In 45–60 words, select Export history, press `Enter`, read “Include archives?”. Antigravity tests the export while you weigh two existing integrations. Press `1` for the recommendation, `r` for a custom reply or `l` to delegate. Explain that `ask` returns immediately and `watch` delivers the answer. Show Q. | `/docs/#ask` |
| 04 · `#go-ahead`, 5 + 7 | In 65–85 words show `g` on the held PR, compare the full SHA, checks, approvals, impact, exact review and merge target. Read to the end. `y` confirms only a verified plan, `Esc` cancels, Enter never confirms. From the board `n` sends the plan back with a note. Changed head, checks or reviews block the old plan. Show H and the trust line at this decision. | `/docs/#hold`, `/docs/#security` |
| 05 · `#phone`, 6 + 6 | In 40–55 words introduce [Rex](https://www.superlogical.com/rex) as a way to use the running terminal from a phone. Choose the top card, inspect Details, then open Not yet for “After the release”. Go ahead opens a separate confirmation. Give a keyboard fallback for unavailable tap delivery. Show P1–P3. | `/docs/#phone`, `/docs/#alerts` |
| 06 · `#week`, all tracks | Two halves above the image. Left, 35–45 words with `w`, eight weeks, six merges, nine reviews and 4.2 working hours median ready to merged in the example. Right, a typeset calculation “Fri 16:00 → Mon 10:00 = 2 working hours” with Mon–Fri 09:00–17:00 stated. Show W or WN. Below, 55–75 words on `r` in Week, `riposte week --report`, local Markdown, checked PRs, links and numbers, and preservation of edits. Name Claude-only tool-free prose and the three facts-only alternatives. | `/docs/#week`, `/docs/#reports` |
| 07 · `#how-it-works`, 4 + 8 | Left, a 25–35 word explanation of three interruptions (new PR by someone else, agent needs you, your or reviewed PR merged) and quiet updates. Right, the four labelled lines below. Link to configuration, alerts and the trust model. | `/docs/#configuration`, `/docs/#alerts`, `/docs/#security` |
| `#next` | One unnumbered row with **Install Riposte** → `#install`, **Read the manual** → `/docs/`, and **CLI reference** → `/docs/#cli`. No signup or duplicate installer. | Footer follows. |

In 02 use `a` · `/attack` for a teammate's review and recheck, `d` · `/defend` for fixes on your own PR, and `f` · **Flèche** · `/fleche` for a bot update. Show these as separate illustrative launches on eligible, unlinked PRs. The pictured #118 and #95 already have sessions. A second start returns to the session. Lowercase always holds before approval or merge. Uppercase `A D F` or `--auto` allows finishing after checks and repository rules. When Enter launches or `start` omits `--auto`, the team default applies, initially `hold`. Agent work before the hold can include GitHub writes.

```text
riposte start attack acme/api#118 --agent codex
riposte start defend acme/web-app#95 --agent claude
riposte start fleche acme/design-kit#64 --agent grok
```

In 07 use one ruled definition list, 12–24 words per entry. **Read** · Riposte uses signed-in `gh` strictly for GitHub reads. **Remember** · one Rust binary shares local SQLite in WAL mode between dashboard and CLI, without a daemon or telemetry. **Ask or hold** · a question permits independent work, a hold waits on a specific plan and commit. **Act** · after a final read Riposte signals the agent, which can write using your permissions. Holds are cooperative. Keep GitHub branch protection. Keep this legible as text with every image disabled.

From 768–1023 stack each split row in reading order except 05, which uses 4 + 4. Center Q and H at up to 608 px, phone frames at up to 408 px. Below 768 stack everything, use the narrow captures for the board and Week and expose the wide originals by text link. Keep workflow keys beside their skill and put shell examples beneath their meaning. No page-wide horizontal scroll at 320 px.

## 4. Documentation experience blueprint

### Reading and navigation

- Use the H1 **Riposte manual**, a version link, and one 15–24 word scope sentence. Start with the shared install and demo blocks. Ignore Home's sales narrative here. Readers should be able to install, configure, run, understand and troubleshoot Riposte entirely on this page.
- At ≥1280 use a centered 1184 px grid with 248 px contents, 48 px gap, 680 px article and 32 px gap to a 176 px **In this chapter** rail. At 1024–1279 use 48 px outer margins, give the contents 224 px, a 32 px gutter and the remainder to an article capped at 720 px, with nested links in contents replacing the right rail. Prose caps at 66ch. Align contents, H1 and right rail by their first baselines. Both rails stick 16 px below the header, fit the remaining viewport minus 24 px and scroll independently if needed. Use normal document flow for the article.
- At 768–1023 use a single centered column up to 720 px with 32 px outer margins or more. Below 768 use Home margins. Put a native **Contents** disclosure with search and the same grouped links before the H1. On small screens keep only its closed 48 px summary sticky while reading, with the current chapter name. Open in flow with a maximum height of 65dvh and internal scrolling. If height is under 640 px disable all sticky positioning. No overlay covering the reading area.
- Group contents into **Start** (Install, Demo, First run), **Daily use** (Board through Week), **Reference** (Configuration, Keymap, CLI) and **Help** (Security, Troubleshooting). Use one `nav` per visible rail with distinct accessible names. Right rail shows the active chapter's subordinate links and **Back to contents**. Include searchable subheadings as static nested index links even without JS. Place a **Contents** return link after every chapter. Add compact previous and next links to adjacent chapters in document order, omitting unavailable neighbors. Keep these links outside the shared modules.
- Use one H2 for each primary fragment in the address book except the navigation landmark `#contents`, H3 for the subordinate IDs below, H4 for individual CLI commands. Place IDs on visible targets, with self-links named “Link to [heading]”. Preserve native deep links, text selection, browser history and Find. Give each destination an offset equal to the visible sticky stack plus 16 px. Hash changes must expose any containing panel before positioning.

### Chapter inventory and copy slots

Use one action-led summary (≤24 words), task steps or a table, then an observed outcome and the next useful link. Budgets cover explanatory prose per chapter, excluding code, reference rows, headings and captions. Within tables allow up to 24 words per explanatory cell. Render the facts as useful instructions. Keep routine details in plain sight.

| Chapter and anchors | Required coverage |
|---|---|
| `#install`, `#demo` | Exact shared module from section 3, including Manual verification and Cargo, with desktop and narrow demo instructions. Add a link to [the release](https://github.com/zunhdev/riposte/releases/tag/v0.4.2). |
| `#first-run` · `#setup`, `#doctor` · 110–160 words | Ordered blocks for `gh auth login`, `riposte setup`, `riposte doctor`, `riposte`. Explain 90 days of recent PRs, clone, agent and Rex discovery, preview before save, optional skills and additive reruns through symlinks. Show how to decline, specify another scan directory, inspect skills, check installed versions, or run with no agent. End with `?`, `Esc`, `q` and link to troubleshooting. |
| `#board` · `#scope`, `#groups`, `#find`, `#freshness` · 170–240 words | Owners plus involvement (author, direct or team review request, previously reviewed). Renovate, Dependabot and configured update bots appear unrequested only for mapped repos in team repos or repo entries. Explain requested, reviewed and active linked-session exceptions, including cached reads. Show four mutually exclusive groups with action, status and example each. Longest wait leads Needs you. Explain working-time overdue threshold, resolved/total, merged since local midnight, five shown and `m`. Team title key wins over repository fallback, unmatched stays under All. Tabs from two teams, counts unaffected by selection or Find. Explain selection, details/history, main action, search below and offline/retry. |
| `#agents` · `#providers`, `#picker`, `#skills`, `#sessions` · 140–210 words | Matrix below. Require signed-in binary on PATH, installed matching skills and mapped local Git clone for dispatch. Show picker readiness, source, reset, override order and how to fix an unavailable winner. Explain hand-started skills, one active session per PR, return/attach, terminal handoff and confirmed stop, leaving the PR open. Distinguish stale status from an active watcher. |
| `#workflows` · `#attack`, `#defend`, `#fleche`, `#riposte-skill` · 45–75 words per skill | For each PR workflow give eligible PR, default key, slash invocation inside the agent, CLI launch, changes the agent may make, hold point, and how it ends. Use the role rules below. Separate `/riposte` as a config editor. Never offer `riposte start riposte`. |
| `#decisions` · `#finish`, `#ask`, `#hold`, `#not-yet` · 220–300 words | Compare lower/upper case, Enter and CLI in one table. Disclose auto scope before examples. Explain questions, permission prompts, commit review, stale cases, deferral and escalation below. Link to the pictured question and confirmation, CLI file formats and branch protection. |
| `#phone` · `#narrow`, `#rex` · 100–160 words | Show P1–P3 as a worked example. Narrow terminal means 38–69 columns, minimum 38×16. At 70–109 list sits above details, at 110+ alongside. Describe thumb-sized cards, three-row buttons, Back, History, more, Find and Menu, launch and stop, browser and agent links, questions, presets and explicit confirmation. Mention the 500 ms stability guard and retry after layout change. Describe Rex tab focus, optional palette, Remote Control requirement for client actions, session-name and OS opener fallbacks. Keyboard remains available. Link [remaining host checks](https://github.com/zunhdev/riposte/issues/12). Avoid promises about tap delivery, link routing or phone push on every device. |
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
| `#cfg-look` · `[look]` | Booleans `emoji` true and `motion` true. Plain labels survive, motion controls group-change highlights. These affect the terminal only. |
| `#cfg-keys` · `[keys]` | Action name to key string or array of key strings, replacing defaults. Show `browser = "b"` and `up = ["up", "k"]`. Link each context table. |

Give each entry in [Default keymap](design.md#default-keymap) its context, visible key, action in words and configurable name. Expand ranges in the searchable content. These are all 57 names. The same key can mean different things in exclusive contexts.

| Context | Defaults → configuration names |
|---|---|
| Board navigation | ↑ or k → `up`, ↓ or j → `down`, ← or Shift+Tab → `previous_team`, → or Tab → `next_team`, 0–9 → `team_0` through `team_9`, Enter → `main`, Space → `details` |
| Board workflows | a or d by role → `start`, A or D → `start_auto`, f → `fleche`, F → `fleche_auto`, g → `go_ahead`, n → `not_yet`, x → `stop`, p → `pick_agent`, t → `agent`, o → `browser` |
| Board and shared controls | / → `find`, m → `more`, r → `refresh`. Board and Week share w → `week`, ! → `notices`, ? → `help`, q → `quit`. |
| Week | ← → `previous_week`, right arrow → `next_week`, Enter or r → `write_report`, o → `open_report` |
| Choices | 1–4 → `option_1` through `option_4` when shown (1–3 for Not yet). Question r → `reply`, l → `delegate`. Picker 0 → `reset_agent`. Not yet r → `note`. |
| Confirmation | y → `confirm` in Go ahead, `confirm_stop` in Stop or `acknowledge` in the auto notice |
| Editing and Find | Enter → `send` in editor or `apply_filter` in search, ↑ / ↓ → `previous_result` / `next_result` |
| Scrolling and return | ↑ or k → `scroll_up`, ↓ or j → `scroll_down` on panels and Week. PgUp / PgDn → `page_up` / `page_down`. Esc → `back` one layer. |

Explain Enter in order. A narrow list opens Details. On desktop inspect a pending question, terminal prompt, stopped session, hold or merged summary as applicable, attach to active work, otherwise start the eligible workflow with the displayed finish. Enter never accepts a picker, question option or confirmation. Esc backs out one layer, then clears a filter, then handles the auto warning. Mention the fully visible warning's final Back shortcut and the need to inspect a collapsed list.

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
| `#cli-watch` | `watch PR --role ROLE [--checks] [--max-hours N]` waits for news or a reply. Positive whole hours. Default GitHub polling 90 s, answer checks 2 s. Settle bursts for 60 s author/lander or 150 s reviewer. Replies, merge/close and completed required checks with `--checks` skip settling. |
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

Use eight paired stills, one short paired film and one universal social card. The board and decisions stay still for inspection. The film answers a different question, how a reply moves work off your list. The phone sequence advances only when asked. No GIF, animation library or imitation terminal in HTML.

All paired filenames use `<stem>-dark` and `<stem>-light` with the extension shown. Dimensions include chrome. Grid measures the terminal or the isolated dialog in cells. Pixel dimensions and ratios reflect the PNG files inspected for this release. Limits are per file, per theme, in KiB. Publish copies under `/assets/`.

| ID · stem | Source and format | Grid | Pixel dimensions · ratio | Cap | Placement and essential alt content |
|---|---|---|---|---|---|
| B · `board` | Reuse PNG | 120×36 | 2256×1436 · 564:359 | 285 | Home board from 768 px. Three PRs need you. Claude waits on web-app #95, Antigravity asks about archives and a bot update is ready. |
| Q · `question` | Reuse PNG | 64×19 panel | 1216×748 · 304:187 | 70 | Question. Antigravity recommends leaving archived items out while testing the export. Alternatives include adding an opt-in flag. |
| H · `go-ahead` | Reuse PNG | 64×19 panel | 1216×748 · 304:187 | 85 | Go ahead. The sample plan shows the full commit, review, squash into main and deployment impact above separate confirm and cancel actions. |
| P1 · `phone-list` | Reuse PNG | 42×24 | 816×924 · 68:77 | 65 | Narrow Home board and first phone step. Three cards under Needs you, #95 first, plus team counts, Find and Menu. |
| P2 · `phone-details` | Reuse PNG | 42×24 | 816×924 · 68:77 | 55 | Second phone step. Three points resolved on #95. Go ahead and Not yet are separate from Stop session. |
| P3 · `phone-not-yet` | New PNG | 42×24 | 816×924 · 68:77 | 65 | Third phone step. Claude will wait and ask again. Show the three preset notes and Write note. |
| W · `week` | Reuse PNG | 120×28 | 2256×1148 · 564:287 | 145 | Week from 768 px. Six PRs merged, nine reviews, median 4.2 working hours to merge, two stuck. |
| WN · `phone-week` | New PNG | 42×24 | 816×924 · 68:77 | 90 | Narrow Week. Same Week 51 numbers and Write report. |
| V · `answer` | New H.264 MP4 | 120×36 | 2256×1436 · 564:359 | 1536 | Optional 12-second Home walkthrough, B poster, text equivalent below. |
| OG · `og.png` | New static PNG | B detail | 1200×630 · 40:21 | 220 | Shared social image, fixed dark palette. |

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
| 9–10 | 108–119 | `1` sends the recommended answer to the demo backend. Show “Reply sent.”, All (2), API (0) and #121 moving into With agent with its one-second highlight. |
| 10–12 | 120–143 | Advance past the one-second highlight, holding the updated list through the end. The row reads “Antigravity is reviewing”. Stop here. |

Render the reply outcome at the cut. Assert #121 leaves Needs you in the refreshed snapshot. If the renderer and desired narrative disagree, keep the genuine state, investigate and reconcile the caption before release. Never patch words or counts into a frame.

When motion and JS are available provide **Watch a reply · 12 s** next to B. Always provide a native **Read walkthrough** disclosure. The transcript names the four states, exact keys, the decision to exclude archives to keep both integrations working and where #121 goes. It must stand alone without sound or playback. Link Q for a larger still. Below 768 prioritize P1 and the transcript, with **Open wide board** and a separate **Watch wide view · 12 s** link to the asset when motion is allowed. No inline shrunken player there.

With JS at ≥768 insert a native `video` only on request, in B's exact bounds. Use the resolved B poster, `controls`, `muted`, `playsinline`, `preload="none"`, accessible name and transcript association. No autoplay, automatic loop, background preload or second codec. Play directly from the gesture, retain controls if play is denied. End on the final frame with replay and **Show board** available. Stop on dismissal, hidden tab, breakpoint or theme change. Restore the matching still and require another gesture. On load/decode failure keep B and the walkthrough with a plain status message. On a change to reduced motion during playback, stop and restore the still immediately. With reduced motion, show only B or P1, transcript and Q link. Never assign a video source or run a timer in that state.

### Phone steps, theme and social card

P1 → P2 → P3 is one user-paced figure on both pages. Align **List**, **Details**, **Not yet** selectors along a 44 px rule below the frame, followed by a short caption naming the corresponding tap and result. Select List initially. Keep each frame until a new explicit choice, with a zero-duration swap. The caption for Not yet ends before sending. Keep all still steps accessible under reduced motion. Without JS show the figures and captions in order.

Use one native `picture` per placement with width/height on each art-directed source and fallback image. Use matching CSS aspect ratios across the 768 px change. Supply narrow dark, narrow light, wide dark and wide light choices where needed. In System use `prefers-color-scheme` and a light fallback. For a manual choice update the source candidates and full-size links together for the selected polarity while retaining width conditions. A stored choice must apply on both pages. Never recolor screenshots, video or OG with CSS. One visible image per placement, lazy below the opening board. On failure expose the alt text and keep the caption. The initial board description must work for either width.

**Social card.** Render OG locally in sRGB. Fill with `--page` dark. Keep significant elements at least 64 px inside the canvas boundary. Place the 40 px light mark and 44 px mono wordmark at (72,64). Below at x=72, y=156 use a 56/62 bold sans heading “Which pull requests need you?” across up to two lines. At y=320 place a 1 px horizontal rule from x=72 to x=1128, then a 1060×118 detail from B starting at (70,368). Use the source rectangle x=64, y=164, w=1152, h=128, scaled proportionally to fit, left aligned. It shows Needs you, the selected row and its wait. Preserve complete words. Place `riposte.zunh.dev` in 20 px quiet mono at x=72 with baseline y=561. End the capture above the domain text. No version burned into the image. Alt text “Riposte’s terminal board shows three pull requests waiting on you, with Claude holding the oldest.”

## 6. Progressive enhancement and interaction matrix

Build usable documents first. Only install controls after their handlers are ready. If enhancement fails halfway, leave the original links, images and complete text available. Keep each component independent. Use semantic buttons for actions and anchors for navigation. Preserve default browser zoom and text selection.

| Surface | Static HTML and CSS | Enhanced behavior |
|---|---|---|
| Shared navigation | Real links and native Menu disclosure. Everything reachable in source order. | Escape closes the open menu and restores focus to its summary. Activating a destination closes the disclosure and reveals the target. No focus trap. |
| Theme | CSS follows the system, light when no preference is known. No inert picker. | A visibly labelled native select with **System**, **Dark**, **Light**. Store only an explicit choice under `riposte.theme`. System removes it. Apply a valid stored value before paint with a tiny same-origin head script. Set root color scheme and theme, update images and site color metadata. In System listen for OS changes. On denied storage keep the selection in memory. |
| Commands | Plain selectable text with line breaks only where needed for execution. | On HTTPS expose **Copy** where clipboard writing is available, limited to install, demo, setup, safe read commands and complete file examples. Mark local writes on install and setup commands. Copy the exact code text only on direct user activation. Announce **Copied** for 2 s in a polite status region. Keep width and focus fixed. On rejection select the code and say “Copy unavailable. Select and copy the command.” Never execute code, read the clipboard or request broad permissions. |
| Install methods | Show all four in order with a short anchor index and visible method headings. Keep OS support and the default command first. | Enhance the link list to tabs. Preserve deep links on load, history traversal and fragment change. Empty fragment or `#install` selects Installer, `#installer`/`#mise`/`#manual`/`#cargo` select their respective panels, and unrelated fragments retain the current selection. Deliberate activation pushes a history entry without scrolling away from the tab row. History restoration reveals the matching panel before positioning without creating new entries. Switching method leaves the support and demo blocks unchanged. |
| Board film | Poster, full-size still link, transcript and Q link. No video download. | User starts playback as specified in section 5. Show and focus native controls, with a separate **Show board** button. Return focus to the trigger on dismissal. Under reduced motion or unsupported format, keep transcript and stills. |
| Phone steps | Three ordered figures with text. | Use the same tab behavior as install for the three equal-size frames. No URL changes here. Selection changes the visible panel and caption together. Retain the step across theme changes. No gesture or hover required. |
| Contents | Anchor links for all chapters and subheads. Browser Find and print reach every reference entry. | Filter locally and follow the current heading as specified below. Follow deep links without requiring the index to be open. |
| Search | No input or shortcut hint. All headings and text available. | Label **Search manual** above a search input with Clear. Never send queries, alter the URL or persist text. Use an ordinary list of result links. |
| Captures and errors | Meaningful alt text, captions and links. Unavailable media cannot remove a required fact. | After a theme or width change use the current source for **Open full size**. On a media error leave the written steps and restore accessible controls. |

### Focus and keyboard

Follow the [manual tab activation pattern](https://www.w3.org/WAI/ARIA/apg/patterns/tabs/). One tab stop per tablist, Left/Right wrap focus, Home/End reach first/last, Enter/Space activate. Set selected state, roving tabindex, labelled panel and control relationships. Tab continues into the active panel. Restore all panels in print. Keep a strong visible focus ring outside rounded corners without clipping. A native disclosure is controlled by its summary. Use Enter/Space to toggle, Escape to return. Preserve the normal tab sequence, with no keyboard handlers inside code samples or video controls.

Scope the `/` search shortcut to a focused Docs contents link or its summary. Open the disclosure and focus search. Make the shortcut discoverable there only when available. Elsewhere leave printable characters, browser shortcuts and Riposte commands alone. Ignore modified events, key repeats, composition and editable targets. No global interception of Find, Back or page scrolling.

### Search and current location

1. Index separate sections from the rendered headings, command syntax, field names, key names, copy and short explicit aliases. Include “agy”, “antigravity”, “sha”, “checksum”, “Windows”, “overdue”, “auto”, “Not yet” and “doctor”. Fold case and diacritics (Flèche matches fleche), preserve punctuation in flags and fields, split trimmed queries on whitespace and match all tokens within one entry. Use text content and known anchor IDs. Never interpret a query as markup or a regular expression.
2. On input, replace only the index list with results. Rank exact commands/fields before heading matches, then body matches, breaking ties in document order. Show chapter plus heading and one relevant line per result. Announce result count politely after 150 ms of quiet. Empty query restores contents. A miss shows “No matching section” and **Clear search**. Never filter the article itself.
3. Enter in search follows the first match if present. Tab reaches ordinary result links. Escape clears a nonempty search first. With an empty query Escape restores the initiating control and closes mobile contents. On activation clear the filter, close mobile contents, use a real fragment, reveal the destination and focus its heading with temporary `tabindex="-1"`. Return links restore an open index on mobile. No unexpected focus moves while typing or scrolling.
4. Use IntersectionObserver or a single frame-throttled scroll handler. Select the last heading above the sticky offset plus 24 px, using the first at the top and the last at document end. In each contents tree, mark only the most specific matching link with `aria-current="location"`, a leading `▸` and a selected background. Emphasize its parent chapter with ink and weight alone. When the current heading has no matching child link, select the chapter. Suppress changes while filtering. Scrolling never changes history, focus or the address bar. With no observer or script, deep links still work.

## 7. Cloudflare Workers Static Assets, security, SEO and performance

### Publish contract and version source

Use [Cloudflare Workers Static Assets](https://developers.cloudflare.com/workers/static-assets/) and [Workers Builds](https://developers.cloudflare.com/workers/ci-cd/builds/) configured via root `wrangler.jsonc` (`name: "riposte"`, `assets.directory: "./site/dist"`, `html_handling: "auto-trailing-slash"`, `not_found_handling: "404-page"`, `workers_dev: false`, `preview_urls: true`, `previews: {}`, and `routes` binding `riposte.zunh.dev` as a custom domain). Set production branch `main`, repository root working directory, build command `node site/build.mjs`, preview command `npx -y wrangler@4 preview`, and `NODE_VERSION` to the repository's pinned Node 24 version. Use `npx -y wrangler@4 versions upload` as the ongoing deploy command after initial publish (keeping preview builds enabled) so a version bump merged to `main` before tagging stages a production version without publishing broken download links to `riposte.zunh.dev` until promoted. No platform-specific media generation during deploy. Produce media locally and check in the new source assets. Use build inputs from `site/`, `docs/assets/`, the workspace manifest, installer and any other referenced source. Never upload the repository root or the source templates. Serve HTTPS on `riposte.zunh.dev` and use its canonical origin everywhere.

- Read exactly one `version` from `[workspace.package]` in [Cargo.toml](../Cargo.toml). For this build that gives `0.4.2`, with `tag = v0.4.2` derived once. Read `rust-version` for the Cargo prerequisite. Validate the release or release-candidate format accepted by [bump-version.sh](../scripts/bump-version.sh). Fail the build on missing, duplicate or invalid input or a mismatch with the default `RIPOSTE_VERSION` in [install.sh](../scripts/install.sh).
- The existing bump script already updates both sources. Use this as the sync hook. Generate version labels, binary output, release and source URLs, download and checksum paths, raw installer, Cargo tag and metadata from those two derived values. No copied version constant in templates, JS, images or environment. Future release review still checks targets, features and dependencies. Keep the previous published site live until the release workflow finishes delivering the tag, three archives, `checksums.txt`, and pinned installer; only then trigger production deployment of the reviewed commit and verify the live URLs.
- Clean only the generated directory, emit deterministic UTF-8 output and verify the site with the network disabled. Reject unresolved variables, duplicate IDs, missing local targets, unmatched media pairs or unapproved hosts. Do not fetch a “latest” version or render external text at runtime. Use [Workers Static Assets routing](https://developers.cloudflare.com/workers/static-assets/routing/) (`auto-trailing-slash` and `404-page`) with top-level `404.html`. Check `/docs/index.html` resolves to `/docs/`. Use root-relative assets even on nested error URLs. Keep default revalidation for unversioned assets and HTML. No long-lived immutable cache on changing filenames.

### Response headers

Emit this literal [Workers Static Assets headers file](https://developers.cloudflare.com/workers/static-assets/headers/) in the publish root. Keep the [content security policy](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy) on one line. The header applies to the site, including direct entry to the manual. The CSP permits only local scripts, styles, images and film. All behavior uses local external files and class or attribute changes. No inline script, inline style, eval, analytics beacon, form submission, third-party embed or background API call.

```text
/*
  Content-Security-Policy: default-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; connect-src 'none'; font-src 'none'; worker-src 'none'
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
| `/` | “Riposte — GitHub pull requests in your terminal”. Describe triage, agent handoff, commit checks and offline demo. |
| `/docs/` | “Riposte manual — Install, configure and use the CLI”. Mention macOS and Linux, workflows, keymap, configuration and troubleshooting. |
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
| CSS and JS, compressed | Shared CSS 14 KiB. All scripts combined 14 KiB on Docs, 9 KiB on Home, early theme script within 1 KiB. |
| Initial critical resources | Home wide ≤330 KiB, narrow ≤120 KiB. Docs ≤85 KiB. Include the first board image on Home. Exclude below-fold lazy candidates and user-requested media. |
| Complete scroll | Home ≤900 KiB, Docs ≤300 KiB per system theme before playback. No duplicate variant downloads on the default path. No video bytes until requested. |
| Experience | Median of three cold mobile lab runs at 1.6 Mbps, 150 ms RTT and 4× CPU slowdown. LCP ≤2.5 s, CLS ≤0.1 and main-thread blocking ≤150 ms. Local interactions and search rendering within 100 ms before the optional announcement delay. |

Discover the opening board directly in HTML, eager with high fetch priority. Do not preload both theme variants. Lazy-load lower figures with async decode. Defer all scripts except the theme choice. Avoid JS layout reconstruction and measure at ordinary text size and 200% zoom. Do not collect field telemetry to measure these budgets.

## 8. Acceptance and review checklist

Use two reviews. First verify the design against the tag and actual frames. Then test the built output from a clean checkout and a preview deployment. Record the route, viewport, theme, input mode, expected result and observed result for each discrepancy. Keep design decisions, build evidence and untested host behavior distinct.

### Design and copy

- [ ] The Home visitor can answer what Riposte does, who acts next, who can write to GitHub and how to try it without credentials. A returning visitor can reach a setting, key or command by a stable Docs link.
- [ ] Check Home and Docs independently for macOS Apple Silicon ARM64, Linux x86_64 and ARM64 glibc, source prerequisites, Windows status with #36, three methods, verification stop condition, PATH, offline demo, `git`, signed-in `gh`, four optional agent binaries and optional Rex.
- [ ] Compare one-liner, manual filenames, checksum link, verification commands, extracted filename and Cargo command byte-for-byte with the tagged README and installer. Verify SHA-256 language applies to the archive and atomic replacement to the script installation.
- [ ] Compare the four providers, three roles, `/riposte`, lowercase/uppercase, Enter, `--auto`, ask, stop, stale plan and deferral against the shipped skills. The illustrated combined demo plan never teaches self-approval. Enter never confirms. `riposte go` opens a session.
- [ ] Cross-check all configuration fields and 57 binding names against the parser, including retained defaults and focus conflicts. Compare 18 user and skill commands, nested forms, global options and exit codes against `--help`. Verify demo JSON examples and test key sequences offline.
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
- [ ] Exercise a release bump in a disposable copy. Verify every generated release string follows the manifest, a mismatched installer fails the build, ongoing `main` builds stage versions without auto-promoting (`npx -y wrangler@4 versions upload`), and production promotion happens only after verifying the tag, three archives, `checksums.txt`, and pinned installer.
- [ ] Check the actual hosted response on both routes and a nested unknown path for status, headers, MIME types and clean URLs. Confirm no CSP errors, host-injected script, outside resource, third-party cookie, telemetry, speculative video or broken link. Measure initial and complete weights, LCP, CLS and input latency.
- [ ] Run `mise run check` including `typos`, `markdownlint-cli2` and offline `lychee` with fragments. Run `mise run audit` if dependencies, `mise.toml` or GitHub workflows change. Record separate site build and browser results alongside repository checks.
