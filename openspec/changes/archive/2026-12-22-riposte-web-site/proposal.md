# Proposal

## Why

Riposte's terminal dashboard and CLI (`v0.4.2`) are shipped with verified macOS and Linux binaries, but there is no dedicated public website where a developer can immediately see a real terminal board, check supported operating systems, install or try `riposte --demo`, and read a complete searchable manual.

## What Changes

- Introduce a zero-dependency static site builder (`site/build.mjs`) and source tree (`site/src/`) generating a Cloudflare Pages publish directory (`site/dist/`) for `https://riposte.zunh.dev`.
- Publish two primary pages sharing a single-source OS support and installation module:
  - `/` — focused promotional walkthrough of Riposte's implemented TUI and CLI (`v0.4.2`), covering triage, multi-agent workflows, calling you in, commit-pinned go-ahead, Rex phone usage, Week metrics/reports, and security boundaries.
  - `/docs/` — complete, locally searchable TUI and CLI manual with persistent index, deep links for every chapter, setting, keybinding, and command, plus print stylesheet.
- Publish `404.html`, `_headers` (strict single-line CSP and security headers), `robots.txt`, `sitemap.xml`, `favicon.svg`, and `og.png`.
- Manufacture genuine dark/light TUI media directly from `DemoBackend` + Ratatui `TestBackend`: two new phone still pairs (`phone-not-yet`, `phone-week`), one user-initiated 12-second H.264 MP4 reply walkthrough (`answer`) with static poster and transcript, and a `1200×630` social card (`og.png`), while reusing all 12 existing PNG captures from `docs/assets/`.
- Derive release version and `rust-version` from `Cargo.toml` and verify alignment with `scripts/install.sh` at build time so `scripts/bump-version.sh` keeps the site synchronized without duplicated version constants.

## Capabilities

### New Capabilities

- `web-site`: Static promotional homepage, searchable TUI/CLI manual, manufactured demo media, single-source release version sync, progressive enhancement, and Cloudflare Pages security/routing contract for `https://riposte.zunh.dev`.

### Modified Capabilities

<!-- None -->

## Impact

- Adds `docs/site-design.md` (issue `#38`) and `site/` (`build.mjs`, `src/`, `.gitignore`, reproducible media generator/manifest) for issue `#39`.
- Adds zero Cargo or npm third-party dependencies; uses Node 24 already pinned in `mise.toml`.
- Reuses `docs/assets/*.png` byte-for-byte during build; ignores generated `site/dist/` in Git.
- Closes GitHub issues `#38` and `#39`.
