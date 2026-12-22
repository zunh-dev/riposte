## MODIFIED Requirements

### Requirement: Strict Cloudflare Workers Static Assets security headers and SEO discovery

The publish output MUST emit a static `_headers` file with a single-line strict CSP (`default-src 'none'`, same-origin assets only, zero inline scripts/styles, `connect-src 'none'`), `Referrer-Policy: no-referrer`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Permissions-Policy`, and HSTS, plus `robots.txt`, `sitemap.xml`, `favicon.svg`, and `og.png` (`1200×630`). Root `wrangler.jsonc` MUST configure Workers Static Assets.

#### Scenario: Published root passes strict static security and metadata invariants

- **WHEN** the generated publish directory and root `wrangler.jsonc` are inspected for headers, routing, and discovery files
- **THEN** `_headers` defines the exact single-line CSP and security headers, `wrangler.jsonc` serves `site/dist` with `404-page` on `riposte.zunh.dev`, HTML contains zero inline scripts, inline styles, or third-party resource URLs, and `sitemap.xml` lists only the two canonical production URLs
