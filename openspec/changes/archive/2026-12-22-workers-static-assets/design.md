# Design: Cloudflare Workers Static Assets deployment

## Static-assets-only Worker

`wrangler.jsonc` omits `main` so Cloudflare serves `site/dist/` purely through the static asset pipeline with zero Worker JS execution, zero telemetry (`observability` omitted), native `site/dist/_headers` evaluation, clean `/docs/` routing (`auto-trailing-slash`), and true HTTP 404 responses via `404.html` (`not_found_handling: "404-page"`).

## Preview isolation and staged release promotion

- `"workers_dev": false` disables production `*.workers.dev` exposure while `"preview_urls": true` and `"previews": {}` enable branch previews via `npx -y wrangler@4 preview`.
- `site/build.mjs` sets `IS_PREVIEW` whenever `WORKERS_CI=1` and `WORKERS_CI_BRANCH` is non-empty and not `main`, emitting `<meta name="robots" content="noindex, nofollow">` with canonical production URLs.
- Ongoing `main` builds use `npx -y wrangler@4 versions upload` so a pre-tag version bump stages an immutable production version without overwriting live `riposte.zunh.dev` until GitHub Release assets are verified and promoted.
