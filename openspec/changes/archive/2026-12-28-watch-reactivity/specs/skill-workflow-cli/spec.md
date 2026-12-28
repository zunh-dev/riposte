## MODIFIED Requirements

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
