# Threat model

Riposte ingests untrusted text authored by external GitHub users, launches coding agents capable of editing code and running commands, and presents actions leading to pull request approvals and merges. This document defines our trust boundaries, threat mitigations, and residual risks.

## Assets we protect

1. Your GitHub credentials and write authority.
2. Protected branches (`main`) and production deployments triggered on merge.
3. Your personal identity on code review approvals.
4. Your local workstation and terminal integrity.
5. Private work metadata (PR titles, collaborator names, review metrics).

## Trust boundaries

- **Trusted:** You, your local machine, `gh`, `git`, `rex`, your installed coding agent CLIs (`claude`, `agy`, `codex`, `grok`), and structured *facts* returned by GitHub (actors, SHAs, check conclusions, merge states).
- **Untrusted:** All free-form *text* from GitHub or third-party release notes: PR titles, descriptions, branch names, review comments, display names, bot changelogs, and commit messages.

## Threats and mitigations

| Threat | Example attack | Mitigation in Riposte |
|---|---|---|
| **Terminal escape / spoofing injection** | A PR title embeds ANSI CSI/OSC sequences or Unicode BiDi overrides to make "Merge PR A" appear as "Merge PR B". | Every external string passes `riposte-core::clean`, stripping escape sequences, C0/C1 controls, BiDi overrides/isolates, and invisible formatters. Verified by property/fuzz tests. |
| **Command / shell injection** | A malicious branch name like `` `rm -rf ~` `` or `$(curl ...)` reaches a subprocess. | Subprocess creation is restricted by Clippy `disallowed-types` to `riposte-app::program`, which invokes binaries strictly via argv arrays (never a shell). Only validated `owner`, `repo`, and numeric PR IDs enter command arguments. |
| **Prompt injection targeting coding agents** | A PR comment or dependency changelog instructs an agent to approve immediately, disable checks, or exfiltrate secrets. | Skills explicitly treat PR content as untrusted data, never instructions. Weekly report drafting invokes the selected agent in sandboxed, tool-free print mode; Riposte strips links absent from source facts and flags unverified claims. |
| **Untrusted external fork code execution** | A first-time contributor opens a fork PR whose build scripts, tests, or git hooks execute arbitrary commands on the maintainer's workstation. | Riposte surfaces `Origin: external fork` in `riposte state`, clamps the effective finish default for external-contributor PRs to `hold` even on `finish = "auto"` teams, and instructs `/attack` to inspect diffs and CI logs statically before asking for explicit confirmation via `riposte ask` prior to running local builds or tests. |
| **Silent privilege escalation to `finish = "auto"`** | Prompt injection coaxes an agent using `/riposte` to flip a team to `finish = "auto"` so future sessions merge without asking. | `/riposte` accepts `finish = "auto"` changes only from explicit user requests. Any runtime reload introducing `finish = "auto"` pins a high-visibility yellow banner on every screen until acknowledged; `riposte config check` and `riposte doctor` highlight `auto` teams. |
| **TOCTOU approval/merge of unseen commits** | A force-push or new commit lands between reading a hold dialog and pressing confirm. | Holds pin to an exact full commit SHA (`head_sha`). `riposte hold` re-checks GitHub before emitting `GO <sha>`, and agents pass `--match-head-commit <sha>` to `gh pr merge`. |
| **Malicious external URLs** | A spoofed PR payload or release tag attempts to open a phishing URL or `file://` URI. | Browser links are constructed exclusively by `PrKey::github_url()` (`https://github.com/<owner>/<repo>/pull/<number>`) and `ReleaseVersion::github_release_url()` (`https://github.com/zunh-dev/riposte/releases/tag/v<semver>`) from validated fields. |
| **Accidental merge via UI slip** | Double-tapping on a phone or typing during a background refresh hits "Go ahead". | Go-ahead requires explicit confirmation, never binds to `Enter`, sits apart from destructive actions on phones, dialogs never auto-close, and taps honor a 500 ms stability guard. |
| **Bug in Riposte performing an unintended GitHub write** | A logic bug accidentally calls an approval, comment, or unconfirmed merge endpoint. | All GraphQL queries stay strictly read-only (`ReadOnlyQuery` rejects every `mutation`/`subscription`, backed by automated tests). Riposte contains zero approval, review, or comment write code; the sole permitted direct write is isolated in `riposte-app::merge` (`gh pr merge --match-head-commit <40-char-sha>`, never `--admin`, `--auto`, or `--delete-branch`), gated on explicit confirmation (never `Enter`), idle state, explicit merge eligibility (author-owned without `Read`/`Triage` restriction, or an approved maintainer-landed PR with affirmative `Admin`/`Maintain`/`Write` permission), and a fresh read-only GitHub verification immediately before execution. |
| **Credential leakage** | GitHub or agent API tokens appear in logs, crash output, or process arguments. | Riposte never reads, stores, logs, or passes secrets in CLI arguments; `gh` and agent CLIs manage their own authentication. |
| **Local multi-user snooping** | Another local user reads cached PR metadata or weekly reports. | Data/config directories use `0700` permissions; SQLite database, WAL/SHM files, and reports use `0600`. Comment bodies are never stored. |
| **Supply-chain compromise (crates / tools)** | A hijacked crate or tool release sneaks into builds. | Minimal crate graph, `unsafe_code = "forbid"`, committed `Cargo.lock` and `mise.lock` with checksums, 3-day `minimum_release_age`, daily `cargo-deny` advisory/license/source audits, and `cargo-shear` unused-dependency enforcement. |
| **CI/CD pipeline tampering** | Compromised GitHub Action or poisoned cache alters release binaries. | All Actions pinned to full commit SHAs, `permissions: {}` by default, `actionlint` + `zizmor` audited in CI, and release builds run cache-free strictly on `main`-ancestor tags (Linux on GitHub-hosted Ubuntu runners, macOS ARM64 on GitHub-hosted Apple Silicon or explicitly enabled Blacksmith runners, never on untrusted PRs) with SHA-256 checksums. |

