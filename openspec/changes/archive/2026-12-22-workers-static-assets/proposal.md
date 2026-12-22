# Proposal: Cloudflare Workers Static Assets deployment

## Why

Cloudflare marks Pages as a legacy workflow in its dashboard and directs new static sites to **Cloudflare Workers Static Assets** and **Workers Builds** (tracked in GitHub issue `#41`).

## What Changes

- Add root `wrangler.jsonc` configuring a static-assets-only Worker (`name: "riposte"`, `assets.directory: "./site/dist"`, `html_handling: "auto-trailing-slash"`, `not_found_handling: "404-page"`, `workers_dev: false`, `preview_urls: true`, `previews: {}`, and `routes` binding `riposte.zunh.dev` as a custom domain).
- Extend `site/build.mjs` to detect `WORKERS_CI=1` and non-`main` `WORKERS_CI_BRANCH` for preview `noindex, nofollow` while preserving `CF_PAGES` fallback support.
- Validate `wrangler.jsonc` and Workers CI preview/production builds in `site/test.mjs`.
- Update `site/README.md`, `site/src/docs.html`, `docs/site-design.md`, and `openspec/specs/web-site/spec.md` for Workers Static Assets and staged production version promotion (`npx -y wrangler@4 versions upload`).
