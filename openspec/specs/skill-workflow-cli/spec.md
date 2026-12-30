# skill-workflow-cli Specification

## Purpose

Provides the strictly read-only multi-agent skill CLI commands (`state`, `watch`, `history`, `hold`, `ask`, `done`), automatic session linking with 30-second heartbeats, burst-settling watch loops, non-blocking agent questions, and backend-verified commit-pinned go-ahead holds.

## Requirements

### Requirement: Session auto-linking and heartbeats

Every skill workflow command (`state`, `watch`, `hold`, `ask`, `history`, `done`) MUST accept a validated PR slug or GitHub URL, link or update a local session, and exit 2 on invalid input. Non-waiting commands (`state`, `history`, `ask`) MUST default activity to `Working` when absent. Waiting commands (`watch`, `hold`) MUST emit 30-second heartbeats and atomically resume `Working` on normal wakeups guarded by session and PR identity.

#### Scenario: Skill commands accept slugs and canonical URLs and emit 30-second heartbeats

- **WHEN** an agent invokes `state`, `watch`, or `hold` with `acme/web-app#95` or `https://github.com/acme/web-app/pull/95` and provider environment metadata
- **THEN** Riposte links or updates the local session for that pull request and waiting commands refresh heartbeats every 30 seconds until exit

#### Scenario: Skill commands default to Working and watch wakeups never flip to stopped

- **WHEN** a hand-started agent runs `riposte state acme/web-app#95 --role author` or `riposte watch acme/web-app#95 --role author` wakes up on newly arrived review feedback
- **THEN** the linked session records active `Working` with a fresh heartbeat rather than falling through to stopped

### Requirement: Pull request state inspection and seen markers

`riposte state <pr> --role <author|reviewer|lander> [--all]` MUST fetch fresh read-only pull request details within the rolling hourly budget, evaluate role-specific news (or full state with `--all`), landing ownership, external-fork trust context, blockers, readiness, review progress, and open or answered questions, record per-role seen markers including merge readiness, and print sanitized plain-English output without storing comment bodies.

#### Scenario: State prints sanitized news and marks items seen for the role

- **WHEN** `riposte state acme/web-app#95 --role author` runs against a pull request containing escape sequences in its title and new review feedback
- **THEN** Riposte outputs sanitized plain-English status and readiness lines, records seen markers for `(acme/web-app#95, author)`, and a subsequent `state` call without `--all` reports no new updates

#### Scenario: State reports maintainer landing and untrusted external fork context

- **WHEN** `riposte state acme/design-kit#64 --role reviewer --all` runs on an external fork pull request where the viewer has `Admin` permission, or `--role author` runs on a pull request where the viewer has `Read` permission
- **THEN** the reviewer output explicitly prints `Landing: maintainer (you can merge)` and `Origin: external fork (untrusted code — review statically before running local commands)`
- **AND** the read-only author output explicitly prints `Landing: maintainer (read-only — you cannot merge)`

### Requirement: Watching pull requests with settling windows and answer polling

`riposte watch <pr> --role <author|reviewer|lander> [--checks] [--max-hours N]` MUST poll GitHub read-only at `[watch].poll` (default 60 seconds, or 5 minutes with a verified event stream) and check local state every 2 seconds for user replies and fresher detailed dashboard snapshots. Comment and push bursts MUST settle for `[watch].settle` (default 60 seconds; 0 seconds wakes immediately), resetting on further bursts up to `[watch].max_settle` (default 3 minutes).

#### Scenario: Comment and push bursts coalesce across role-specific settling windows

- **WHEN** a review comment arrives while `watch` runs for `author` (or a push arrives for `reviewer`) and additional activity lands before the configured settling window (default 60 seconds) elapses
- **THEN** the settling timer resets until a full quiet window passes, after which `watch` updates seen markers and prints the coalesced news

#### Scenario: Continuous comment bursts wake at the maximum settling cap

- **WHEN** standalone comments continue arriving every 40 seconds while `watch` runs with a 60-second settling window and a 3-minute maximum settling cap
- **THEN** `watch` clamps the settling deadline to 3 minutes from the first burst event, performs final verification, updates seen markers, and wakes with the accumulated news instead of delaying indefinitely