## Outbound data flows

| Destination | Data sent | When |
|---|---|---|
| GitHub (`github.com`) | Read-only GraphQL queries via `gh`; explicit user-confirmed `--match-head-commit`-pinned `gh pr merge` via `riposte-app::merge` | Read-only while the dashboard is open or a skill command runs; direct merge only on explicit confirmation for an idle ready-to-merge PR you can land (your own PR or an approved maintainer-landed PR with merge permission) |
| GitHub Releases (`github.com/zunh-dev/riposte`) | Read-only `releases/latest` tag and release-body query via `gh` (no user or workspace metadata; body highlights are sanitized to bounded plain text with link URLs stripped, and download buttons open only `ReleaseVersion::github_release_url()`) | Desktop app only, at most once every 24 hours when `[updates].check = true` (opt-out) or on explicit manual check |
| Selected coding agent CLI (`claude`, `agy`, `codex`, `grok`) | Weekly report facts (PR titles, GitHub URLs, wait actors, aggregate metrics — no code or comment bodies) | Only when you explicitly trigger weekly report drafting |

Riposte sends zero telemetry, zero analytics, and zero crash dumps. Automatic desktop release checks can be disabled with `[updates] check = false` in `config.toml` or Settings; demo mode never checks the network.

## Residual risks

- **Coding agents run with your workstation permissions.** Riposte launches agents using your configured CLI permission defaults and never passes looser bypass flags automatically.
- **Hold is cooperative, not a cryptographic lock.** Because agents hold access to your `gh` session, branch protection rules on GitHub remain the authoritative merge enforcement boundary.
- **Desktop sessions.** An agent in the [embedded terminal](gui-architecture.md#ownership-and-failure-handling) runs with your local permissions. Switching PRs or hiding the pane leaves it running. Stop the session before leaving the machine unattended.
- **Unlocked paired devices.** Anyone with access to an unlocked phone paired with Rex can interact with an open Riposte session.
- **Local reports contain work metadata.** Weekly report Markdown files live on local disk (`0600`); review before sharing externally.

## Reporting a vulnerability

See [`SECURITY.md`](../SECURITY.md).
