# Design

## Context

See [proposal.md](proposal.md) for motivation and scope, [`docs/architecture.md`](../../../../docs/architecture.md) for the spike `#8` multi-agent capability matrix and subprocess boundary, and [`docs/security.md`](../../../../docs/security.md) for prompt-injection and local file permission invariants.

## Goals / Non-Goals

**Goals:**

- Guarantee that untrusted GitHub PR titles and waiting summaries can never execute coding-agent tools or smuggle terminal escapes, unauthorized links, or unverified metrics into saved local Markdown reports.
- Keep `LiveBackend`'s actor loop, hold/question decisions, and 2-second shutdown flush completely non-blocking while report generation runs (up to 45 s) on a cancellable background task.
- Guarantee race-free `0600` local file saving with SHA-256 hand-edit protection (`YYYY-WNN-2.md`, ...) and strict canonical path containment on `OpenReport`.

**Non-Goals:**

- Sending, uploading, or posting weekly reports to GitHub, Slack, email, or any remote service.
- Enabling print-mode report drafting on providers without a verified hard tool-disable flag (`agy`, `codex`, `grok`).

## Decisions

### Sandboxed empty `0700` temporary working directory without new dependencies

`crates/riposte-app/src/report.rs` creates an isolated empty `0700` directory under `std::env::temp_dir()` using exclusive atomic creation (`DirBuilderExt::mode(0o700)` on Unix) wrapped in an RAII `Drop` guard that removes the directory on exit or cancellation. `ClaudeAdapter::build_print_report_spec` runs exclusively via `ProgramRunner` (`SystemProgramRunner` strips `OSC7577_TOKEN` and enforces `PRINT_REPORT_TIMEOUT = 45 s`). Providers with `supports_print_report == false` bypass subprocess execution entirely and produce clean facts-only Markdown immediately.

### Pure automated fact-checker (`verify_report_draft`)

The fact-checker sanitizes prose with `riposte_core::clean::clean_multiline`, builds exact allowlists from the structured `WeeklyReportFacts` (PR slugs, bare PR numbers, canonical `PrKey::github_url()` URLs, and allowed numeric values including percentages, decimals, and rounded display metrics), then scans the draft to:

1. Strip every unauthorized URL (`http://`, `https://`, markdown link targets, autolinks) and record `NeedsReview`.
2. Mark any unknown PR reference (`owner/repo#N` or `#N`) visibly for review and record `NeedsReview`.
3. Parse both numeric literals (integers, decimals, comma-grouped numbers, ratios, percentages) and spelled-out English numbers (cardinals `zero`..`twenty`, tens `thirty`..`ninety`, compounds `twenty-one`..`ninety-nine`, scale words `hundred`/`thousand`, ordinals `first`/`second`/..., multipliers `once`/`twice`/`thrice`) and mark any value outside the source allowlist for review.
4. Append a clean `## Verified facts (appended)` section for any source shipped, reviewed, or stuck PR or headline metric omitted from the agent prose.

### Race-free SHA-256 hand-edit protection and safe opener

Writes serialize under a `0600` sibling lock file (`File::lock()`), reject symlinked reports directories or target files, compare the on-disk file's `sha256_hex` against the `reports` row for the exact matching path, replace atomically in place only when untouched, and otherwise allocate the next unused versioned filename (`YYYY-WNN-2.md`, `YYYY-WNN-3.md`, ...) atomically via exclusive creation/hard-link staging. `open_saved_report` canonicalizes both the reports root and target file, verifying containment inside the reports root and regular-file status before invoking `open` (macOS) or `xdg-open` (Linux) via `ProgramRunner`.

### Rust-specific concerns

- **Async actor responsiveness:** `UserAction::WriteReport` immediately publishes `ReportStatus::Writing` and spawns generation on a child task tied to `network_cancel`, publishing the final `ReportSnapshot` and clearing the reminder upon completion without stalling decisions or shutdown.
- **Unicode & control stripping:** Every generated or verified report passes `clean_multiline` so zero ANSI/OSC/BiDi/C0 controls can ever be persisted or printed by `riposte week --report`.
- **Zero `unsafe` & strict lints:** Zero `unsafe`, zero `unwrap`/`expect`/`panic` in production code, and zero `Cargo.toml` changes.

## Risks / Trade-offs

- **False positives on prose numbers:** Including all headline counts, percentages, rounded hour/round displays, week number, and calendar day/year numbers from the week header in the numeric allowlist prevents flagging legitimate header references while still catching hallucinated PR counts, hours, percentages, or spelled-out counts.