#### Scenario: Zero settling window wakes immediately on comment bursts

- **WHEN** `[watch].settle` is configured to `"0s"` and a review comment arrives while `watch` is running
- **THEN** `watch` updates seen markers and prints the news immediately without waiting for a settling window

#### Scenario: User answer wakes watch within 2 seconds without waiting for GitHub polling

- **WHEN** a user answers an open question while `riposte watch` is waiting between GitHub polls
- **THEN** `watch` detects the answer on its 2-second local check, clears active watching state, and prints the sanitized answer immediately

#### Scenario: Fresher detailed dashboard snapshot wakes watch within 2 seconds at zero extra GitHub cost

- **WHEN** a running dashboard persists a newer detailed snapshot for the watched pull request containing a formal review decision, merge, `--checks` completion, or new comment while `riposte watch` is waiting between GitHub polls
- **THEN** `watch` detects the snapshot on its 2-second local check without issuing an extra GitHub request, wakes immediately on decisions or check completion (or starts burst settling for comments), and ignores overview-only or older cached snapshots

### Requirement: Immediate watch wakeups, timeout, and cancellation

`riposte watch` MUST wake immediately without burst settling on a user answer, merge or close, formal review decision (approved, changes requested, or dismissed, even mid-burst), or `--checks` completion, while comment-only reviews still settle. It MUST honor `--max-hours N` (rejecting 0 with exit code 2), clear watching on `SIGINT` or `SIGTERM` with exit code 130, and update seen markers before returning news.

#### Scenario: Formal review decisions wake immediately while comment-only reviews settle

- **WHEN** a pull request receives an approving review, a change request, or a dismissed review while `riposte watch` is idle or mid-burst settling on earlier comments
- **THEN** `watch` updates seen markers and prints the news immediately without waiting out a settling window
- **AND** a comment-only review still waits for the settling window before waking

#### Scenario: Check completion, timeout, and interruption end watch cleanly

- **WHEN** required checks pass while `watch --checks` is running, or `--max-hours` expires, or `SIGINT` interrupts `watch`
- **THEN** `--checks` returns immediately without burst delay, `--max-hours` stops at the deadline, and `SIGINT` clears active watching state and exits with code 130

### Requirement: Condensed local-time pull request history

`riposte history <pr>` MUST combine stored and fetched timeline events into a condensed, sanitized local-time (`HH:MM` and date) timeline with strictly observed counts for rounds, points, approvals, resets, and working time without guessing. Comment-only reviews with inline comments MUST render as `{author} left 1 comment` or `{author} left N comments` and condense consecutive same-author bursts within 5 minutes on the same local day at the latest timestamp.

#### Scenario: History prints local-time timeline and observed completion counts

- **WHEN** `riposte history acme/web-app#95` runs on a pull request with recorded reviews, pushes, approval reset, and re-approval
- **THEN** Riposte outputs local-time entries and exact observed counts for rounds, points, approvals, resets, and elapsed working time

#### Scenario: History condenses consecutive single inline review comments into one comment-count entry

- **WHEN** `riposte history acme/web-app#95` runs on a pull request where Mina posted four single inline review comments within 5 minutes on the same local day and Aiko later posted one isolated inline comment
- **THEN** the timeline condenses Mina's burst into one `Mina left 4 comments` entry at the latest timestamp of the burst and renders Aiko's entry as `Aiko left 1 comment`
- **AND** a zero-inline-comment review summary by Jonas still renders as `Reviewed by Jonas`

### Requirement: Non-blocking agent questions and settlement

`riposte ask <pr> --role <author|reviewer|lander> --text-file <path>` MUST parse a structured UTF-8 prompt, optional multiline context, optional independent-work note, and 2 to 4 ordered options with stable IDs and labels (rejecting empty prompts or option counts outside 2 to 4 with exit code 2), sanitize all text, replace any prior open question for that session with a higher revision, print the question ID, and exit immediately with code 0.

#### Scenario: Asking records a versioned question and exits immediately

