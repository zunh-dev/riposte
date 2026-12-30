# Terminal design

At a glance, read **how many need me** in the header, **what is waiting** under the selected title, then **what I can do** beside it. Keep those three anchors still as data changes. The longest wait leads. Reserve yellow for Needs you. Give every fact words, including provider, overdue status and the consequence of a decision.

This is the visual reference for #13–#15 and #17–#18. [Product](product.md) owns the rules, [configuration](configuration.md) the settings, and [architecture](architecture.md) the runtime boundaries. See [Desktop Inbox](gui-design.md) for the native window, commands and embedded terminal. The next design review, #22, uses real daily workflows.

[Frames](#reference-frames) · [Decisions](#decisions-and-tools) · [Week](#week) · [Edge states](#empty-blocked-and-offline) · [Geometry](#layout-geometry) · [Theme](#theme-and-contrast) · [Input](#focus-and-input) · [Copy](#words-and-symbols) · [Data](#backend-handoff) · [Snapshots](#golden-snapshots)

## Reference frames

Dimensions are **columns × rows** including the visible rails. Read in terminal cells with ambiguous characters narrow. Each block is a separate fixture. On the board, the heavy underline locates the active team, the triangle locates the PR, and the two aligned lines distinguish title from status. Details show readiness for the selected PR only.

### Dashboard · wide · 120×36

```text
╭─ 🤺 Riposte    All (4)    WEB 🔔4    API (0)    KIT (0) ───────────────────────────────────────────────── Up to date ╮
├───────────────────────────━━━━━━━──────────────────────────────┬─────────────────────────────────────────────────────┤
│ 🔔 Needs you  4 ────────────────────────────────────────────── │ Keep filters after reload                           │
│   web-app    #253   WEB-311 Mark months held      Overdue · 9h │ acme/web-app#99 · 3f9c2ab · by you                  │
│   by you            Claude asks to merge                       │ Next · Grok · default · author · hold               │
│                                                                │                                                     │
│   api        #98    WEB-315 Export history                  2h │ Readiness ───────────────────────────────────────── │
│   by @Mina          Needs your review                          │ ✓ Required checks passing                           │
│                                                                │ ○ No approvals yet                                  │
│   web-app    #174   Restore focus after save               51m │ ○ Pending reviews (2)  Aiko, team WEB               │
│   by @Jonas         Review changes · Your 2 threads resolved   │ ✓ 3 threads resolved                                │
│                                                                │                                                     │
│   api        #370   Update packages to 4.2.1               30m │ History ─────────────────────────────────────────── │
│   by bot            Package update ready                       │ 14:39   👀 Asked Aiko to review                     │
│                                                                │ 14:37   👀 Asked team WEB to review                 │
│ 🤖 Delegated  2 ────────────────────────────────────────────── │ 14:22   🔧 You pushed 3f9c2ab                       │
│   web-app    #95    Keep the date picker open              21m │ 14:10   👀 Jonas reviewed                           │
│   by you            2 open threads                Codex fixing │                                                     │
│                                                                │ d Defend     D Defend · auto                        │
│   api        #121   Retry webhook                          16m │ p Pick agent     o Open browser                     │
│   by you            Waiting for Aiko             Grok watching │                                                     │
│                                                                │                                                     │
│ ⏳ Waiting  3 ──────────────────────────────────────────────── │                                                     │
│   api        #118   Preserve time zones                     2h │                                                     │
│   by @Mina          You have 2 open threads                    │                                                     │
│                                                                │                                                     │
│▏▸ web-app    #99    Keep filters after reload              45m │                                                     │
│▏  by you            Waiting for 2 reviews · 3 threads resolved │                                                     │
│                                                                │                                                     │
│   api        #119   Parse empty dates                      15m │                                                     │
│   by @Aiko          You approved · Waiting for Aiko to merge   │                                                     │
│                                                                │                                                     │
│ 🎉 Done today  1 ───────────────────────────────────────────── │                                                     │
│   api        #115   Export dates       by @Mina   Merged 13:10 │                                                     │
├────────────────────────────────────────────────────────────────┴─────────────────────────────────────────────────────┤
╰ ↑↓ Move    ←→ Team    Space Details    / Find    w Week    r Refresh    ? Help    q Quit                             ╯
```

### Dashboard · medium · 80×28

```text
╭─ 🤺 Riposte    All (3)    WEB 🔔3    API (0)    KIT (0) ───────── Up to date ╮
├───────────────────────────━━━━━━━────────────────────────────────────────────┤
│ 🔔 Needs you  3 ──────────────────────────────────────────────────────────── │
│   web-app      #253   WEB-311 Mark months held                  Overdue · 9h │
│   by you              Merge conflicts · Checks failed                        │
│▏▸ api          #98    WEB-315 Export history                             58m │
│▏  by @Mina            Review changes · Your 2 threads resolved               │
│   api          #118   Preserve time zones                                27m │
│   by @Aiko            Claude asks — Include archived exports?                │
│ 🤖 Delegated  2 ──────────────────────────────────────────────────────────── │
│   web-app      #95    Keep the date picker open                          21m │
│   by you              Checks failed · 2 open threads            Codex fixing │
│   api          #121   Retry webhook                                      16m │
│   by you              Waiting for Aiko                         Grok watching │
├─ Details ──────────────────────────────────────────────────────────── List ↓ ┤
│ WEB-315 Export history                      acme/api#98 · 27fb3a1 · by @Mina │
│ Next · Codex · repo · reviewer · hold                                        │
│                                                                              │
│ ✓ Checks passing   ○ No approvals yet   ✓ 2 threads resolved (2 yours)       │
│ ○ Pending reviews (1)  You                                                   │
│                                                                              │
│ 14:39  👀 Asked you to review         14:22  🔧 Mina pushed 27fb3a1          │
│                                                                              │
│ a Attack  A Attack · auto  p Pick agent  o Open browser                      │
│                                                                              │
│                                                                              │
├──────────────────────────────────────────────────────────────────────────────┤
╰ ↑↓ Move  ←→ Team  Space Details  / Find  w Week  r Refresh  ? Help  q Quit   ╯
```

### Phone · list · 42×24

Scrolled one card into a four-item group. Its label stays visible. Identity and age live inside the card's top border so title and blocker-first status keep full card width (overflowing agent activity drops into the bottom border).

```text
╭─ 🤺 Riposte ─────────────── Up to date ╮
│ All (4)  WEB 🔔4  API (0)  KIT (0)     │
├──────────━━━━━━━───────────────────────┤
│ 🔔 Needs you  4 ────────────────────── │
╭─ api#370 by bot ────────────────── 30m ╮
│   Update packages to 4.2.1             │
│   Package update ready                 │
╰────────────────────────────────────────╯
│                                        │
│ 🤖 Delegated  2 ────────────────────── │
╭─ web-app#95 by you ─────────────── 21m ╮
│▏▸ Keep the date picker open            │
│▏  2 open threads          Codex fixing │
╰────────────────────────────────────────╯
│                                        │
╭─ api#121 by you ────────────────── 16m ╮
│   Retry webhook                        │
│   Waiting for Aiko       Grok watching │
╰────────────────────────────────────────╯
│                                        │
│                                        │
├────────────────────────────────────────┤
│  ▲ more     Find      Menu     ▼ more  │
╰────────────────────────────────────────╯
```

### Phone · PR details · 42×24

History opens the scrollable timeline. Pending reviews always occupy a full-width line wrapping cleanly at commas with a two-cell hanging indent. Overflowing canonical slugs middle-ellipsize the repository in the header (preserving `#number` and SHA) and wrap the full split-styled identity into the scrollable body. The browser and session actions keep Stop four button positions away from Go ahead.

```text
╭─ acme/web-app#95 ───────────── 3f9c2ab ╮
│ ← Back                         History │
├────────────────────────────────────────┤
│ ▸ WEB-311 Mark months held             │
│ Claude · author · hold · by you        │
│ ✓ Checks passing   ✓ Approved by Mina  │
│ ✓ Clean           ✓ 3 threads resolved │
│ Squash into main · Deploys web-app af… │
│                                        │
╭────────────────────────────────────────╮
│                Go ahead                │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│                Not yet                 │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│               Open agent               │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│              Open browser              │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│              Stop session              │
╰────────────────────────────────────────╯
```

## Decisions and tools

Desktop panels below are measured at their own bounds on the 80×28 canvas. The surrounding board stays in place. Text fields show a sample value and the insertion point `▏` in editing mode. While editing, choice and action hints behind the field are inert.

### Question · desktop · 64×17

```text
╭─ 🙋 Antigravity asks · acme/api#121 ─────────────────────────╮
│ Include archives?                                            │
│                                                              │
│ Mina expects archived items. Two integrations depend on      │
│ the current export format.                                   │
│                                                              │
│ 1  Leave them out (recommended)                              │
│    Keeps both integrations working.                          │
│ 2  Include them                                              │
│    Matches Mina’s request.                                   │
├──────────────────────────────────────────────────────────────┤
│ r Write reply                  l Let Antigravity decide      │
│ Reply   Keep the default and add a flag.▏                    │
│ Enter Send                     Esc Back                      │
├──────────────────────────────────────────────────────────────┤
│ Antigravity is testing the export.                           │
╰──────────────────────────────────────────────────────────────╯
```

### Question · phone · 42×24

Tap Write reply for the editor below. The question stays open behind it.

```text
╭─ 🙋 Antigravity asks ──────────────────╮
│ ← Back                    acme/api#121 │
├────────────────────────────────────────┤
│ Include archives?                      │
│                                        │
│ Mina expects archived items. Two       │
│ integrations depend on the current     │
│ export format.                         │
│                                        │
╭────────────────────────────────────────╮
│      Leave them out (recommended)      │
╰────────────────────────────────────────╯
│    Keeps both integrations working.    │
╭────────────────────────────────────────╮
│              Include them              │
╰────────────────────────────────────────╯
│        Matches Mina’s request.         │
╭────────────────────────────────────────╮
│              Write reply               │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│         Let Antigravity decide         │
╰────────────────────────────────────────╯
│ Antigravity is testing the export.     │
```

### Custom reply · phone · 42×24

```text
╭─ Write reply ──────────────────────────╮
│ ← Back                    acme/api#121 │
├────────────────────────────────────────┤
│ Include archives?                      │
│                                        │
│ Your reply                             │
├────────────────────────────────────────┤
│ Keep the default and add a flag.▏      │
│                                        │
│                                        │
│                                        │
│                                        │
│                                        │
│                                        │
│                                        │
├────────────────────────────────────────┤
│ Antigravity is testing the export.     │
│                                        │
╭────────────────────────────────────────╮
│                  Send                  │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│                 Cancel                 │
╰────────────────────────────────────────╯
```

### Go ahead · merge · 64×12

```text
╭─ Confirm merge · acme/web-app#95 ────────────────────────────╮
│ Agent     Claude                                             │
│ Action    Squash into main                                   │
│ Commit    3f9c2ab49786adc0a21b56c0a556ea2193eb5d10           │
│ Checks    ✓ Required checks passing                          │
│ Reviews   ✓ Approved by Mina                                 │
│ Impact    Deploys web-app after merge                        │
├──────────────────────────────────────────────────────────────┤
│ Only Claude will act on this commit.                         │
│                                                              │
│ [ y Confirm go ahead ]                  [ Esc Cancel ]       │
╰──────────────────────────────────────────────────────────────╯
```

### Go ahead · approval · 64×15

```text
╭─ Confirm approval · acme/api#118 ────────────────────────────╮
│ Agent     Codex                                              │
│ Action    Approve as you                                     │
│ Commit    3f9c2ab49786adc0a21b56c0a556ea2193eb5d10           │
│ Checks    ✓ Required checks passing                          │
│ Reviews   No approvals yet                                   │
│ Impact    Posts your review without merging                  │
├──────────────────────────────────────────────────────────────┤
│ Review to post                                               │
│ Retries are bounded. The timeout tests pass.                 │
├──────────────────────────────────────────────────────────────┤
│ Only Codex will act on this commit.                          │
│                                                              │
│ [ y Confirm go ahead ]                  [ Esc Cancel ]       │
╰──────────────────────────────────────────────────────────────╯
```

### Go ahead · flèche · 64×15

```text
╭─ Confirm approval and merge · acme/design-kit#64 ────────────╮
│ Agent     Grok                                               │
│ Action    Approve as you and squash into main                │
│ Commit    3f9c2ab49786adc0a21b56c0a556ea2193eb5d10           │
│ Checks    ✓ Required checks passing                          │
│ Reviews   No approvals yet                                   │
│ Impact    Updates tokens to 4.2.1                            │
├──────────────────────────────────────────────────────────────┤
│ Review to post                                               │
│ Checked the release notes and the lockfile.                  │
├──────────────────────────────────────────────────────────────┤
│ Only Grok will act on this commit.                           │
│                                                              │
│ [ y Confirm go ahead ]                  [ Esc Cancel ]       │
╰──────────────────────────────────────────────────────────────╯
```

### Go ahead · stale commit · 64×14

```text
╭─ Merge blocked · acme/web-app#95 ────────────────────────────╮
│ Agent     Claude                                             │
│ Action    Squash into main                                   │
│ Commit    3f9c2ab49786adc0a21b56c0a556ea2193eb5d10           │
│ Checks    ✓ Required checks passing                          │
│ Reviews   ✓ Approved by Mina                                 │
│ Impact    Deploys web-app after merge                        │
├──────────────────────────────────────────────────────────────┤
│ New commit. Nothing sent.                                    │
│ Latest    628df8714c30bd291a2b315ddbe87dd5a2a3b841           │
│ Evidence above applies only to the old commit.               │
│                                                              │
│ [ Esc Close ]                                                │
╰──────────────────────────────────────────────────────────────╯
```

### Go ahead · phone · 42×24

At 42 columns the full 40-digit hash fits exactly between the rails. At 38 it continues on the next line.

```text
╭─ Confirm merge ────────────────────────╮
│ ← Back                 acme/web-app#95 │
├────────────────────────────────────────┤
│ Claude · Squash into main              │
│ Deploys web-app after merge            │
│                                        │
│ Commit                                 │
│3f9c2ab49786adc0a21b56c0a556ea2193eb5d10│
│                                        │
│ ✓ Required checks passing              │
│ ✓ Approved by Mina                     │
│                                        │
│ Only Claude will act on this commit.   │
│                                        │
│                                        │
│                                        │
│                                        │
│                                        │
╭────────────────────────────────────────╮
│            Confirm go ahead            │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│                 Cancel                 │
╰────────────────────────────────────────╯
```

### Not yet · 64×11

```text
╭─ Not yet · Claude · acme/web-app#95 ─────────────────────────╮
│ Claude will wait and ask again.                              │
│                                                              │
│ 1  Wait for me                                               │
│ 2  After the release                                         │
│ 3  I want to look first                                      │
├──────────────────────────────────────────────────────────────┤
│ r Write note                                                 │
│ Note    Wait for the release on Thursday.▏                   │
│ Enter Send                              Esc Back             │
╰──────────────────────────────────────────────────────────────╯
```

### Agent picker · 64×11

```text
╭─ Pick agent · acme/api#118 ──────────────────────────────────╮
│ Next launch     Codex · repo acme/api                        │
│ Fallback        Antigravity · team API → Claude · default    │
├──────────────────────────────────────────────────────────────┤
│   1  Claude          ✓ Ready                                 │
│   2  Antigravity     ○ Sign in                               │
│ ▸ 3  Codex           ✓ Ready                                 │
│   4  Grok            ○ Missing grok                          │
├──────────────────────────────────────────────────────────────┤
│ 0 Use configured agent                  Esc Cancel           │
╰──────────────────────────────────────────────────────────────╯
```

### Active filter · 64×9

```text
╭─ Find · All ─────────────────────────────────────────────────╮
│ / api  fix▏                                        1 match   │
├──────────────────────────────────────────────────────────────┤
│ 🤖 Delegated  1 ──────────────────────────────────────────── │
│▏▸ api        #118   API-402 Retry webhook                15m │
│▏  by @Aiko          Review changes          Codex rechecking │
├──────────────────────────────────────────────────────────────┤
│ ↑↓ Move         Enter Apply         Clear           Esc Back │
╰──────────────────────────────────────────────────────────────╯
```

### Keybinding help · 64×16

```text
╭─ Help · board ───────────────────────────────────────────────╮
│ ↑↓ or k j  Move                 ←→ or Tab  Team              │
│ 0          All                  1–9        Jump to team      │
│ Enter      Main action          Space      Details           │
│ /          Find                 m          Done today        │
│ PgUp/PgDn  Scroll details       r          Refresh           │
├──────────────────────────────────────────────────────────────┤
│ a / A      Attack               d / D      Defend            │
│ f / F      Flèche               p          Pick agent        │
│ Hold asks before approval or merge. Auto skips that step.    │
│ g          Go ahead             n          Not yet           │
│ t          Open agent           x          Stop session      │
│ o          Open browser         w          Week              │
├──────────────────────────────────────────────────────────────┤
│ q          Quit                 Esc        Back              │
╰──────────────────────────────────────────────────────────────╯
```

### Stop confirmation · 64×6

```text
╭─ Stop session · acme/api#118 ────────────────────────────────╮
│ Stop Codex on API-402 Retry webhook?                         │
│ The PR stays open. Codex will stop checking fixes.           │
│                                                              │
│ [ y Confirm stop ]                       [ Esc Cancel ]      │
╰──────────────────────────────────────────────────────────────╯
```

## Week

### Week · wide · 120×36

```text
╭─ 🤺 Riposte   Week 51   14–20 Dec 2026 ───────────────────────────────── 3 need you    ← Older   Newer →    Esc Back ╮
├────────────────────────────────────────────────────────────────┬─────────────────────────────────────────────────────┤
│ Your PRs ───────────────────────────────────────────────────── │ Your reviews ────────────────────────────────────── │
│                                                                │                                                     │
│   Merged                   6     ▂▄▃▅▃█▄▆                      │   Given            9     ▃▄▃█▃▆▄▇                   │
│   WEB 3   API 2   KIT 1                                        │   Response      1.4h     ▄▅▃█▄▃▂▁  faster           │
│                                                                │                                                     │
│   Time to merge         4.2h     ▅▆▄█▃▅▃▂  faster              │                                                     │
│   First human review    1.1h     ▃▄█▃▂▃▂▂  steady              │ Agents’ share ───────────────────────────────────── │
│   Rounds                 1.5     ▄▃█▃▃▂▂▂  steady              │                                                     │
│                                                                │   Rounds        14/18   78%                         │
│   Medians in working hours                                     │   PRs             5/6   83%                         │
│                                                                │   Questions asked   2                               │
│ 🧊 Stuck  2 ────────────────────────────────────────────────── │                                                     │
│                                                                │   Agent           Rounds     PRs                    │
│   API-390 Backfill ledger                              6d      │   Claude               6       2                    │
│   Waiting for Jonas to review                                  │   Antigravity          4       1                    │
│                                                                │   Codex                3       1                    │
│   WEB-303 Search filters                               4d      │   Grok                 1       1                    │
│   Checks running                                               │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
│                                                                │                                                     │
├────────────────────────────────────────────────────────────────┴─────────────────────────────────────────────────────┤
│ Report   No draft yet           [ r Write report ]    Claude · local only                                            │
│ Shipped      Reviewed      Stuck      Next                                                                           │
│                                                                                                                      │
├──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────┤
╰ ←→ Change week        Enter Write report        w Back        ? Help                                                 ╯
```

### Week · phone · 42×24

```text
╭─ Week 51 · 14–20 Dec ────── 3 need you ╮
│ ← Back        Older             Newer  │
├────────────────────────────────────────┤
│ Your PRs       WEB 3   API 2   KIT 1   │
│ Merged          6  ▂▄▃▅▃█▄▆            │
│ To merge     4.2h  ▅▆▄█▃▅▃▂  faster    │
│ First review 1.1h  ▃▄█▃▂▃▂▂  steady    │
│ Rounds        1.5  ▄▃█▃▃▂▂▂  steady    │
│                                        │
│ Your reviews    9  ▃▄▃█▃▆▄▇            │
│ Response     1.4h  ▄▅▃█▄▃▂▁  faster    │
│                                        │
│ Agents’ share · 14/18 rounds · 5/6 PRs │
│ Claude 6 rounds       Antigravity 4    │
│ Codex 3               Grok 1           │
│ 2 agent questions                      │
│                                        │
│ 🧊 Stuck                               │
│ API-390   6d   Waiting for Jonas       │
│ WEB-303   4d   Checks running          │
│ Report · No draft yet                  │
╭────────────────────────────────────────╮
│              Write report              │
╰────────────────────────────────────────╯
```

Read oldest to newest, eight fixed cells per series. For nonnegative samples use index `round(7 × value / max)` into `▁▂▃▄▅▆▇█` (ties up, all-zero uses index zero). Reserve `·` for missing. Pair charts with the latest number or a dash and the [trend words](product.md#counting-rules) when available. Only improvements get Good. Keep provider rows in picker order. Count distinct PRs for the total, even if a PR has had multiple agents.

Show cached numbers during backfill and the first-run estimate above them when empty. The reminder clears on visiting Week or writing a report. A saved report adds Open report after Write report. Show the saved filename, any claims needing review or facts-only fallback. Follow the [local report rules](product.md#weekly-report-draft).

## Empty, blocked and offline

These are measured replacement regions, shown separately so each can be tested over a populated board. Notices keep the last good rows and replace no decision controls. The last example is the entire terminal.

### Empty attention · 42×3

Continue with the remaining groups below.

```text
╭─ 🔔 Needs you  0 ──────────────────────╮
│ You're all caught up.                  │
╰────────────────────────────────────────╯
```

### No PRs · 42×3

With no open PRs, keep any Done today rows. A failed initial load gets the connection error instead.

```text
╭─ All 🔔0 ──────────────────────────────╮
│ No open pull requests.                 │
╰────────────────────────────────────────╯
```

### Offline notice · 42×3

```text
╭─ Offline since 14:02 ──────────────────╮
│ Showing saved PRs. Refresh to retry.   │
╰────────────────────────────────────────╯
```

### Signed out · 42×3

```text
╭─ Signed out ───────────────────────────╮
│ Run gh auth login, then refresh.       │
╰────────────────────────────────────────╯
```

### Missing folder · 42×4

```text
╭─ No folder for acme/api ───────────────╮
│ Add a [[repo]] entry or run            │
│ riposte setup. The PR stays here.      │
╰────────────────────────────────────────╯
```

### Missing binary · 42×4

```text
╭─ Codex unavailable ────────────────────╮
│ Codex needs codex on PATH.             │
│ Install it or pick another agent.      │
╰────────────────────────────────────────╯
```

### Pinned auto warning · 42×6

Expanded notice. The first three rows stay pinned on the board until acknowledged.

```text
╭─ Needs you · Auto enabled for API ─────╮
│ No prompt to approve or merge.         │
╰────────────────────────────────────────╯
╭────────────────────────────────────────╮
│              Acknowledge               │
╰────────────────────────────────────────╯
```

### Too small · 36×14

```text
╭──────────────────────────────────╮
│                                  │
│                                  │
│                                  │
│                                  │
│                                  │
│        Resize to 38 × 16.        │
│                                  │
│                                  │
│                                  │
│                                  │
│                                  │
│                                  │
╰──────────────────────────────────╯
```

## Layout geometry

Use zero-based coordinates and [Ratatui constraints](https://docs.rs/ratatui/latest/ratatui/layout/enum.Constraint.html). Let `W,H` be the terminal size. `L(n)` means `Length(n)`, `M(n)` means `Min(n)`, and `P(n,s)` means `Percentage(n)` of `s` resolved to `floor(n × s / 100)` using widened integer arithmetic. Resolve percentage lengths before splitting to keep rounding out of the divider. Allocate the last flexible region all remaining space. No margins outside the frame.

First reserve `L(B)` at the very top for notices. On desktop use one line per notice, up to two, with the auto warning first. On phone use a single three-row band, highest priority first (auto, config error, auth, offline, report). Append a count and open the remaining notices from that band. If a single line overflows, show scope count and open the complete notice on activation. Let `h = H - B`. All splits below are inside that remainder. Warnings persist above overlays.

| Condition, tested in order | Vertical split | Body and boundaries |
|---|---|---|
| `W < 38` or `H < 16` | Whole terminal | Center the resize request in the remaining cells, clip safely down to zero. Retain the warning as a line if needed. Suspend actions and keep the prior stack until resize |
| Wide, `W >= 110` | Header `L(2)`, body `M(10)`, footer `L(2)` | Side rails `L(1)` each. Split inner width `s = W - 2` horizontally as `[L(P(55,s)), L(1), M(47)]` for list, divider, details. At 120×36 the list is 64×32, divider x=65, details 53×32 |
| Medium, `70 <= W <= 109` | Same header and footer. Body height `b = h - 4` | Between rails stack `[L(P(55,b-1)), L(1), M(4)]`. At 80×28 list y=2…13, divider y=14, details y=15…25. Both panes have 78 inner cells |
| Narrow, `38 <= W <= 69` | List `[L(3), M(7), L(3)]` for tabs, cards, navigation. Other views `[L(3), M(10)]` | One surface at a time. At 42×24 the list has 18 rows, details or a sheet has 21. Use the entire width for cards and buttons. Inset prose two cells per edge except full hashes (one) |

- **Header and footer.** Keep tab order, counts and freshness. Counts show Needs you before filtering. On the active tab the bell replaces the parentheses when emoji are enabled, including at zero. Below two teams show only the total. If cramped, remove brand, then move freshness into a notice, then window around the selected tab with previous/next controls. Preserve count before shortening a long label. Underline exactly the active label width. A desktop footer has a rule and one row of complete, valid hints. Use the wide frame’s order, with four spaces between hints on wide and two on medium. On medium omit decision shortcuts already visible in Details. If the row overflows, remove whole hints from the end, preserving Help.
- **Scrolling.** Keep each pane's scroll independent. Reserve the top list row for a continuing group heading. Move a heading to the next page with its first PR if they cannot both fit. Keep selection in view on movement. At full height use one empty row after each open desktop PR when all fit, otherwise remove all gaps. On phone retain gaps. Move whole cards and buttons to the next page if necessary. Only split an oversized card, with continuation edges and all lines reachable. For an overflowing phone sheet reserve both paging zones in the three-row header. Keep the zones fixed while scrolling, disabling a direction at its limit. Use `Back  Older  Newer  ▲ more  ▼ more` in Week, `Back  History  ▲ more  ▼ more` in Details and `Back  ▲ more  ▼ more` elsewhere. Move displaced metadata into the body. The report button stays in its own band. Align a page boundary before a button so repeated paging always advances to a complete target.
- **Details.** Inset one inside each rail. Order title, identity/head, provider and role, readiness, decision, history, secondary actions. When a reviewer is waiting for the author to merge a green PR, show `Ready to merge · Awaiting author` above the checks, including during agent activity. For the viewer's own review use `You approved`, `You approved earlier` or `You requested changes` as appropriate. Medium packs adjacent readiness and event fields into lines and puts actions together. Narrow puts history behind History, with the full title and readiness first, then Go ahead, Not yet, Open agent, Open browser and Stop session. At 42×24 in the reference these buttons occupy rows 9–11, 12–14, 15–17, 18–20 and 21–23. No sticky Stop or automatic scroll to a decision.
- **Panels.** Desktop width `L(64)`, height `L(min(content_rows + 2, h - 2))`, centered with odd spare cells right/below. Clear only its rectangle. Use a one-cell frame and one more cell of horizontal padding. A picker anchors below its trigger when it fits, otherwise above, clamped horizontally to one cell inside the terminal. If neither fits, center it. Search uses the same panel geometry. For overflow keep heading and bottom rule, scroll the interior `M(1)` including actions. On phone each panel replaces the active surface. Back stays in the three-row header. Put controls below the content and bottom-align Send/Cancel and confirmation pairs when space remains.
- **Week.** Desktop uses `[L(2), M(6), L(4), L(2)]` for header, metrics, report and footer. At 16 rows with two notices, metrics get six rows. Wide splits metrics horizontally as on the board and scrolls both columns together. Medium stacks the columns in one scrolling body. Narrow uses `[L(3), M(7), L(3)]` for the sheet header, scrolling metrics and report action. Move the report status and any second action into the scroll body.
- **Drawing.** Use `╭╮╰╯` on outer corners, cards, phone buttons and floating panels. Join single rules `─│` with `├┤┬┴`. Use `━` only for the active tab. Desktop groups use a trailing rule, no individual PR boxes. Bracket desktop decision buttons. Color only the primary border. `▸` marks selection, `▲ ▼` page, `…` ends a shortened title. No shadows or font-specific symbols.

### Row budget and shedding

Let `C` be desktop list width between rails (or Find interior `C = 62`) and `P = C - 4` be usable content width after the three-cell cursor prefix and one-cell trailing pad. Desktop rows use a **repository-first** fixed-column layout so titles and statuses anchor at inner column `R + 11` across every open PR, `Done today`, and Find preview:

| Inner width `C` | Repo column `R` | Line 1 | Line 2 |
|---|---:|---|---|
| 59–69 (Min Wide, Wide 120, Desktop Find) | 10 | `[cursor 3][repo R] [#num 5]  [title … age] [1]` | `[prefix 3][byline R+6]  [status … activity] [1]` |
| 70–85 (Medium 80) | 12 | Same fixed anchors (`D = P - R - 8`) | Same fixed anchors |
| 86–99 (Wide 160) | 16 | Same fixed anchors | Same fixed anchors |
| 100+ (Wide 200+) | 20 | Same fixed anchors | Same fixed anchors |

Repository names render in **bold `Text`**; long repository names middle-ellipsize (`ceil((B - 1) × 0.6)` leading cells + `…` + trailing cells) to preserve distinguishing suffixes, and cross-owner repo-name collisions switch to `owner/repo`. Every PR `#number` receives equal **bold** emphasis: **`Yours` + bold** (`BOLD + UNDERLINED` in `NO_COLOR`) for authored PRs and **`Others` + bold** (`BOLD` in `NO_COLOR`) for teammate and bot PRs. Ownership is always explicit in the byline (`by you`, `by @Mina`, `by bot`) so roles remain unmistakable with colors and emoji off. Details split-styles `owner/` (`Quiet`), `repo` (`Text + BOLD`), `#number` (role + `BOLD`), `· sha ·` (`Quiet`), and byline, preserving individual styles inside verified `OSC 8` hyperlinks.

Line 2 shows **one blocker-first explanation** (one primary clause, at most one secondary clause, plus concise right-aligned `Delegated` activity: provider and verb, e.g. `Claude watching` or `Codex fixing`). Agent interruptions (`stopped`, permission, sign-in, question, hold) own the entire line with no readiness filler. Unconfirmed activity appends mandatory `· {Agent} activity unknown`. Shedding order when line 2 exceeds `D`: drop optional resolved-thread context → compact wording → phone bottom-border agent activity → borrow unused space right of desktop byline (keeping 2-cell gap) → drop non-urgent secondary → wrap mandatory remainder onto a continuation line aligned at `R + 11`. Never ellipsize status meaning or split graphemes/PR numbers.

`Done today` rows share the same desktop repository, `#number`, and title anchors, allocating `clamp(D - 38, 9, 14)` cells for the byline followed by local `Merged HH:MM`. On narrow/phone (`38 <= W <= 69`), `{repo}#{number} by {author} … {age}` (or `Merged HH:MM`) moves into the card's top border (`╭─ web-app#95 by you ── 21m ╮`), giving title and status full card width (`4` rows open, `3` rows merged) and placing overflowing agent activity at the right of the bottom border (`╰──────────────── Codex fixing ──╯`). Plain `riposte list` aligns full canonical slugs and bylines to a shared width and prints the same blocker-first `RowStatus` (`--json` keeps all existing fields and adds `row_status`, `mergeability`, and `thread_summary`).

## Theme and contrast

Keep the native terminal background. Map semantic roles in `riposte-tui::theme` once per capability or background change. Foreground pairs below are dark / light. Indexes are zero-based. Keep the words and glyphs in every mode. Apply the modifier exception below on terminals that brighten bold text. Use `DIM` only for decorative rules without a color, never for words, readiness or the cursor.

| Role | Dark RGB | Light RGB | 256 | ANSI 16 | `NO_COLOR` cue |
|---|---|---|---|---|---|
| Needs you | `#FFD270` | `#785000` | 221 / 94 | 11 / 0 | BOLD · Needs you |
| Agent | `#98BEFF` | `#234F9F` | 111 / 25 | 15 / 4 | BOLD · provider name |
| Yours | `#68DBDE` | `#005E67` | 80 / 23 | 14 / 0 | BOLD+UNDERLINED `#num` · UNDERLINED `you` |
| Others | `#FCA5DD` | `#90205F` | 218 / 125 | 7 / 0 | BOLD `#num` · plain `@author` / `bot` |
| Good | `#76D89B` | `#136339` | 114 / 22 | 10 / 0 | BOLD · ✓ and outcome |
| Bad | `#FF928D` | `#AD221D` | 210 / 124 | 15 / 0 | BOLD · ✗ and reason |
| Quiet | `#B5BDCA` | `#515A67` | 250 / 240 | 7 / 0 | plain · age and metadata |
| Text | `#EBEDF2` | `#1C2028` | 255 / 235 | 15 / 0 | BOLD repo · plain title and body |
| Lines | `#A3ACBA` | `#59606C` | 247 / 241 | 7 / 0 | DIM · rules only |

- **Attention.** Use Needs you on its count, heading and the auto acknowledgement that needs the user's attention. No other yellow, including offline, permission status text, provider names or report reminders. Use Bad for failures and overdue labels, Quiet for waiting, Good for passing checks, progress and positive trends. A check mark never replaces the outcome.
- **Selection.** Use the first cell of the three-cell prefix for `▏` on every selected line, including continuations. Keep `▸` in the second cell of the first line and the bold title in every mode. Underline the focused pane heading. For truecolor with known background, tint only the selected content rectangle. Per encoded sRGB byte, take `floor((92 × background + 8 × Text + 50) / 100)`. Test each foreground against that result. If any falls below 4.5, drop the tint. At lower depths or with an unknown background use no fill and apply `REVERSED` to the cursor cell only. Never reverse an entire PR or dialog.
- **Providers.** Use one Agent foreground and the labels Claude (`claude`), Antigravity (`agy`), Codex (`codex`), Grok (`grok`), in that order. In rows style only the name in the sentence. In Details separate name, Quiet role (`author`, `reviewer`, `lander`) and literal finish with spaced middle dots. Use plain `hold` and bold `auto`. Without a session show `Next · Codex · repo` with the applicable role and finish. Week colors only the names. The picker marks the effective choice, lists each readiness in words and shows the winning source (picker, repo, team, default) and configured fallbacks. Never silently skip an unavailable winner.

### Verified minima

Each cell gives the **lowest dark / light** contrast ratio to one over that mode's four backgrounds, rounded down to two decimals after testing. Indexed selection uses the same pairs as normal after the modifier check below. These are fixture measurements. Custom terminal palettes and user-controlled default colors require the fallback below.

| Role | RGB normal | RGB selected | 256 normal and selected | ANSI normal and selected |
|---|---|---|---|---|
| Needs you | 9.97 / 6.30 | 7.90 / 5.39 | 10.26 / 5.06 | 13.26 / 18.57 |
| Agent | 7.55 / 6.90 | 5.99 / 5.90 | 6.51 / 5.70 | 14.24 / 8.31 |
| Yours | 8.66 / 6.63 | 6.87 / 5.68 | 8.26 / 6.62 | 11.35 / 18.57 |
| Others | 7.84 / 7.26 | 6.22 / 6.21 | 8.38 / 6.21 | 11.30 / 18.57 |
| Good | 8.18 / 6.46 | 6.48 / 5.53 | 8.20 / 7.04 | 10.37 / 18.57 |
| Bad | 6.61 / 6.14 | 5.24 / 5.25 | 6.14 / 6.57 | 14.24 / 18.57 |
| Quiet | 7.52 / 6.17 | 5.96 / 5.28 | 7.49 / 6.29 | 11.30 / 18.57 |
| Text | 12.15 / 14.43 | 9.64 / 12.35 | 12.27 / 13.38 | 14.24 / 18.57 |
| Lines | 6.21 / 5.60 | 4.93 / 4.79 | 5.31 / 5.39 | 11.30 / 18.57 |

Reproduce the check using [WCAG relative luminance](https://www.w3.org/TR/WCAG22/#dfn-relative-luminance). Divide each channel by 255. Linearize `c <= 0.04045` as `c / 12.92`, otherwise `((c + 0.055) / 1.055)^2.4`. Set `Y = 0.2126R + 0.7152G + 0.0722B` on linear channels. Require `(max(Yfg,Ybg)+0.05)/(min(Yfg,Ybg)+0.05)` at least **5.0** normally and **4.5** selected, before rounding.

| Test inputs | Values |
|---|---|
| Dark | Black `#000000`, Catppuccin Mocha `#1E1E2E`, Dracula `#282A36`, Solarized Dark `#002B36` |
| Light | White `#FFFFFF`, Catppuccin Latte `#EFF1F5`, One Light `#FAFAFA`, Solarized Light `#FDF6E3` |
| 256 | For 16–231 decompose index minus 16 into three base-six RGB digits, most significant first. Map digits to 0, 95, 135, 175, 215, 255. For 232–255 each channel is `8 + 10 × (index - 232)` |
| ANSI fixture | 0 black `#000000`, 4 blue `#0000EE`, 7 white `#E5E5E5`, 8 bright black `#7F7F7F`, 10 bright green `#00FF00`, 11 bright yellow `#FFFF00`, 12 bright blue `#5C5CFF`, 14 bright cyan `#00FFFF`, 15 bright white `#FFFFFF` |
| Plain fixture | Native white on dark and black on light give at least 14.24 / 18.57 for all text, including reversed cursor |

**ANSI modifier check.** If bold can brighten indices 0–7, replace `BOLD` on those indices with `UNDERLINED` before drawing, including selected titles, auto badges and temporary highlights. Keep the cursor glyph. This also applies when the remapping behavior is unknown. In the light fixture, using bold instead would change 0 to 8 and 4 to 12, dropping the worst contrasts to 3.54 and 4.19. Test both remapping settings against the final styles.

**Runtime choice.** Honor `NO_COLOR` first. Leave both colors unset in plain mode. For a known background choose the polarity giving higher black/white contrast (white wins ties). Use the highest supported depth with known effective colors. Test the actual palette, including custom mappings. For a failing role try Text, then the better of black and white at that depth, checking modifiers again. If those fail, or the background or palette is unknown, use native plain mode. An unprobed ANSI terminal uses this fallback. The [terminal spike](architecture.md#prove-first) owns capability detection. The table makes no guarantee about user-defined native colors.

## Focus and input

One focus owner receives each event. A passive details preview never intercepts list shortcuts. Push a layer with its caller, selected PR key, scroll anchor and draft. On pop restore that state if still visible. On resize retain the stack and draft, reflow around the same anchor, and discard pointer captures. Always render actionable labels from the effective bindings.

| Owner | Cue | Entry and actions | Back |
|---|---|---|---|
| List | Heavy line under active tab, bold title with `▸` | First visible Needs you, otherwise first visible PR. Move by PR. Desktop click selects without launching. Tap a phone card for Details. Desktop Enter on a question opens Question directly | Clear applied filter, otherwise see priority below |
| Details | Bold PR heading with `▸`, list selection retained | Click preview, use the details key or tap a card. Scroll history independently. Open question, session, picker, decision or browser. Move between PRs with list movement on desktop | List at same key |
| Question | Underlined provider and PR heading, recommended option labelled | From selected question only. Pick by digit or tap, delegate, or edit a reply. Terminal permission/sign-in has only Open agent | Caller |
| Dialog | Framed heading naming target, background input suspended | Go ahead, Not yet, Stop, Help or notice. Underline Cancel on confirmation entry. Only explicit shortcuts or taps select actions | Caller without sending |
| Editor | Label and insertion caret, Send visible | Custom reply or note. Printable keys, digits and pasted text edit only. Backspace removes one grapheme. Explicit Send submits nonempty text | Discard edit and reveal its parent |
| Search | Query with caret and result count | Filter current team on each edit. Up/down preview results. Apply leaves the query visible and returns to list without taking action | Restore prior filter and selection |
| Agent picker | Next provider marked `▸`, source written out | Select a ready provider, reset to configured choice or inspect an unavailable reason. Return to caller without starting anything | Discard tentative choice |
| Week | Underlined week number and date range | Enter from board, change week, scroll, draft or open report. Independent of board filters. Help overlays Week | Restore board |

**Selection.** Keep `PrKey` through reorder, group moves and data refresh. If removed, filtered out or newly merged, choose the next surviving open neighbor in the old order, then previous, then first visible open, then first merged, else none. Already browsing Done today keeps its key. Never dispatch against a hidden row. A new search or team starts at its first result if the old key is absent. Traverse the five newest merged rows after open PRs. Expand or collapse in place, keeping a visible key.

**Find.** Split trimmed lowercase query on whitespace. Each token must be an ordered subsequence within one lowercase field (title, team, repo slug, `#number`, author, provider or status). Match graphemes left to right, underline the first matching spans in visible text. Keep board order and unfiltered tab counts. Include older Done today matches while searching. Empty query restores the board. Update locally on each edit. A tap on Find opens the same field. Clear and Apply are distinct targets.

### Default keymap

These are the names for [configuration](configuration.md#keys-custom-keybindings). Scopes are exclusive except for the shared controls described below. An unavailable action consumes its key and explains why. Hide it in the action strip. Help lists effective keys, including unavailable actions with reasons.

| Focus | Keys | `[keys]` names in the same order | Action |
|---|---|---|---|
| Board (List or Details) | ↑ or k, ↓ or j | `up`, `down` | Previous/next visible PR |
| Board | ← or Shift+Tab, → or Tab | `previous_team`, `next_team` | Cycle visible teams including All in config order |
| Board | 0, 1…9 | `team_0`, `team_1` through `team_9` | All or indexed team. Reach later teams by cycling |
| Board | Enter, Space | `main`, `details` | Context action below, focus details |
| Board | a / d, A / D | `start`, `start_auto` | Attack teammate or bot / defend own, explicitly hold or auto. Default letters are role-specific. A single override uses the applicable role |
| Board | f, F | `fleche`, `fleche_auto` | Land bot update with hold or auto |
| Board | g, M, n, x | `go_ahead`, `merge`, `not_yet`, `stop` | Review pinned plan, direct merge ready PR, send back, review stop |
| Board | p, t, o | `pick_agent`, `agent`, `browser` | Pick for next launch, attach/focus, open PR |
| Board | /, m, r, w | `find`, `more`, `refresh`, `week` | Find, toggle Done today, refresh, Week |
| Board or Week | ! | `notices` | Open the complete notice list, auto first |
| Board or Week | ?, q | `help`, `quit` | Show bindings, flush and exit |
| Week | ←, →, w | `previous_week`, `next_week`, `week` | Older, newer through current, return |
| Week | Enter or r, o | `write_report`, `open_report` | Write local draft, open existing report |
| Question, picker or Not yet | 1…4 | `option_1` through `option_4` | Shown options only, in displayed order. Not yet uses 1…3 |
| Question | r, l | `reply`, `delegate` | Write reply, let named agent decide |
| Picker | 0 | `reset_agent` | Use configured provider |
| Not yet | r | `note` | Write note |
| Go ahead, Stop respectively | y, y | `confirm`, `confirm_stop` | Explicit confirmation in that dialog only |
| Editor, Search respectively | Enter, Enter | `send`, `apply_filter` | Send text, apply query |
| Search | ↑, ↓ | `previous_result`, `next_result` | Move preview without leaving input |
| Auto notice | y | `acknowledge` | Acknowledge the displayed reload after viewing all affected scopes |
| Dialog, Question, picker or Week | ↑ or k, ↓ or j | `scroll_up`, `scroll_down` | Scroll one line, stopping at either end |
| Scrollable surface | PgUp, PgDn | `page_up`, `page_down` | Page active body, details when desktop List has focus |
| All | Esc | `back` | Pop exactly one level |

Enter in List on a phone opens Details. On desktop List or in Details, resolve in order. Open the pending question, focus an existing session for a terminal prompt or stopped session, inspect a hold, merged summary or direct-merge-ready PR, attach to active work, otherwise launch the applicable workflow with the **displayed effective finish** (flèche for bots). A hold or ready-to-merge PR in Details stays read-only until Go ahead, Merge or Not yet. In a picker, question or confirmation Enter never accepts a choice. Ignore repeat and release events for decisions and starts. Consume pasted input as data only.

**Escape priority**, highest first. Cancel the innermost editor, close the top dialog/help/picker/question (one layer only), cancel search editing, return from Week, return from Details, clear an applied filter, then handle the pinned auto warning. Skip absent layers. With nothing left, stay put. Popping a layer never also dismisses a warning. Keep the affected teams/repos pinned across screens. Last-priority Back acknowledges a fully visible warning. For a collapsed list it opens the complete notice instead. Press `!` from the board or Week, or tap the banner, to inspect it directly. Inside the notice, scroll through the affected scopes, then press `y` or tap Acknowledge. Back closes the notice without acknowledgement. A new exposure resets the scroll and requires a fresh acknowledgement.

### Hit testing and safe decisions

Build one map of half-open cell rectangles `[x,x+w) × [y,y+h)` during draw. Clip to the visible surface. Hit test the top layer only, including its own Back and paging controls. Blank gaps, rules and disabled actions never pass a hit through. Use the same intent dispatcher for keys, mouse and Rex taps.

| Surface | Desktop pointer | Narrow pointer |
|---|---|---|
| Navigation | Tab label with one pad cell each side, footer key and label, whole bracketed action including brackets | Header or footer navigation band three rows high, divided into labelled zones at midpoints. Active team stays visible. Overflow uses previous/next zones. Back occupies the left zone |
| List | Both full row lines including wrapped status, excluding group headings. Wheel scrolls the pane under pointer by three lines | Entire card including border, never its gap. Swipe scrolls when available. `▲ more` and `▼ more` page by one visible body minus one line, minimum one |
| Details, forms and Week | Entire option and its explanation, input line to edit, active action label to invoke. No click outside dismisses a decision | Each button spans all columns and three rows, including borders, with no keyboard hints. Put explanations and long option text on separate lines directly below the button. Use a short ordinal label if an option cannot fit. Paging lives in navigation zones. Never activate a partially displayed button |
| Notices | Label opens full notice, acknowledgement is a separate labelled target | Notice opens a sheet with full-width acknowledgement. A pinned warning remains visible over sheets |

Expose every applicable PR command in Details, including separate hold and auto starts and Pick agent before launch. Use a scrollable action list on overflow. Board navigation includes Find, Week, Help, Refresh, Done expansion and Quit via Menu. A thumb can complete the entire decision loop without typing. Browser uses the validated OSC 8 link only on verified hosts, otherwise the host open action. A missing swipe, hover or keyboard must never strand a view.

1. Capture the target identity (layer, PR, action, session and decision revision if any), rectangle, pointer location and monotonic time on press. Activate once on release over the same target. Cancel on drag, scroll, resize or target change. Normalize a tap-only host to one activation.
2. Keep changed rectangles for **500 ms**. If the hit at that coordinate changed less than 500 ms ago, cancel with `Layout changed. Tap again.` A refresh that leaves the target unchanged is harmless. Ignore a second activation less than 500 ms later in the previous target's footprint, even across a layer change. Disable a submitted action until its outcome. No click-through on dismissal.
3. Only Go ahead opens the review. Show full SHA, agent, PR, action, checks, approvals, impact and applicable review/merge text. Scroll long plans with the confirmation after the last line. No ellipsis. For `cache_lag` show `Latest checks and approvals are still loading for this commit.` Wait for the backend's refresh. Enable confirmation only after the backend verifies this exact revision and the user has seen the end of the verified plan. Offline or incomplete evidence keeps confirmation disabled. Never retarget an open dialog.
4. A changed head, review, check, session or plan freezes the old confirmation. A settled question or ended session similarly disables answers or Stop. Keep text, draft and focus, state what changed, and wait for dismissal. Reopen to decide again. On explicit hold confirmation submit only the viewed identity to the [hold flow](architecture.md#go-ahead-hold-flow); hold confirmation never writes to GitHub directly. Direct merge (`M` on an eligible idle ready-to-merge PR — your own PR with merge permission, or an approved maintainer-landed PR with merge permission) follows the same commit-pinned confirmation and stale freeze before executing `gh pr merge --match-head-commit <sha>`, offering `d Start Defend` (or `a Start Attack` on maintainer-landed PRs) if GitHub refuses the merge.
5. On Quit with an outstanding decision, wait up to two seconds for local acknowledgement. On timeout keep the UI open with `Decision not confirmed. Check the session.` Never resend automatically.

### Motion and feedback

- A visible PR changing group gets a bold, underlined title for 1,000 ms, then returns to its normal selection style in one step. No fade, flash or movement of focus. A second move restarts the deadline for that key. Skip initial population, filter changes and offscreen moves. `look.motion = false` cancels highlights immediately.
- Replace footer hints for 3,000 ms with the latest feedback. A new message, including a repeat, restarts that deadline. Keep navigation positions stable. Disable only the covered footer pointer targets. Keyboard shortcuts and controls elsewhere remain active. On phone keep Back and paging available and put the message in the middle zone with a tap for full text. Errors requiring action stay in their banner or dialog. Use one-shot deadlines and redraw only on visible changes. No spinner or idle tick.
- Use total Needs you across All, unaffected by search or Week. Set the title to `🤺 (N) Riposte` for positive counts and `🤺 Riposte` for zero. With emoji off drop the symbol and following space. Update only on change. Never interpolate PR text into terminal control sequences.

## Words and symbols

Lead with the action or the wait. Use names only when they explain who acts next. Replace braces with clean values, inflect counts and omit unknown optional clauses. Times are local 24-hour times. Compact ages show whole minutes, hours or days with `m`, `h`, `d` (under one minute reads `<1m`). Keep workflow names local to controls and help.

| Instead of | Write |
|---|---|
| REVIEW_REQUIRED / team request / maintainer inbox | Needs your review (compact/agent: Review requested) / Team review requested / Needs triage |
| NEW_COMMITS after review | Review changes (`· Your 2 threads resolved` / `· You have 1 open thread`) |
| CHANGES_REQUESTED / open threads | `2 open threads` / `Changes requested` / `You have 2 open threads` / `Review again` |
| FAILED / CONFLICTING / BEHIND / BLOCKED | `Checks failed` (`Checks failing`) / `Merge conflicts` / `Branch behind` / `Blocked by repo rules` (only when unexplained) |
| MERGEABLE / approved reviewer / read-only author | `Ready to merge` / `Ready to merge · Awaiting author` / `You approved · Waiting for Mina to merge` / `Waiting for maintainer to merge` |
| BOT_PR | `Review package update` / `Package update ready` (only when merge-ready) |
| SLA breach | Overdue · 9h |
| PENDING / DRAFT / overview-only | Checks running / Draft / Details pending |
| Awaiting reviewer / author | Waiting for Aiko / Waiting for team WEB / Waiting for 2 reviews / Waiting for Mina to make changes |
| Own PR needing review, none requested | No reviewer requested (compact: Request review; `· Needs 1 more approval`) |
| Assigned reviewers (Details) | Pending reviews (2)  Aiko, team WEB / Pending reviews (24) · 20 shown / Review requests unknown |
| Review requested / dismissed (History) | Asked Aiko to review / Asked team WEB to review / Asked you to review / Mina's review dismissed by Jonas |
| Comment-only review (History) | `💬 Mina left 1 comment` / `💬 Mina left 4 comments` (condensing same-author bursts within 5 min on the same local day) · `👀 Mina reviewed` (zero inline comments) |
| Agent busy / watching (`Delegated`) | Right-aligned `Claude watching`, `Claude reviewing`, `Codex fixing`, `Codex rechecking`, `Antigravity working` beside underlying PR status |
| Agent activity unconfirmed | {ordinary PR reason} · {Agent} activity unknown (Details: `{Agent} activity unknown. Last update 18m ago.`) |
| BLOCKED | {Agent} asks — {full question} |
| Permission / login | {Agent} asks for permission / {Agent} needs sign-in |
| Confirmed unexpected exit | {Agent} stopped (Details: `{Agent} stopped. Open agent to resume.` or `{Agent} stopped. Start Defend again to continue.`) |
| HOLD, by plan | {Agent} asks to merge / {Agent} asks to approve / {Agent} asks to approve and merge |
| Invalidated / expired hold | New commit. Nothing sent. / Reviews changed. Nothing sent. / Checks changed. Nothing sent. / Hold expired. Nothing sent. |
| Question gone / session gone | Already answered. Close to return. / Session ended. Nothing stopped. |
| GO queued / NOT YET | Decision sent to {Agent}. / {Agent} will wait. |
| Success! | Merged at 11:20 after 3 rounds and 2 days |
| Syncing / OK / stale | From 08:12 / Up to date / Updated 4 min ago |
| Network error / rate limit | Offline since 14:02. Showing saved PRs. / Rate limited. Retrying at 15:00. |
| Unauthorized / no cache | Signed out. Run `gh auth login`. / No saved PRs. Refresh when online. |
| Config error / silent auto | Line 8 in config.toml. Did you mean respond_within? / Auto enabled for API. No prompt to approve or merge. |
| ENOENT repo | No folder for acme/api. Add a [[repo]] entry. |
| ENOENT executable | {Agent} needs `{binary}` on PATH. Install it or pick another agent. |
| Agent credentials / wrong skills | Sign in to {Agent}, then retry. / Run `riposte skills install` for {Agent}. |
| Empty attention / empty board | You're all caught up. / No open pull requests. |
| Search miss / small terminal | No matches. Clear filter. / Resize to 38 × 16. |
| Disabled shortcuts | No go-ahead pending. / No session to stop. / Defend is for your own PRs. |
| Backfill / reminder | Loading eight weeks. First run takes about 15–20 s. / Time to draft your weekly report. |
| Report states | No draft yet / Writing locally / Draft saved / Check marked claims / Agent unavailable. Facts saved. |

### Control labels

| Desktop at defaults | Phone |
|---|---|
| `a Attack` · `d Defend` · `f Flèche` | `Attack · hold` / `Defend · hold` / `Flèche · hold` |
| `A Attack · auto` · `D Defend · auto` · `F Flèche · auto` | `Attack · auto` / `Defend · auto` / `Flèche · auto` |
| `g Go ahead` · `n Not yet` | Go ahead · Not yet |
| `y Confirm go ahead` · `Esc Cancel` | Confirm go ahead · Cancel |
| `t Open agent` · `o Open browser` · `p Pick agent` | Open agent · Open browser · Pick agent |
| `x Stop session` · `y Confirm stop` | Stop session · Confirm stop |
| `r Write reply` · `l Let {Agent} decide` · `Enter Send` | Write reply · Let {Agent} decide · Send |
| `1 Wait for me` · `2 After the release` · `3 I want to look first` · `r Write note` | Same words without prefixes |
| `/ Find` · `Enter Apply` · `Esc Back` · `? Help` | Find · Apply · Back · Help |
| `w Week` · `r Write report` · `o Open report` | Week · Write report · Open report |

### Fixed emoji vocabulary

Each entry is one unmodified scalar measuring two cells in both width modes of [unicode-width](https://docs.rs/unicode-width/). For the plain form drop the glyph and following space, then remeasure. The words are always present. No variation selectors, joined sequences, flags or custom fonts. Use plain mode on a host with incompatible widths. Verify actual cursor advance in #12 before relying on a host's rendering.

| Glyph | Plain label | Glyph | Plain label |
|---|---|---|---|
| 🤺 | Riposte | 🙋 | {Agent} asks |
| 🔔 | Needs you | ✅ | Approved |
| 🤖 | Delegated | ❌ | Changes requested |
| ⏳ | Waiting | 👀 | Reviewed |
| 🎉 | Done today | 🔧 | Fixed or pushed (use the actual verb) |
| 🧊 | Stuck | 💬 | Commented |
| 🚀 | Merged | | |

Readiness uses single-cell `✓`, `✗`, `○` beside explicit outcomes. If ambiguous characters render wide, use these one-cell replacements for UI chrome before measuring. Preserve user text and measure it with the host's width convention. Keep plain `riposte list` in the same board order with the same status facts.

| UI glyphs | Narrow ASCII equivalents in order |
|---|---|
| `✓ ✗ ○` | `+ ! o` |
| `─ ━ │` and all corners and joins | `-`, `=`, vertical bar, `+` for every corner and join |
| `▸ ▲ ▼ ▏` | `> ^ v` and vertical bar |
| `← ↑ → ↓` | `< ^ > v` |
| `▁▂▃▄▅▆▇█` in Week charts | `12345678` |
| `· … — – × ’` | `. ~ - - x '` |

## Backend handoff

The [backend boundary](architecture.md#dashboard-snapshot-and-decision-identity) supplies one consistent read through `subscribe()` for both live and demo. The names below describe values, leaving Rust types to #13. **New** marks information the earlier design left implicit and that producers must now expose. A dash on screen means unknown, never zero or success. Preserve the difference between absent, loading, stale and known empty.

| Owner | Inputs to the view |
|---|---|
| #3 config | Ordered team keys, repo mappings, effective finish per PR, effective key bindings, emoji and motion flags, last valid config, reload error (file, line, message, suggestion), **New** teams/repos newly covered by auto and the reload identity for acknowledgement |
| #5 refresh | Cache presence, last complete refresh time, refreshing, offline since, signed out, rate limited and retry time if known, per-PR detail freshness. Supply a validated `PrKey` (owner, repo, number), title, author, viewer relationship, bot flag, open/draft/closed/merged, base and default branch, full head, required checks and their conclusions, mergeability, reviews with author and current verdict, resolved and total threads |
| #6 pure board | Team or unmatched, role and eligible workflows, group, order, reason and status sentence, waiting actor, wait start, displayed working age and overdue flag, review point counts, blockers and readiness. Supply explicit local time and calendar to rules. Count Needs you by team before filtering |
| #4/#7 history | Event ID, local time, kind, actor or provider, point count and clean summary, merge time, elapsed duration, rounds, approvals and resets when observed. Newest first |
| #4/#7 calls | **New** stable question ID plus revision scoped to session. Open/answered/settled, prompt, context, ordered options (ID, label, explanation and recommendation), current independent work if known, answer outcome |
| #4/#7 decisions | **New** hold ID plus revision bound to session, PR and full SHA, action kind, exact review lines for approval, merge method, base and summary for merge, impact, readiness evidence for that SHA including checks and approvers, current/stale/gone with reason. **New** backend verification for this revision (`verified`, `cache_lag`, `superseded`, `offline`, `missing_evidence`). Only `verified` can accept Go. `superseded` is terminal. Combined holds carry both parts. Never parse approval text out of a status sentence |
| #9 sessions | PR link, stable local session ID, provider, role, finish, activity, heartbeat status, watch, permission, login, stopped, can attach/stop, host destination and fallback hint. **New** separate next-launch resolution (provider and winning source and configured fallbacks), four readiness results with binary, reason and remedy, plus repo mapping/folder diagnostics |
| #13 frontend boundary | Snapshot generation, pending action ID and success, refusal, stale or failed outcome with safe text. Host capabilities (links, attach), clock and terminal appearance inputs come from the host/probe, outside domain rules |
| #17 Week | ISO year/week, local date range and available neighbors, backfill state, team merge counts, eight ordered samples per metric including gaps, sample sizes, medians, trends, handled/total rounds and PRs, intervention count, per-provider participation, stuck PR keys, titles, idle durations and blockers |
| #18 report | Reminder due, provider, report state (absent, writing, draft, needs review, facts only, failed), local path/version and open availability |

`dispatch` takes intent and target. Refresh and reload acknowledgement carry scope. Launch carries key, workflow, provider override and finish choice. Open uses the validated key, attach/stop the identified session, answer the question revision plus option ID, clean text or delegation, and Go/Not yet the hold revision and full SHA plus decision and optional note. Week load, draft and open carry ISO week and, for open, report identity. Surface refusals in place. Use `attach_handoff()` for interactive children.

Query, cursor, scroll, modal stack, proposed edits, transient feedback and hit rectangles stay local. The picker override lives only until successful launch, changing PR or explicit reset. Derive short hashes, repo labels, tab totals, bars and sparkline cells from the supplied data. Opening a dialog or editing a filter never fetches GitHub data. Use the existing refresh flow for verification. No diff stats, comment excerpts or persistent derived metrics. Construct links only with `PrKey::github_url()`. Clean every external string before measurement, display or inclusion in feedback. Reject a plan that would post text different from the safe preview.

## Golden snapshots

For #14, #15 and #17 use Ratatui `TestBackend` with `insta`. Freeze the local clock, active week, keymap, provider readiness and event order in `DemoBackend`. A snapshot stores row strings **and** runs of cell styles (foreground, background, modifiers), cursor and hit rectangles with action identities. Give each case a stable `screen__state__widthxheight__theme__emoji` name. Review the rendered diff before accepting a new golden.

Run the Cartesian product within each row. **All sizes** means 120×36, 80×28 and 42×24. **Base** means dark RGB, light RGB and `NO_COLOR`, each with emoji on and off. **Indexed** means dark and light for each of 256 and ANSI 16, emoji on.

| Fixture states, one capture each | Sizes | Themes |
|---|---|---|
| Board with all providers, selected overdue hold, selected question, details history, expanded Done today, merged summary | All sizes | Base + Indexed |
| Phone list mid-scroll, detail action stack, history, four-option question, reply editor, long hold scrolled to confirmation, Stop | 38×16, 42×24, 69×24 | Base |
| Question (two options, four options, editing, settled), permission, login, stopped session | All sizes | Base |
| Merge, approve, combined, stale SHA, changed check, changed review, lagging cache, Not yet presets and custom note, Stop and session ended | All sizes | Base + Indexed |
| Picker (each winning source, missing CLI, missing skills), Find (matches, none), help (default, rebound), disabled key | All sizes | Base |
| Cached start, empty attention, no PRs, offline with and without cache, signed out, missing folder, missing binary, reload error, auto over board/dialog/Week | All sizes | Base |
| Week populated, missing samples, first backfill, stuck, reminder, writing, saved draft, facts fallback, review required | All sizes | Base + Indexed |
| Wrapped status and long title with combining and wide glyphs, many tabs, pinned notice | 38×16, 69×24, 70×16, 109×28, 110×16, 120×36 | Base |
| Suppressed UI and resize recovery | 37×16, 38×15, 36×14, 38×16 | Base |
| Selected row with tint rejected | All sizes | Dark and light RGB with borderline contrast |
| Unknown background or unverified palette | All sizes | Native plain fallback |
| Bold-to-bright on and off, low-contrast custom index 4 | All sizes | ANSI 16 dark and light fixtures |
| Ambiguous-wide chrome with emoji disabled | All sizes | Plain with ASCII substitutions |
| Week with pinned auto and both paging directions, Details with long history | 38×16, 42×24, 70×16, 110×16 | Base |

Alongside the goldens assert input effects. Exercise keyboard-only acknowledgement of a long warning, a replacement while scrolling, rejected printable editor bindings and scroll-to-confirm. Replay pointer shifts at 499/500/501 ms, a double tap across a modal boundary, a stale answer, a changed session, a hidden PR, Enter in every focus, simultaneous banner and editor, quit during dispatch and resize with a draft. With fake time, compare highlight at 999/1,000 ms and feedback at 2,999/3,000 ms. Assert no idle frames and no highlight with motion disabled. Test contrast numerically and glyph widths in both width modes. A string snapshot alone cannot detect those regressions.

For this reference, `unicode-width` 0.2.3 measured each wireframe row and both widths of all 13 emoji. `ratatui-core` 0.1.2 checked the board and Week splits at widths 38–256 and heights 16–80 with and without the maximum notice space. These checks cover cell geometry.

Before shipping, exercise the same decision loop on Rex desktop and phone and at least two of Ghostty, iTerm2 and Alacritty. Check physical cursor advance, hit delivery, paging, link handling, native background preservation and attach/return. These host checks remain separate from the measured reference frames.
