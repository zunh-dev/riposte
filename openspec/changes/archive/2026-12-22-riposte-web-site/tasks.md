# Tasks

## 1. Manufactured TUI media assets

- [x] 1.1 Capture real `DemoBackend` + Ratatui `TestBackend` styled cell buffers for `phone-not-yet` (42×24), `phone-week` (42×24 after 3,001 ms timer expiry), and the 5 keyframes of the 12-second `answer` reply walkthrough (120×36), verifying cell output against golden snapshots and demo state assertions.
- [x] 1.2 Render and check in dark/light 2× Retina PNG files (`phone-not-yet`, `phone-week`), Rec. 709 H.264 High 12 fps MP4 files (`answer-dark.mp4`, `answer-light.mp4`), custom `favicon.svg`, and `og.png` (`1200×630`) under `site/src/media/`, verifying pixel dimensions, visual fidelity, and file-size caps.

## 2. Zero-dependency static site builder and version sync

- [x] 2.1 Implement `site/build.mjs`, `site/.gitignore`, `site/src/_headers`, and shared templates (`site/src/shared/`) reading `version` and `rust-version` from `Cargo.toml`, validating alignment with `scripts/install.sh`, and emitting deterministic output in `site/dist/`.
- [x] 2.2 Add automated build and verification checks inside `site/build.mjs` (and a test runner `site/test.mjs`) validating determinism across repeated clean builds, version-mismatch failure, unique IDs, internal/fragment link integrity, paired media coverage, strict CSP compliance (zero inline scripts/styles), and compressed transfer budgets.

## 3. Copywriting, styling, and progressive enhancement

- [x] 3.1 Author the design-token CSS (`site/src/assets/site.css`) implementing Dark and Light terminal-derived palettes, verified WCAG contrast ratios, responsive 12/8/1-column Home and 3-column/stacked Docs grids, forced-colors support, reduced-motion rules, and print styles.
- [x] 3.2 Author the homepage (`site/src/home.html`) with Neon Extra copy covering what Riposte is, shared OS support and install methods, offline demo, the 7 numbered TUI/CLI walkthrough stops, manufactured media (`<picture>`, user-initiated video, phone step switcher), and manual links.
- [x] 3.3 Author the complete TUI and CLI manual (`site/src/docs.html`) and `site/src/404.html` covering Install, Demo, First run, Board, Agents, Workflows, Decisions, Phone/Rex, Alerts, Week & reports, full Configuration reference, all 57 Keymap bindings, all 18 CLI commands + TOML schemas + exit codes, Security, and Troubleshooting.
- [x] 3.4 Implement progressive-enhancement scripts (`theme.js`, `site.js`, `docs.js`) for pre-paint theme selection, HTTPS-gated safe command copy, ARIA manual-activation tabs with URL fragment/history restoration, user-initiated video playback with reduced-motion/theme guards, and local diacritic-folding manual search + active-heading spy.

## 4. Verification, review, and repository integration

- [x] 4.1 Run independent review with Astra 6.3 Medium across generated HTML/CSS/JS, media assets, copy accuracy, accessibility, and Cloudflare Pages compliance, and resolve all proved findings.
- [x] 4.2 Wire `mise.toml` / `.gitignore` / documentation references cleanly if needed and verify `node site/build.mjs`, `node site/test.mjs`, `mise run check`, and `mise run audit` all pass.

## Workflow follow-up

- Archive the completed `riposte-web-site` OpenSpec change into `openspec/specs/` before finalizing the pull request.
- Update GitHub issues `#38` and `#39` and open the pull request closing both.
