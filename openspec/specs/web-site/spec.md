# web-site Specification

## Purpose

Defines Riposte's public static website for `https://riposte.zunh.dev`: two-page TUI promotional walkthrough and searchable CLI manual, identical OS support and installation modules, single-source release version synchronization, manufactured demo media with reduced-motion fallbacks, progressive enhancement, and strict Cloudflare Workers Static Assets security headers.

## Requirements

### Requirement: Two-page promotional site and searchable manual

The static site MUST publish a promotional homepage at `/`, a searchable desktop, terminal and CLI manual at `/docs/`, and a dedicated `404.html` error page without rewriting missing paths to `/`. Both `/` and `/docs/` MUST present the desktop Inbox and terminal dashboard as two interfaces to the same local PRs, decisions and settings.

#### Scenario: Clean build emits the two canonical routes and error page

- **WHEN** the static site build completes from clean source inputs
- **THEN** the publish directory contains `index.html`, `docs/index.html`, and `404.html` with root-relative asset paths
- **AND** `404.html` omits canonical and social-card tags, includes `noindex`, and never echoes the requested path

#### Scenario: Exploring the two interfaces

- **WHEN** a visitor opens the promo page
- **THEN** they can inspect theme-matched native demo imagery and use the interactive terminal example
- **AND** a reader can reach the desktop guide from the homepage, manual navigation and local GUI search

### Requirement: Identical OS support and installation module on both pages

Both pages MUST offer the same supported platforms, four pinned installation methods, checksum checks before extraction and an offline demo. The homepage MAY summarize setup and link to full PATH, compiler, Windows issue and upgrade guidance in the manual. Identical commands and release URLs MUST use shared build inputs.

#### Scenario: Deep links and history select the matching install method

- **WHEN** a visitor opens either page at an installation method or returns via browser history
- **THEN** the requested method opens, an empty fragment or #install selects Installer and unrelated fragments preserve the current choice
- **AND** the support information and #demo remain visible

#### Scenario: Choosing a setup path

- **WHEN** a reader chooses between desktop and terminal
- **THEN** both pages distinguish the released terminal dashboard and CLI from the desktop source build and link to instructions for each
- **AND** the manual covers both demos, shared live setup, the Finish selector, Settings and how to return from the embedded terminal

### Requirement: Single-source release version synchronization and build validation

The site build MUST read the release version and `rust-version` from the workspace manifest, verify alignment with the installer's default version, and generate all release tags, archive download links, checksum links, raw installer commands, and Cargo tag commands from those values. The build MUST run offline with zero installed third-party packages and fail on version mismatch, duplicate IDs, unresolved template tokens, missing local targets, or unpaired media.

#### Scenario: Version mismatch or missing asset fails deterministic offline build

- **WHEN** the installer default version disagrees with the workspace version or a referenced media variant is missing
- **THEN** the offline site build exits non-zero without emitting an inconsistent publish tree
- **AND** running two clean builds against valid inputs produces byte-identical outputs

### Requirement: Authentic manufactured TUI media with reduced-motion fallbacks

Screenshots and recordings MUST use paired dark and light demo-mode renders with invented examples. The interactive preview MUST be identifiable as a simulation. The reply walkthrough MUST require explicit activation, offer a transcript and avoid playback when reduced motion is requested.

#### Scenario: User-initiated playback respects reduced motion and theme changes

- **WHEN** a visitor opens the walkthrough with reduced motion enabled
- **THEN** the transcript is available without requesting a video
- **AND** if playback is active, changing the theme, enabling reduced motion or hiding the tab stops playback
- **AND** the board remains usable without the recording

### Requirement: Progressive enhancement and accessible local controls

Every page MUST remain readable, navigable, selectable, and printable with JavaScript disabled. With JavaScript enabled, the site MUST provide a dark/light/system theme selector persisted only on explicit choice, HTTPS-gated copy buttons for safe commands, and manual-activation ARIA tabs for install methods and phone steps.

#### Scenario: Theme toggle and safe controls update without inline scripts

- **WHEN** a visitor switches between Dark, Light, and System themes or activates install and phone tabs
- **THEN** document polarity, paired `<picture>` candidates, and full-size links update immediately while preserving WCAG contrast minima
- **AND** explicit theme choices persist across pages without breaking no-JS defaults

### Requirement: Local manual search and active heading tracking

With JavaScript enabled, `/docs/` MUST provide local client-side search over rendered chapters, commands, fields, key names, and aliases with case and diacritic folding (such as `fleche` matching `Flèche`), exact-identifier ranking, polite result announcements, and Escape restoration without network requests or URL mutation.

#### Scenario: Manual search ranks identifiers locally without network traffic

- **WHEN** a reader searches `/docs/` for `agy`, `fleche`, `--session-id`, `respond_within`, `confirm_stop`, or `Windows`
- **THEN** matching section links rank exact commands and fields ahead of heading and body matches without issuing any network request or mutating the URL
- **AND** activating a result clears the filter, closes mobile contents, and focuses the destination heading

### Requirement: Strict Cloudflare Workers Static Assets security headers and SEO discovery

The publish output MUST emit a static `_headers` file with a single-line strict CSP (`default-src 'none'`, same-origin assets only, zero inline scripts/styles, `connect-src 'none'`), `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Permissions-Policy`, and HSTS, plus `robots.txt`, `sitemap.xml`, `favicon.svg`, and `og.png` (`1200×630`). Root `wrangler.jsonc` MUST configure Workers Static Assets.

#### Scenario: Published root passes strict static security and metadata invariants

- **WHEN** the generated publish directory and root `wrangler.jsonc` are inspected for headers, routing, and discovery files
- **THEN** `_headers` defines the exact single-line CSP and security headers, `wrangler.jsonc` serves `site/dist` with `404-page` on `riposte.zunh.dev`, HTML contains zero inline scripts, inline styles, or third-party resource URLs, and `sitemap.xml` lists only the two canonical production URLs

### Requirement: Interactive dashboard and agent handoffs

The homepage MUST provide a keyboard and pointer operated sample dashboard and independent examples of Attack, Defend and Flèche. Examples MUST use invented PRs, run entirely in the browser and allow a reset without side effects.

#### Scenario: Several sessions report to one dashboard

- **WHEN** a visitor selects sample PRs and starts the matching skills
- **THEN** each session has its own tab and the dashboard shows its progress
- **AND** reviewing a teammate’s PR leaves the merge to its author while a bot package update can be merged by the reviewer

### Requirement: Responsive manual navigation

The manual MUST offer chapter navigation and a current section outline that adapt to the available width. Local fonts MUST ship with their licenses and load only from the same origin.

#### Scenario: Reader navigates a subsection

- **WHEN** the current heading changes during scrolling or navigation
- **THEN** the chapter and active heading are indicated in the available navigation
- **AND** narrow screens provide chapter links through an accessible menu
