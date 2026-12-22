# Riposte website (`riposte.zunh.dev`)

Zero-dependency static site for Riposte’s terminal dashboard and CLI, designed in [`docs/site-design.md`](../docs/site-design.md) (issues [#38](https://github.com/zunhdev/riposte/issues/38) and [#39](https://github.com/zunhdev/riposte/issues/39)).

## Local build and verification

Requires Node 24 (already pinned in [`mise.toml`](../mise.toml)) with no `npm install`:

```sh
node site/build.mjs
node site/test.mjs
```

Generated output lives in `site/dist/` (ignored by Git). Release version and minimum Rust version are read directly from [`Cargo.toml`](../Cargo.toml) and verified against [`scripts/install.sh`](../scripts/install.sh).

## Cloudflare Pages configuration

- **Root directory:** repository root
- **Build command:** `node site/build.mjs`
- **Build output directory:** `site/dist`
- **Environment variable:** `NODE_VERSION=24.22.1`
- **Custom domain:** `riposte.zunh.dev` (HTTPS enforced)
- **Branch build controls:** keep preview deployments enabled and disable automatic production branch deployments on `main` so a version bump merged before tagging never publishes broken download links.
- **Host features to keep disabled:** Cloudflare Web Analytics, injected third-party scripts, Rocket Loader, Auto Minify, and Polish/Mirage media rewriting (so the strict `_headers` CSP and byte-exact Retina screenshots stay intact).

## Release publication procedure

1. Merge the version bump to `main` and push the signed release tag so `.github/workflows/release.yml` finishes publishing the GitHub Release.
2. Verify that the release tag, all three platform archives (`darwin-arm64`, `linux-amd64`, `linux-arm64`), `checksums.txt`, and the pinned `scripts/install.sh` URL return HTTP 200.
3. Trigger a fresh manual production deployment of the reviewed `main` commit in Cloudflare Pages (do not promote a preview build, because branch previews include `<meta name="robots" content="noindex, nofollow">`).
4. Verify live production (`https://riposte.zunh.dev/`, `/docs/`, and an unknown nested path such as `/missing/check`) and a preview deployment: confirm HTTP 200/200/404 status codes, exact `_headers` security/CSP headers, zero CSP console errors, and `noindex` on preview deployments only.
