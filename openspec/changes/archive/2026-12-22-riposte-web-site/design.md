# Design

## Context

See `proposal.md` for motivation and [`docs/site-design.md`](../../../../docs/site-design.md) for the complete Astra 6.3 visual, copy, media, interaction, and Cloudflare Pages specification (GitHub issue `#38`). Shared workspace boundaries and release scripts are defined in [`docs/architecture.md`](../../../../docs/architecture.md).

## Goals / Non-Goals

**Goals:**

- Build a deterministic, zero-dependency static site (`node site/build.mjs` → `site/dist/`) using Node 24 already pinned in `mise.toml`.
- Keep all copy, OS support matrices, CLI flags, configuration keys, and keymaps 100% aligned with `v0.4.2` without duplicating version literals outside `Cargo.toml` and `scripts/install.sh`.
- Manufacture missing paired dark/light media (`phone-not-yet`, `phone-week`, `answer.mp4`, `og.png`) directly from real `DemoBackend` + `UiState` + Ratatui `TestBackend` frames via macOS CoreGraphics/CoreText/AVFoundation, reusing all 12 `docs/assets/*.png` originals byte-for-byte.
- Enforce strict CSP (`script-src 'self'; style-src 'self'; connect-src 'none'`), zero third-party runtime assets, WCAG contrast >= 5.0:1 / >= 4.5:1, and full no-JS usability.

**Non-Goals:**

- Introducing npm packages, web frameworks, external font CDNs, analytics, or Cloudflare Pages Functions.
- Generating media during Cloudflare CI builds (checked-in manufactured source assets live in `site/src/media/`).
- Documenting or marketing the unbuilt future desktop GUI client.

## Decisions

1. **Zero-dependency Node 24 static assembler (`site/build.mjs`):**
   - *Choice:* Pure ESM Node script using `node:fs`, `node:path`, and `node:crypto` to parse `Cargo.toml` (`version`, `rust-version`), assert agreement with `scripts/install.sh`, expand shared HTML partials (`install`, `demo`, `head`, `header`, `footer`, `picture`), generate `robots.txt` and `sitemap.xml`, copy `docs/assets/*.png` and `site/src/media/*` into `site/dist/assets/`, and run strict post-build verification checks (duplicate IDs, unresolved tokens, missing local targets/fragments, paired dark/light media completeness, CSP inline-code check, and compressed size budgets).
   - *Alternative considered:* Static site generator (Astro/Hugo/Zola) — rejected to avoid toolchain/supply-chain sprawl and keep `mise run audit` spotless.

2. **Reproducible real-TUI media pipeline:**
   - *Choice:* Export styled cell frames directly from a Rust test/helper running `DemoBackend` + `UiState::render_at` + Ratatui `TestBackend` (matching golden snapshots and including the 3,001 ms `expire_timers` step for `phone-week` and 5 keyframes for the 12-second `answer` film), then render crisp 2× Retina sRGB PNG files and Rec. 709 H.264 High MP4 files (`12 fps`, 144 frames, sync keyframes at cuts, fast-start moov) with Swift CoreGraphics/CoreText/AVFoundation using the exact Menlo 30 px / 18×36 cell metrics of `docs/assets/*.png`.
   - *Alternative considered:* Screen-recording a live terminal window or faking HTML terminals — rejected because real `TestBackend` rendering guarantees pixel-exact dark/light parity, zero OS prompt leaks, and reproducible framing.

3. **Separate Cloudflare Pages release publication gate:**
   - *Choice:* Configure Cloudflare Pages with `main` as production branch, `node site/build.mjs`, output `site/dist`, **automatic production branch deployments disabled**, and branch previews enabled (with `noindex` when `CF_PAGES_BRANCH` is non-production or `SITE_PREVIEW=1`).
   - *Rationale:* Release binaries and `checksums.txt` publish only after a Git tag triggers `.github/workflows/release.yml`, so disabling automatic production deploys prevents merging a version bump from publishing broken download links prematurely.

4. **Strict CSP with tiny same-origin head theme script:**
   - *Choice:* Load `/assets/theme.js` synchronously in `<head>` (strictly <= 1 KiB gzipped) to apply any stored `riposte.theme` before first paint without inline `<script>` or inline `style="..."` attributes, while deferring `/assets/site.js` and `/assets/docs.js`.

## Risks / Trade-offs

- **Media binary weight in Git:** Checking in `answer-{dark,light}.mp4` + 4 new PNG files + `og.png` adds ~1.5–2 MiB to the repository → Keep MP4 files tightly encoded (12 fps constant, clean H.264 High CRF/bitrate well below the 1,536 KiB per-theme cap) and PNG images compressed cleanly within per-file caps.
- **Version drift across future releases:** Manual edits to site templates could introduce hardcoded `0.4.2` strings → `site/build.mjs` derives all release strings strictly from `Cargo.toml` and verifies `scripts/install.sh` matches, failing fast on drift or leftover version literals.
- **Client-side docs search drift:** Hand-maintained search JSON can drift from headings → Build the search index automatically at build time in `site/build.mjs` directly from the rendered `/docs/` sections, headings, commands, fields, key names, and explicit alias list.
