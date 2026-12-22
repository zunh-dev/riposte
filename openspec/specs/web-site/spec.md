# web-site Specification

## Purpose

Defines Riposte's public static website for `https://riposte.zunh.dev`: two-page TUI promotional walkthrough and searchable CLI manual, identical OS support and installation modules, single-source release version synchronization, manufactured demo media with reduced-motion fallbacks, progressive enhancement, and strict Cloudflare Workers Static Assets security headers.

## Requirements

### Requirement: Two-page TUI promotional site and searchable manual

The static site MUST publish a promotional homepage at `/`, a complete TUI and CLI manual at `/docs/`, and a dedicated `404.html` error page without rewriting missing paths to `/`. Both `/` and `/docs/` MUST document only the implemented terminal dashboard and CLI without presenting unbuilt future clients as shipped.

#### Scenario: Clean build emits the two canonical routes and error page

- **WHEN** the static site build completes from clean source inputs
- **THEN** the publish directory contains `index.html`, `docs/index.html`, and `404.html` with root-relative asset paths
- **AND** `404.html` omits canonical and social-card tags, includes `noindex`, and never echoes the requested path

### Requirement: Identical OS support and installation module on both pages

Both `/` and `/docs/` MUST render an identical installation module with a permanently visible support matrix covering macOS Apple Silicon (ARM64), Linux x86_64 and ARM64 (glibc), Cargo source builds (`Rust >= rust-version` and C compiler), and Windows unsupported status linking issue `#36`. It MUST expose `#installer`, `#mise`, `#manual` (SHA-256 check before extraction), `#cargo`, `PATH` and upgrade guidance, and a separate `#demo` section.

#### Scenario: Deep links and history select the matching install method

- **WHEN** a visitor opens `/` or `/docs/` with `#mise`, `#manual`, `#cargo`, `#installer`, `#install`, or no fragment, or navigates Back after activating `#cargo`
- **THEN** `#mise`, `#manual`, and `#cargo` reveal their respective methods, `#installer`, `#install`, or an empty fragment reveals Installer, and unrelated fragments preserve the active selection
- **AND** Back restores the prior panel without adding duplicate history entries, while the OS support matrix and `#demo` remain visible

### Requirement: Single-source release version synchronization and build validation

The site build MUST read the release version and `rust-version` from the workspace manifest, verify alignment with the installer's default version, and generate all release tags, archive download links, checksum links, raw installer commands, and Cargo tag commands from those values. The build MUST run offline with zero installed third-party packages and fail on version mismatch, duplicate IDs, unresolved template tokens, missing local targets, or unpaired media.

#### Scenario: Version mismatch or missing asset fails deterministic offline build

- **WHEN** the installer default version disagrees with the workspace version or a referenced media variant is missing
- **THEN** the offline site build exits non-zero without emitting an inconsistent publish tree
- **AND** running two clean builds against valid inputs produces byte-identical outputs

### Requirement: Authentic manufactured TUI media with reduced-motion fallbacks

All terminal screenshots and walkthrough recordings published by the site MUST originate from unmodified demo-mode renders using invented work examples (`acme/*`, `WEB`, `API`, `KIT`, Mina, Jonas, Aiko) in paired dark and light themes. The 12-second reply walkthrough video MUST load only on explicit user activation at desktop widths with static poster, standalone text transcript, and immediate fallback to static frames under `prefers-reduced-motion: reduce`, theme change, or media failure.

#### Scenario: User-initiated playback respects reduced motion and theme changes

- **WHEN** a visitor views the homepage board under `prefers-reduced-motion: reduce` or without clicking the walkthrough trigger
- **THEN** zero video bytes are requested and the static board image, full-size link, and text walkthrough remain accessible
- **AND** if playback starts on desktop and the user switches theme, hides the tab, or enables reduced motion, playback stops and the matching static board restores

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