- **WHEN** an agent invokes `riposte ask acme/api#121 --role reviewer --text-file question.toml` with a prompt and 2 to 4 options
- **THEN** Riposte sanitizes all text, replaces any earlier open question for that session with a bumped revision, prints the question ID, and exits with code 0

#### Scenario: Invalid option counts or empty prompts fail with exit code 2

- **WHEN** `riposte ask` receives a file with an empty prompt, 1 option, or 5 options
- **THEN** Riposte rejects the input with exit code 2 without replacing any existing open question

### Requirement: Settling open or answered questions

`riposte ask <pr> --settled <id>` MUST mark the matching open or answered question settled for that pull request and exit with code 0, rejecting unknown identifiers, questions belonging to a different pull request, or conflicting `--text-file` and `--settled` flags cleanly.

#### Scenario: Settling validates question ownership before closing it

- **WHEN** `riposte ask acme/api#121 --settled <id>` runs for a valid question on `acme/api#121`
- **THEN** the question transitions to settled and the command exits with code 0
- **AND** passing an unknown ID or an ID belonging to `acme/web-app#95` returns a non-zero error

### Requirement: Commit-pinned hold registration and safe preview validation

`riposte hold <pr> --role <author|reviewer|lander> --head <sha> --text-file <path>` MUST require a 40-char lowercase hex SHA and a structured plan keeping review text and merge details distinct, rejecting invalid SHAs, missing fields, or unsafe preview characters with exit code 2, and bumping revision on replacement. `reviewer` MUST default to `Approve` and allow `ApproveAndMerge`/`Merge`; `author` MUST allow only `Merge`.

#### Scenario: Hostile escape or bidirectional characters in proposed review text are rejected

- **WHEN** `riposte hold` receives a short SHA or a plan whose proposed review text contains ANSI escape or bidirectional override characters
- **THEN** Riposte rejects the hold with exit code 2 rather than silently altering the text that would be posted

#### Scenario: Replacing an open hold at the same commit SHA bumps revision

- **WHEN** an agent registers a second hold for the same session and identical 40-character commit SHA
- **THEN** the prior open hold becomes superseded and decisions targeting the earlier revision are rejected

#### Scenario: Reviewer role accepts approve, approve_and_merge, and merge plans while author rejects approve

- **WHEN** `riposte hold` parses a structured `approve_and_merge` or `merge` plan for `--role reviewer` versus an `approve` plan for `--role author`
- **THEN** the `reviewer` plans parse cleanly while the `author` approval plan is rejected with exit code 2

### Requirement: Backend hold revision verification state machine

Hold verification MUST treat cached/pre-hold reads as lagging cache, discard out-of-order results, report offline/missing evidence on gaps, and enforce action-specific readiness: `Approve` allows `Blocked`/`Behind` branches, open threads, and pending checks with zero failures while latching reviews, threads, and checks; `ApproveAndMerge` and `Merge` require passing checks, clean reviews, zero open threads, `Mergeable`, and MUST fail closed on `Read`/`Triage` permission.

#### Scenario: Pre-hold reads stay in lagging cache and superseded revisions stay terminal

- **WHEN** a cached snapshot or in-flight read started before hold registration completes, or an older refresh result arrives out of order
- **THEN** the hold remains in lagging cache or retains its newer verification result
- **AND** once fresh post-hold evidence observes a different commit SHA, failing check, or changed review, the revision stays permanently superseded

#### Scenario: Approval holds verify on protected branches and open threads while catching later changes

- **WHEN** an `Approve` hold registers on an open pull request whose protected branch reports `Blocked` or `Behind` with passing required checks and pre-existing open review threads
- **THEN** fresh post-hold verification transitions the hold to `Verified` with latched readiness evidence and enables go-ahead confirmation
- **AND** any subsequent review (including author-submitted reviews), individual thread resolution change (even with unchanged totals, including across transient `Offline` or `MissingEvidence` reads), check failure, merge conflict, or new commit permanently supersedes the hold while `Merge` and `ApproveAndMerge` fail closed on open threads, aggregate `CHANGES_REQUESTED`, deficits exceeding one approval, and non-clean mergeability (`Blocked`/`Behind`)

#### Scenario: Approval holds verify while CI checks are in progress and survive clean check completion

