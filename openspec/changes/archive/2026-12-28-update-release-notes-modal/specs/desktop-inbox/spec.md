# Spec Delta

## MODIFIED Requirements

### Requirement: Read-only desktop update checker

When `[updates].check` is enabled in live mode, the desktop SHALL perform a read-only release check at most once every 24 hours and support an explicit **Check for updates** action. When a newer stable release exists, the desktop SHALL show a dismissible update notification with a sanitized preview and a dedicated **What's new** modal showing bounded plain-text highlights (up to 8 items) and opening only the validated GitHub release URL. Demo mode MUST NOT perform network checks.

#### Scenario: Newer release displays dismissible banner with validated release link

- **WHEN** a live release check discovers version `0.8.0` while running `0.7.2` with release notes containing a summary, `## What’s new` bullets, and install instructions
- **THEN** the desktop shows a dismissible update notification naming `0.8.0` with a sanitized preview and a **What's new** action
- **AND** selecting **What's new** opens a dedicated scrollable modal showing the summary and bounded plain-text highlights (up to 8 items, stripping terminal control characters, bidi overrides, and untrusted Markdown link URLs) with **Download on GitHub** opening only `https://github.com/zunh-dev/riposte/releases/tag/v0.8.0`
- **AND** malformed or untrusted release tags are ignored

#### Scenario: Missing or boilerplate-only release body falls back cleanly

- **WHEN** a newer release has an empty body or contains no extractable summary or highlights
- **THEN** the update notification falls back to `"A newer stable desktop release is ready to view on GitHub."`
- **AND** opening the **What's new** modal displays a plain fallback notice alongside the validated **Download on GitHub** action

#### Scenario: Update check respects opt-out and 24-hour throttle

- **WHEN** `[updates].check` is `false` or a check with evaluated release notes completed fewer than 24 hours ago
- **THEN** automatic startup update checks are skipped while cached release highlights remain available offline and manual checking remains available in Settings
- **AND** demo mode never performs network update requests
