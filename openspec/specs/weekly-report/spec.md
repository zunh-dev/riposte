# weekly-report Specification

## Purpose

Defines Riposte's last-working-day weekly report reminder, sandboxed tool-free agent drafting with deterministic facts-only fallback, automated fact-checking, hand-edit-safe local persistence, and safe report opening.

## Requirements

### Requirement: Last-working-day report reminder and clearance

Riposte MUST find the user's last working day of the current ISO week from configured working days and days off (shifting earlier when the normal final working day is off) and show `Time to draft your weekly report.` starting 3 hours before daily working-hours end. Visiting Week or writing a report for that week MUST clear the reminder for that week.

#### Scenario: Reminder shifts when Friday is a day off and clears on Week visit or write

- **WHEN** working hours are `09:00-17:00` Monday through Friday and Friday is listed in days off
- **THEN** the reminder activates at 14:00 on Thursday and clears once the user visits Week or writes the report for that week

### Requirement: Sandboxed tool-free print mode with deterministic fallback

Weekly report drafting MUST compute all facts deterministically first and invoke the report agent ONLY when verified tool-free print mode is supported (Claude Code only, inside a fresh empty `0700` temp directory with a 45-second timeout). Unsupported agents (`Antigravity`, `Codex`, `Grok`), missing binaries, auth errors, non-zero exits, empty output, or 45-second timeouts MUST deterministically save clean facts-only Markdown with `Agent unavailable. Facts saved.`.

#### Scenario: Unsupported providers and timeouts fall back deterministically to clean facts

- **WHEN** the report agent is `Antigravity`, `Codex`, or `Grok`, or when `Claude` times out after 45 seconds or exits non-zero
- **THEN** Riposte writes the clean four-section facts-only Markdown file locally without running unsafe tools and reports `Agent unavailable. Facts saved.`

### Requirement: Automated verification of pull requests, links, numbers, and omissions

Before saving agent prose, Riposte MUST strip control/escape sequences and check every pull request reference (`owner/repo#N`, `#N`), URL, and numeric or spelled-out English number against the source facts. Unauthorized URLs MUST be stripped, unknown pull requests or unverified numbers MUST be visibly marked for review (`Check marked claims`), and omitted source pull requests or headline metrics MUST be appended.

#### Scenario: Unauthorized links stripped, hallucinated numbers marked, and omitted facts appended

- **WHEN** an agent draft includes an unauthorized external URL, an unknown pull request reference, a hallucinated spelled-out number such as `twelve`, and omits a shipped pull request from the input facts
- **THEN** the saved report strips the unauthorized URL, visibly marks the unknown pull request reference and `twelve` for review, appends the omitted shipped pull request, and reports `Check marked claims`

### Requirement: Local user-only persistence with SHA-256 hand-edit protection

Weekly reports MUST save exclusively inside the local reports directory (`0700` dir, `0600` files, rejecting symlinks) and MUST NEVER be sent externally. Re-running for the same week MUST replace `YYYY-WNN.md` in place only when its SHA-256 digest matches the last saved digest for that exact path; hand-edited or untracked files MUST be preserved by writing the next versioned file (`YYYY-WNN-2.md`, `YYYY-WNN-3.md`, ...).

#### Scenario: Untouched report replaces in place while hand-edited report preserves user edits

- **WHEN** a user generates a report for `2026-W51`, regenerates it untouched, then edits `2026-W51.md` by hand and regenerates again
- **THEN** the first regeneration replaces `2026-W51.md` in place with `0600` permissions, and the second preserves the hand-edited `2026-W51.md` while writing `2026-W51-2.md`

### Requirement: Safe local opening and CLI/TUI report workflow

Opening a saved report MUST canonicalize and verify that the target is a regular file strictly inside the reports directory, rejecting path traversal or escaping symlinks before launching the OS opener without a shell. `riposte week [YYYY-WNN] --report [--json] [--demo]` MUST run the full local pipeline. The Week screen MUST display all five report states (`Not written yet`, `Writing locally`, `Draft saved`, `Check marked claims`, `Agent unavailable. Facts saved.`), filename, and `Open report`.

#### Scenario: Traversal rejected on open and Week UI reflects report lifecycle states

- **WHEN** an open request targets a path escaping the reports directory versus a valid saved report, or a user triggers report writing from the Week screen
- **THEN** the escaping path is refused without launching an opener, valid local reports open cleanly, and the Week screen transitions non-blockingly through `Writing locally` to the final saved status with `Open report` enabled

### Requirement: WSL 2 local report opening fallback

On Linux under WSL 2, after canonical containment verification passes, opening a saved local report MUST pass argv-only commands without a shell: try `wslview <path>` when available, else convert the contained path via `wslpath -w` and launch Windows `explorer.exe` (accepting exit status 0 or 1), falling back to `xdg-open <path>` when available.

#### Scenario: WSL 2 opens a contained local report via wslpath and explorer.exe

- **WHEN** Riposte opens a verified local report inside the reports directory on Linux under WSL 2 without `wslview`
- **THEN** Riposte converts the canonical path with `wslpath -w` and launches Windows `explorer.exe` via argv, treating exit status `0` or `1` as success

#### Scenario: Traversal and symlink escapes are rejected before any WSL opener runs

- **WHEN** an open request on Linux under WSL 2 targets a path escaping the reports directory or a symlink pointing outside it
- **THEN** Riposte refuses the open request without running `wslview`, `wslpath`, `explorer.exe`, or `xdg-open`