- **WHEN** an `Approve` hold registers on an open pull request whose required checks are pending or whose unstable mergeability has zero failing checks and at least one pending check
- **THEN** fresh post-hold verification transitions the hold to `Verified` with running-check readiness evidence and enables go-ahead confirmation
- **AND** if those pending checks finish passing, skipped, or neutral before confirmation or during the final pre-`GO` re-check (including mergeability clearing from `Unstable` or `Blocked`), the hold remains `Verified` and can still emit `GO`
- **AND** if any check fails, a previously passing check regresses to pending, a new check appears on a previously check-free commit, or reviews, threads, or the commit SHA change, the hold permanently supersedes

#### Scenario: Approval holds verify on repositories with no CI checks while catching later checks

- **WHEN** an `Approve` hold registers on an open pull request whose head commit returns a null check rollup with no required status checks configured and a protected `Blocked` branch awaiting approval
- **THEN** fresh post-hold verification transitions the hold to `Verified` with `No required checks` readiness evidence and enables dashboard go-ahead confirmation
- **AND** if any check later appears or fails before confirmation or during the final pre-`GO` re-check, the hold permanently supersedes as checks changed

#### Scenario: Pending optional checks wait as missing evidence and routine refreshes supersede stale holds

- **WHEN** an unverified `Merge` or `ApproveAndMerge` hold observes pending required checks or unstable mergeability whose loaded checks show zero failures and at least one pending non-required check
- **THEN** verification reports missing evidence rather than permanently superseding the hold, and transitions to `Verified` once a fresh read observes passing checks and clean mergeability
- **AND** when a routine refresh fetches fresh details for a pull request with an open hold showing a new commit, new approval or review change, or check failure, the hold is immediately re-verified and permanently superseded without extra GitHub requests
- **AND** starting `riposte watch` for a session closes any open hold belonging to that session as gone, while `riposte state` closes any expired open hold (>= 90 seconds without a heartbeat) for that session as gone

#### Scenario: Merge and approve_and_merge holds fail closed on ineligible or read-only permission

- **WHEN** a `Merge` or `ApproveAndMerge` hold is verified against a pull request whose repository `viewerPermission` is `Read` or `Triage`, or when a `Role::Reviewer` merge or `ApproveAndMerge` hold fails `viewer_can_land` (such as an author-landed member PR on a non-maintainer repository or an external PR with missing `viewerPermission`)
- **THEN** verification permanently supersedes the hold with `PlanChanged` both before enabling confirmation and during the final pre-`GO` re-check
- **AND** an `Approve` hold on the same pull request still verifies cleanly

### Requirement: Hold decision polling, final GitHub re-check, and cancellation

`riposte hold` MUST emit 30-second hold heartbeats, poll local decisions every 2 seconds, print `NOT YET` with any cleaned note on deferral, `STALE` with reason and updated state on invalidation, and `GONE` if ended, and on `SIGINT` or `SIGTERM` mark the hold gone and exit 130. Before printing `GO <40-char-sha>`, it MUST run a fresh prioritized read-only GitHub re-check and print `STALE` instead if the pull request changed.

#### Scenario: New commit between user confirmation and hold exit turns GO into STALE

- **WHEN** a user approves a verified hold and a new commit lands on GitHub before `riposte hold` emits `GO`
- **THEN** the final read-only GitHub re-check detects the new commit, marks the hold stale and superseded, prints `STALE` with the reason and updated state, and never prints `GO`

### Requirement: Workflow completion cleanup and deterministic exit codes

`riposte done <pr>` MUST clear per-role seen markers for the pull request, mark open holds gone, settle open or answered questions, clear active watching state on the linked session, and exit with code 0. Across all skill commands, Riposte MUST never mutate GitHub and MUST return exit code 0 on success, 1 on runtime error, 2 on invalid usage, 3 when GitHub sign-in is required, and 130 on interruption.

#### Scenario: Done clears workflow state and auth failures return exit code 3

- **WHEN** `riposte done acme/web-app#95` runs after an active workflow
- **THEN** seen markers, open holds, open questions, and active watching flags are cleared and the command exits with code 0
- **AND** any GitHub authentication failure during a skill command exits with code 3
