# Riposte website (`riposte.zunh.dev`)

Zero-dependency static site for Riposte’s desktop Inbox, terminal dashboard and CLI, designed in [`docs/site-design.md`](../docs/site-design.md) (issues [#38](https://github.com/zunh-dev/riposte/issues/38), [#39](https://github.com/zunh-dev/riposte/issues/39), and [#41](https://github.com/zunh-dev/riposte/issues/41)).

## Local build and verification

Requires Node 24 (already pinned in [`mise.toml`](../mise.toml)) with no `npm install`:

```sh
node site/build.mjs
node site/test.mjs
```

Generated output lives in `site/dist/` (ignored by Git). Release version and minimum Rust version are read directly from [`Cargo.toml`](../Cargo.toml) and verified against [`scripts/install.sh`](../scripts/install.sh).

The builder copies the [desktop mark](../crates/riposte-gui/assets/Riposte.svg) and [paired screenshots](../docs/assets/) from the repository. Capture the native Inbox with `mise run gui-dev -- --demo` at the default window size in each theme. Use sample PRs only. See the [shot list](../docs/site-design.md#shot-list) for filenames, dimensions and file limits.

Check `/#desktop`, `/#terminal` and `/docs/#desktop` locally. Start with a fresh page on a phone and on a wide screen, then switch tabs, change themes and navigate back. Check that the release links install the CLI and the desktop guide covers standalone packages, macOS `xattr`, and source builds.

## Cloudflare Workers Static Assets configuration

Deployment is configured in [`wrangler.jsonc`](../wrangler.jsonc) at the repository root (static assets only—no Worker script, `html_handling: "auto-trailing-slash"`, `not_found_handling: "404-page"`, `workers_dev: false`, `preview_urls: true`, `previews: {}`, and `routes` binding `riposte.zunh.dev` as a custom domain):

- **Project name:** `riposte` (matches `name` in `wrangler.jsonc`)
- **Production branch:** `main`
- **Root directory:** `/` (repository root)
- **Build command:** `node site/build.mjs`
- **Deploy command:** `npx -y wrangler@4 deploy` (auto-publishes `main` directly to `riposte.zunh.dev`)
- **Preview command:** `npx -y wrangler@4 preview` (keep **Enable Preview builds** on; non-`main` branches receive `WORKERS_CI=1` and emit `<meta name="robots" content="noindex, nofollow">` while preserving production canonicals)
- **Build variable:** `NODE_VERSION=24.22.1`
- **Host features to keep disabled on `riposte.zunh.dev`:** Cloudflare Web Analytics, injected third-party scripts, Rocket Loader, Auto Minify, Email Address Obfuscation, and Polish/Mirage media rewriting (so the strict `_headers` CSP and byte-exact Retina screenshots stay intact)

## Release publication procedure

1. Merge the version bump to `main` and push the signed release tag so `.github/workflows/release.yml` finishes publishing the GitHub Release.
2. Verify that the release tag, all three platform archives (`darwin-arm64`, `linux-amd64`, `linux-arm64`), `checksums.txt`, and the pinned `scripts/install.sh` URL return HTTP 200.
3. Confirm the Cloudflare Workers Build on `main` (`npx -y wrangler@4 deploy`) succeeded cleanly. Never deploy a non-`main` preview build to production, because branch previews contain `<meta name="robots" content="noindex, nofollow">`.
4. Verify live production (`https://riposte.zunh.dev/`, `/docs/`, and an unknown nested path such as `/missing/check`) and a preview URL: confirm HTTP 200/200/404 status codes, exact `_headers` security/CSP headers, zero CSP console errors, and `noindex` on preview builds only.
