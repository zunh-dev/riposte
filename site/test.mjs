#!/usr/bin/env node
// Automated verification suite for site/build.mjs and generated Cloudflare Workers Static Assets output.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";
import { gzipSync } from "node:zlib";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const BUILD_SCRIPT = path.join(__dirname, "build.mjs");

function runBuild(envExtra = {}) {
  return execFileSync(process.execPath, [BUILD_SCRIPT], {
    cwd: REPO_ROOT,
    env: {
      ...process.env,
      WORKERS_CI: "",
      WORKERS_CI_BRANCH: "",
      CF_PAGES: "",
      CF_PAGES_BRANCH: "",
      SITE_PREVIEW: "",
      ...envExtra,
    },
    encoding: "utf8",
  });
}

function readCurrentVersion() {
  const cargo = fs.readFileSync(path.join(REPO_ROOT, "Cargo.toml"), "utf8");
  let inPkg = false;
  for (const rawLine of cargo.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.startsWith("[")) {
      inPkg = line === "[workspace.package]";
      continue;
    }
    if (!inPkg) continue;
    const m = line.match(/^version\s*=\s*"([^"]+)"$/);
    if (m) return m[1];
  }
  throw new Error("Could not locate [workspace.package] version in Cargo.toml");
}

function hashTree(dir) {
  const result = new Map();
  function walk(cur) {
    for (const entry of fs
      .readdirSync(cur, { withFileTypes: true })
      .sort((a, b) => a.name.localeCompare(b.name))) {
      const full = path.join(cur, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else {
        const rel = path.relative(dir, full);
        const hash = createHash("sha256").update(fs.readFileSync(full)).digest("hex");
        result.set(rel, hash);
      }
    }
  }
  walk(dir);
  return result;
}

function readAvcCodecFromMp4(filePath) {
  const buf = fs.readFileSync(filePath);
  const idx = buf.indexOf(Buffer.from("avcC", "ascii"));
  assert.ok(idx !== -1 && idx + 8 < buf.length, `Missing avcC box in ${filePath}`);
  const profile = buf[idx + 5].toString(16).padStart(2, "0");
  const compat = buf[idx + 6].toString(16).padStart(2, "0");
  const level = buf[idx + 7].toString(16).padStart(2, "0");
  return `avc1.${profile}${compat}${level}`;
}

function decodeHtmlEntities(text) {
  return text
    .replace(/&amp;/g, "&")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'");
}

function parseMiniDom(html) {
  const VOID_TAGS = new Set([
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr",
  ]);
  const makeNode = (tag, attrs = {}) => {
    const el = {
      tagName: tag.toUpperCase(),
      attrs: { ...attrs },
      children: [],
      childNodes: [],
      parentElement: null,
      get id() {
        return this.attrs.id || "";
      },
      set id(val) {
        this.attrs.id = String(val);
      },
      get className() {
        return this.attrs.class || "";
      },
      set className(val) {
        this.attrs.class = String(val);
      },
      classList: {
        contains(cls) {
          return (el.attrs.class || "").split(/\s+/).includes(cls);
        },
      },
      getAttribute(name) {
        return Object.prototype.hasOwnProperty.call(this.attrs, name) ? this.attrs[name] : null;
      },
      setAttribute(name, val) {
        this.attrs[name] = String(val);
      },
      removeAttribute(name) {
        delete this.attrs[name];
      },
      get firstElementChild() {
        return this.children[0] || null;
      },
      get nextElementSibling() {
        if (!this.parentElement) return null;
        const siblings = this.parentElement.children;
        const idx = siblings.indexOf(this);
        return idx !== -1 && idx + 1 < siblings.length ? siblings[idx + 1] : null;
      },
      get textContent() {
        return this.childNodes.map((n) => (typeof n === "string" ? n : n.textContent)).join("");
      },
      set textContent(val) {
        this.children = [];
        this.childNodes = val ? [String(val)] : [];
      },
      appendChild(child) {
        if (typeof child === "string") {
          this.childNodes.push(child);
        } else {
          child.parentElement = this;
          this.children.push(child);
          this.childNodes.push(child);
        }
        return child;
      },
      addEventListener() {},
      getBoundingClientRect() {
        return { top: 0 };
      },
      matches(selectorList) {
        return selectorList
          .split(",")
          .map((s) => s.trim())
          .some((sel) => matchesChain(this, sel));
      },
      closest(selectorList) {
        let cur = this;
        while (cur) {
          if (cur.matches(selectorList)) return cur;
          cur = cur.parentElement;
        }
        return null;
      },
      querySelectorAll(selectorList) {
        const out = [];
        const walk = (node) => {
          for (const child of node.children) {
            if (child.matches(selectorList)) out.push(child);
            walk(child);
          }
        };
        walk(this);
        return out;
      },
      querySelector(selectorList) {
        return this.querySelectorAll(selectorList)[0] || null;
      },
    };
    return el;
  };

  function matchesSimple(el, simple) {
    let rest = simple.trim();
    if (!rest) return false;
    let lastChild = false;
    if (rest.endsWith(":last-child")) {
      lastChild = true;
      rest = rest.slice(0, -":last-child".length);
    }
    if (lastChild) {
      const sibs = el.parentElement ? el.parentElement.children : [];
      if (!sibs.length || sibs[sibs.length - 1] !== el) return false;
    }
    const attrMatches = [...rest.matchAll(/\[([^\]=]+)(?:="([^"]*)")?\]/g)];
    rest = rest.replace(/\[[^\]]+\]/g, "");
    for (const [, name, val] of attrMatches) {
      const actual = el.getAttribute(name);
      if (actual === null) return false;
      if (val !== undefined && actual !== val) return false;
    }
    const idMatch = rest.match(/#([a-zA-Z0-9_-]+)/);
    if (idMatch) {
      if (el.id !== idMatch[1]) return false;
      rest = rest.replace(idMatch[0], "");
    }
    const classMatches = [...rest.matchAll(/\.([a-zA-Z0-9_-]+)/g)];
    rest = rest.replace(/\.[a-zA-Z0-9_-]+/g, "");
    for (const [, cls] of classMatches) {
      if (!el.classList.contains(cls)) return false;
    }
    if (rest && el.tagName.toLowerCase() !== rest.toLowerCase()) return false;
    return true;
  }

  function matchesChain(el, selector) {
    const parts = selector.trim().split(/\s+/);
    if (!matchesSimple(el, parts[parts.length - 1])) return false;
    let cur = el.parentElement;
    for (let i = parts.length - 2; i >= 0; i--) {
      while (cur && !matchesSimple(cur, parts[i])) cur = cur.parentElement;
      if (!cur) return false;
      cur = cur.parentElement;
    }
    return true;
  }

  const root = makeNode("document");
  const stack = [root];
  const tokenRe = /<!--[\s\S]*?-->|<\/([a-zA-Z0-9-]+)\s*>|<([a-zA-Z0-9-]+)((?:\s+[^<>]*?)?)\s*(\/?)>|([^<]+)/g;
  let m;
  while ((m = tokenRe.exec(html)) !== null) {
    if (m[0].startsWith("<!--")) continue;
    if (m[1]) {
      const closing = m[1].toLowerCase();
      for (let i = stack.length - 1; i > 0; i--) {
        if (stack[i].tagName.toLowerCase() === closing) {
          stack.length = i;
          break;
        }
      }
    } else if (m[2]) {
      const tag = m[2].toLowerCase();
      const attrSrc = m[3] || "";
      const selfClosing = Boolean(m[4]) || VOID_TAGS.has(tag);
      const attrs = {};
      const attrRe = /([a-zA-Z0-9:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
      let am;
      while ((am = attrRe.exec(attrSrc)) !== null) {
        attrs[am[1]] = decodeHtmlEntities(am[2] ?? am[3] ?? am[4] ?? "");
      }
      const el = makeNode(tag, attrs);
      stack[stack.length - 1].appendChild(el);
      if (!selfClosing) stack.push(el);
    } else if (m[5]) {
      stack[stack.length - 1].appendChild(decodeHtmlEntities(m[5]));
    }
  }

  const body = root.querySelector("body");
  return {
    root,
    body,
    documentElement: { scrollHeight: 4000 },
    getElementById(id) {
      return root.querySelector(`#${id}`);
    },
    querySelector(sel) {
      return root.querySelector(sel);
    },
    querySelectorAll(sel) {
      return root.querySelectorAll(sel);
    },
    createElement(tag) {
      return makeNode(tag);
    },
    addEventListener() {},
  };
}

function runDocs(docsHtml, docsJs) {
  const document = parseMiniDom(docsHtml);
  let onScroll;
  const windowObj = {
    document,
    innerWidth: 1280,
    innerHeight: 800,
    scrollY: 0,
    location: { hash: "" },
    addEventListener(type, handler) {
      if (type === "scroll") onScroll = handler;
    },
    requestAnimationFrame(handler) {
      handler();
    },
    setTimeout() {
      return 1;
    },
    clearTimeout() {},
  };
  const headings = document.querySelectorAll("#install, #demo, section.docs-chapter[id], h3[id], h4[id]");
  headings.forEach((heading, index) => {
    heading.getBoundingClientRect = () => ({ top: index * 200 - windowObj.scrollY });
  });
  document.documentElement.scrollHeight = headings.length * 200;
  vm.runInNewContext(docsJs, { window: windowObj, document });
  assert.ok(windowObj.__riposteDocsSearch, "docs.js must expose __riposteDocsSearch");
  return {
    document,
    search: windowObj.__riposteDocsSearch,
    scrollTo(id) {
      const target = document.getElementById(id);
      windowObj.scrollY += target.getBoundingClientRect().top;
      onScroll();
    },
  };
}

const tmpBase = fs.mkdtempSync(path.join(os.tmpdir(), "riposte-site-test-"));
try {
  // 1. Determinism across two clean builds
  const outA = path.join(tmpBase, "dist-a");
  const outB = path.join(tmpBase, "dist-b");
  runBuild({ SITE_OUT_DIR: outA });
  runBuild({ SITE_OUT_DIR: outB });

  const treeA = hashTree(outA);
  const treeB = hashTree(outB);
  assert.deepEqual([...treeA.keys()], [...treeB.keys()], "file sets must match identically");
  for (const [rel, digest] of treeA.entries()) {
    assert.equal(digest, treeB.get(rel), `byte-for-byte determinism failed for ${rel}`);
  }
  console.log(`PASS 1: Deterministic builds (${treeA.size} files identical)`);

  // 2. Output directory safety guard (refuse non-empty override & outside-tmp paths)
  const populatedDir = path.join(tmpBase, "populated");
  fs.mkdirSync(populatedDir, { recursive: true });
  const sentinelPath = path.join(populatedDir, "keep-me.txt");
  fs.writeFileSync(sentinelPath, "sentinel-intact\n", "utf8");

  let rejectedPopulated = false;
  try {
    runBuild({ SITE_OUT_DIR: populatedDir });
  } catch {
    rejectedPopulated = true;
  }
  assert.ok(rejectedPopulated, "Build must refuse non-empty SITE_OUT_DIR override");
  assert.equal(
    fs.readFileSync(sentinelPath, "utf8"),
    "sentinel-intact\n",
    "Sentinel file must remain untouched"
  );

  let rejectedRepoDir = false;
  try {
    runBuild({ SITE_OUT_DIR: path.join(REPO_ROOT, "docs") });
  } catch {
    rejectedRepoDir = true;
  }
  assert.ok(rejectedRepoDir, "Build must refuse SITE_OUT_DIR outside site/dist and os.tmpdir()");
  assert.ok(fs.existsSync(path.join(REPO_ROOT, "docs", "site-design.md")));

  const symlinkDir = path.join(tmpBase, "dist-link");
  fs.symlinkSync(populatedDir, symlinkDir);
  let rejectedSymlink = false;
  try {
    runBuild({ SITE_OUT_DIR: symlinkDir });
  } catch {
    rejectedSymlink = true;
  }
  assert.ok(rejectedSymlink, "Build must refuse symlinked SITE_OUT_DIR");
  assert.equal(fs.readFileSync(sentinelPath, "utf8"), "sentinel-intact\n");
  console.log("PASS 2: Unsafe and symlinked SITE_OUT_DIR overrides rejected without deleting files");

  // 3. Verify required public files, CSP headers, sitemap, robots, and 404
  const headers = fs.readFileSync(path.join(outA, "_headers"), "utf8");
  assert.match(
    headers,
    /Content-Security-Policy: default-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; connect-src 'none'; font-src 'none'; worker-src 'none'/
  );
  assert.match(headers, /Referrer-Policy: no-referrer/);
  assert.match(headers, /X-Content-Type-Options: nosniff/);
  assert.match(headers, /X-Frame-Options: DENY/);
  assert.match(headers, /Strict-Transport-Security: max-age=31536000/);

  const robots = fs.readFileSync(path.join(outA, "robots.txt"), "utf8");
  assert.equal(robots, "User-agent: *\nAllow: /\nSitemap: https://riposte.zunh.dev/sitemap.xml\n");

  const sitemap = fs.readFileSync(path.join(outA, "sitemap.xml"), "utf8");
  assert.ok(sitemap.includes("<loc>https://riposte.zunh.dev/</loc>"));
  assert.ok(sitemap.includes("<loc>https://riposte.zunh.dev/docs/</loc>"));
  assert.equal((sitemap.match(/<url>/g) || []).length, 2, "sitemap must contain exactly 2 URLs");

  const homeHtml = fs.readFileSync(path.join(outA, "index.html"), "utf8");
  const docsHtml = fs.readFileSync(path.join(outA, "docs", "index.html"), "utf8");
  const errHtml = fs.readFileSync(path.join(outA, "404.html"), "utf8");

  assert.ok(!homeHtml.includes('name="robots"'), "production home must not have noindex");
  assert.ok(!docsHtml.includes('name="robots"'), "production docs must not have noindex");
  assert.ok(errHtml.includes('<meta name="robots" content="noindex">'), "404 must have noindex");
  assert.ok(!errHtml.includes('rel="canonical"'), "404 must omit canonical");
  assert.ok(!errHtml.includes("og:image"), "404 must omit OG card");
  const wrangler = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "wrangler.jsonc"), "utf8"));
  assert.equal(wrangler.name, "riposte");
  assert.equal(wrangler.main, undefined, "wrangler.jsonc must remain static-assets-only without a Worker script");
  assert.match(wrangler.compatibility_date, /^\d{4}-\d{2}-\d{2}$/, "wrangler.jsonc must specify a YYYY-MM-DD compatibility_date");
  assert.equal(wrangler.workers_dev, false, "wrangler.jsonc must disable production workers.dev");
  assert.equal(wrangler.preview_urls, true, "wrangler.jsonc must enable preview URLs");
  assert.deepEqual(wrangler.routes, [{ pattern: "riposte.zunh.dev", custom_domain: true }]);
  assert.deepEqual(wrangler.assets, {
    directory: "./site/dist",
    html_handling: "auto-trailing-slash",
    not_found_handling: "404-page",
  });
  assert.deepEqual(wrangler.previews, {}, "wrangler.jsonc must define previews block for npx wrangler preview");
  console.log("PASS 3: Cloudflare Workers config (wrangler.jsonc), _headers, discovery files, and 404 policy");

  // 4. Preview builds (Workers Builds & Pages fallback) add noindex while keeping production canonicals
  const outWorkersPreview = path.join(tmpBase, "dist-workers-preview");
  runBuild({ SITE_OUT_DIR: outWorkersPreview, WORKERS_CI: "1", WORKERS_CI_BRANCH: "feat/test" });
  const workersPreviewHome = fs.readFileSync(path.join(outWorkersPreview, "index.html"), "utf8");
  const workersPreviewDocs = fs.readFileSync(path.join(outWorkersPreview, "docs", "index.html"), "utf8");
  assert.ok(workersPreviewHome.includes('<meta name="robots" content="noindex, nofollow">'));
  assert.ok(workersPreviewDocs.includes('<meta name="robots" content="noindex, nofollow">'));
  assert.ok(workersPreviewHome.includes('<link rel="canonical" href="https://riposte.zunh.dev/">'));
  assert.ok(workersPreviewDocs.includes('<link rel="canonical" href="https://riposte.zunh.dev/docs/">'));

  const outWorkersMain = path.join(tmpBase, "dist-workers-main");
  runBuild({ SITE_OUT_DIR: outWorkersMain, WORKERS_CI: "1", WORKERS_CI_BRANCH: "main" });
  const workersMainHome = fs.readFileSync(path.join(outWorkersMain, "index.html"), "utf8");
  const workersMainDocs = fs.readFileSync(path.join(outWorkersMain, "docs", "index.html"), "utf8");
  assert.ok(!workersMainHome.includes('name="robots"'), "Workers CI main home build must be indexable");
  assert.ok(!workersMainDocs.includes('name="robots"'), "Workers CI main docs build must be indexable");

  const outPagesPreview = path.join(tmpBase, "dist-pages-preview");
  runBuild({ SITE_OUT_DIR: outPagesPreview, CF_PAGES: "1", CF_PAGES_BRANCH: "feat/test" });
  const pagesPreviewHome = fs.readFileSync(path.join(outPagesPreview, "index.html"), "utf8");
  assert.ok(pagesPreviewHome.includes('<meta name="robots" content="noindex, nofollow">'));
  console.log("PASS 4: Preview builds (Workers CI & Pages fallback) add noindex while preserving production canonicals");

  // 5. Verify all 57 keymap names, all CLI anchors + static TOC links, OS/install coverage, and exact MP4 codec probe
  const keymapNames = [
    "up", "down", "previous_team", "next_team",
    "team_0", "team_1", "team_2", "team_3", "team_4", "team_5", "team_6", "team_7", "team_8", "team_9",
    "main", "details", "start", "start_auto", "fleche", "fleche_auto",
    "go_ahead", "not_yet", "stop", "pick_agent", "agent", "browser",
    "find", "more", "refresh", "week", "notices", "help", "quit",
    "previous_week", "next_week", "write_report", "open_report",
    "option_1", "option_2", "option_3", "option_4",
    "reply", "delegate", "reset_agent", "note",
    "confirm", "confirm_stop", "acknowledge",
    "send", "apply_filter", "previous_result", "next_result",
    "scroll_up", "scroll_down", "page_up", "page_down", "back",
  ];
  assert.equal(keymapNames.length, 57);
  for (const name of keymapNames) {
    assert.ok(docsHtml.includes(`<code>${name}</code>`), `Missing keymap name in docs: ${name}`);
  }

  const cliIds = [
    "cli-dashboard", "cli-list", "cli-week", "cli-setup", "cli-doctor",
    "cli-config", "cli-config-path", "cli-config-docs", "cli-config-check",
    "cli-skills", "cli-skills-status", "cli-skills-install",
    "cli-start", "cli-sessions", "cli-go", "cli-stop", "cli-alert",
    "cli-palette", "cli-palette-list", "cli-palette-choose",
    "cli-state", "cli-watch", "cli-history", "cli-hold", "cli-ask", "cli-done",
    "cli-files", "cli-exits",
  ];
  for (const id of cliIds) {
    assert.ok(docsHtml.includes(`id="${id}"`), `Missing CLI anchor in docs: #${id}`);
  }
  for (const tocCmd of ["cli-list", "cli-start", "cli-hold", "cli-ask", "cli-done"]) {
    assert.ok(docsHtml.includes(`href="#${tocCmd}"`), `Missing static TOC link for #${tocCmd}`);
  }

  const installModule = (html) => html.match(/<section id="install"[^>]*>[\s\S]*?<\/section>/)?.[0];
  const install = installModule(homeHtml);
  assert.ok(install, "Home must include the install module");
  assert.equal(installModule(docsHtml), install, "Home and Docs must share identical installation markup");
  const steps = parseMiniDom(install).querySelectorAll("ol.manual-steps li");
  assert.equal(steps.length, 3);
  assert.equal(steps[0].firstElementChild.tagName, "P");
  assert.equal(steps[0].firstElementChild.querySelector("a code")?.textContent, "checksums.txt");
  assert.equal(steps[1].firstElementChild.tagName, "P");
  assert.match(steps[1].textContent, /shasum [\s\S]*sha256sum /);
  assert.match(steps[2].textContent, /OK[\s\S]*tar -xzf /);

  for (const [label, html] of [["Home", homeHtml], ["Docs", docsHtml]]) {
    for (const phrase of [
      "Apple Silicon (ARM64)",
      "x86_64 and ARM64, glibc",
      "Not yet supported",
      "issues/36",
      "shasum -a 256 -c --ignore-missing checksums.txt",
      "sha256sum -c --ignore-missing checksums.txt",
      "riposte --demo",
      "gh auth login",
      "riposte-darwin-arm64.tar.gz",
      "riposte-linux-amd64.tar.gz",
      "riposte-linux-arm64.tar.gz",
      "mise use -g github:zunh-dev/riposte@",
      "mise upgrade github:zunh-dev/riposte --bump",
      "Updating Riposte",
    ]) {
      assert.ok(html.includes(phrase), `${label} missing required install/OS text: ${phrase}`);
    }
  }
  assert.ok(docsHtml.includes('id="upgrade"'), "Docs missing #upgrade section");

  assert.ok(
    !docsHtml.includes("<code data-copy-text>riposte alert needed</code>"),
    "Side-effecting riposte alert needed must not expose Copy control"
  );

  const siteJs = fs.readFileSync(path.join(outA, "assets", "site.js"), "utf8");
  const darkCodec = readAvcCodecFromMp4(path.join(outA, "assets", "answer-dark.mp4"));
  const lightCodec = readAvcCodecFromMp4(path.join(outA, "assets", "answer-light.mp4"));
  assert.equal(darkCodec, lightCodec, "Dark and light MP4 codecs must match");
  assert.ok(
    siteJs.includes(`codecs="${darkCodec}"`),
    `site.js must probe exact encoded MP4 codec "${darkCodec}"`
  );
  console.log(`PASS 5: 57 keymap names, CLI anchors/TOC, OS/install coverage, and MP4 codec probe (${darkCodec})`);

  // 6. Dynamic release bump & mismatch failure test (never hardcodes current version)
  const currentVersion = readCurrentVersion();
  const [, curMajor, curMinor] = currentVersion.match(/^(\d+)\.(\d+)\./) || [];
  assert.ok(curMajor !== undefined && curMinor !== undefined, `Unexpected version: ${currentVersion}`);
  const nextVersion = `${curMajor}.${Number(curMinor) + 1}.0-rc.1`;
  const fakeRepo = path.join(tmpBase, "fake-repo");
  fs.mkdirSync(path.join(fakeRepo, "scripts"), { recursive: true });
  fs.cpSync(path.join(REPO_ROOT, "docs", "assets"), path.join(fakeRepo, "docs", "assets"), {
    recursive: true,
  });
  const cargoOrig = fs.readFileSync(path.join(REPO_ROOT, "Cargo.toml"), "utf8");
  const installOrig = fs.readFileSync(path.join(REPO_ROOT, "scripts", "install.sh"), "utf8");

  const cargoBumped = cargoOrig.replace(
    `version = "${currentVersion}"`,
    `version = "${nextVersion}"`
  );
  assert.notEqual(cargoBumped, cargoOrig, "Cargo.toml test version substitution must apply");
  const installBumped = installOrig.replace(
    `RIPOSTE_VERSION:-${currentVersion}`,
    `RIPOSTE_VERSION:-${nextVersion}`
  );
  assert.notEqual(installBumped, installOrig, "scripts/install.sh test version substitution must apply");

  // 6a: Mismatched versions MUST fail build
  fs.writeFileSync(path.join(fakeRepo, "Cargo.toml"), cargoBumped);
  fs.writeFileSync(path.join(fakeRepo, "scripts", "install.sh"), installOrig);
  let failedOnMismatch = false;
  try {
    runBuild({ SITE_REPO_ROOT: fakeRepo, SITE_OUT_DIR: path.join(tmpBase, "dist-bad") });
  } catch {
    failedOnMismatch = true;
  }
  assert.ok(failedOnMismatch, "Build must fail when Cargo.toml and scripts/install.sh versions disagree");

  // 6b: Synchronized bump replaces every generated release string cleanly
  fs.writeFileSync(path.join(fakeRepo, "scripts", "install.sh"), installBumped);
  const outBump = path.join(tmpBase, "dist-bump");
  runBuild({ SITE_REPO_ROOT: fakeRepo, SITE_OUT_DIR: outBump });
  const bumpedHome = fs.readFileSync(path.join(outBump, "index.html"), "utf8");
  const bumpedDocs = fs.readFileSync(path.join(outBump, "docs", "index.html"), "utf8");
  assert.ok(bumpedHome.includes(`v${nextVersion}`));
  assert.ok(bumpedHome.includes(`riposte ${nextVersion}`));
  assert.ok(!bumpedHome.includes(currentVersion), `No stale ${currentVersion} should remain in bumped Home`);
  assert.ok(!bumpedDocs.includes(currentVersion), `No stale ${currentVersion} should remain in bumped Docs`);
  console.log(`PASS 6: Dynamic release sync (${currentVersion} -> ${nextVersion}) and mismatch failure verified`);

  // 7. Critical budgets
  const boardDark = fs.statSync(path.join(outA, "assets", "board-dark.png")).size;
  const phoneDark = fs.statSync(path.join(outA, "assets", "phone-list-dark.png")).size;
  const cssGz = gzipSync(fs.readFileSync(path.join(outA, "assets", "site.css")), { level: 9 }).length;
  const homeGz = gzipSync(fs.readFileSync(path.join(outA, "index.html")), { level: 9 }).length;
  const homeJsGz =
    gzipSync(fs.readFileSync(path.join(outA, "assets", "theme.js")), { level: 9 }).length +
    gzipSync(fs.readFileSync(path.join(outA, "assets", "site.js")), { level: 9 }).length;
  const wideCritical = homeGz + cssGz + homeJsGz + boardDark;
  const narrowCritical = homeGz + cssGz + homeJsGz + phoneDark;
  assert.ok(wideCritical <= 330 * 1024, `Home wide critical ${(wideCritical / 1024).toFixed(1)} KiB > 330 KiB`);
  assert.ok(narrowCritical <= 120 * 1024, `Home narrow critical ${(narrowCritical / 1024).toFixed(1)} KiB > 120 KiB`);
  console.log(
    `PASS 7: Critical budgets (wide ${(wideCritical / 1024).toFixed(1)} KiB <= 330 KiB, narrow ${(
      narrowCritical / 1024
    ).toFixed(1)} KiB <= 120 KiB)`
  );

  // 8. Docs search ranking regression checks against the generated docs/index.html & docs.js
  const docsJs = fs.readFileSync(path.join(outA, "assets", "docs.js"), "utf8");
  const { search: docsSearch, document, scrollTo } = runDocs(docsHtml, docsJs);
  const topIds = (q, n = 3) => docsSearch.rank(q).slice(0, n).map((hit) => hit.entry.id);

  assert.equal(topIds("update")[0], "upgrade", `Expected 'update' -> #upgrade first, got ${topIds("update")}`);
  assert.equal(topIds("upgrade")[0], "upgrade", `Expected 'upgrade' -> #upgrade first, got ${topIds("upgrade")}`);
  assert.equal(topIds("updating")[0], "upgrade", `Expected 'updating' -> #upgrade first, got ${topIds("updating")}`);
  assert.equal(topIds("update_bots")[0], "cfg-scope", `Expected 'update_bots' -> #cfg-scope first, got ${topIds("update_bots")}`);
  assert.equal(topIds("mise")[0], "mise", `Expected 'mise' -> #mise first, got ${topIds("mise")}`);
  assert.equal(topIds("mise")[1], "upgrade", `Expected 'mise' -> #upgrade second, got ${topIds("mise")}`);
  assert.ok(
    ["mise", "upgrade"].includes(topIds("mise upgrade")[0]),
    `Expected 'mise upgrade' -> #mise or #upgrade first, got ${topIds("mise upgrade")}`
  );
  assert.ok(
    ["mise", "upgrade"].includes(topIds("minimum_release_age")[0]),
    `Expected 'minimum_release_age' -> #mise or #upgrade first, got ${topIds("minimum_release_age")}`
  );
  assert.equal(topIds("confirm_stop")[0], "decision-keys", `Expected 'confirm_stop' -> #decision-keys first, got ${topIds("confirm_stop")}`);
  assert.equal(topIds("riposte history")[0], "cli-history", `Expected 'riposte history' -> #cli-history first, got ${topIds("riposte history")}`);
  assert.equal(topIds("riposte week")[0], "cli-week", `Expected 'riposte week' -> #cli-week first, got ${topIds("riposte week")}`);
  assert.equal(topIds("respond_within")[0], "cfg-me", `Expected 'respond_within' -> #cfg-me first, got ${topIds("respond_within")}`);
  assert.equal(topIds("fleche")[0], "board-keys", `Expected 'fleche' -> #board-keys first, got ${topIds("fleche")}`);
  assert.equal(topIds("fleche")[1], "fleche", `Expected 'fleche' -> #fleche second, got ${topIds("fleche")}`);
  console.log("PASS 8: Docs search ranking regressions verified (12 queries including update/upgrade/mise)");

  // 9. Desktop and mobile contents each identify exactly one reading location.
  const trees = document.querySelectorAll("[data-toc-tree]");
  assert.equal(trees.length, 2);
  function checkLocation(tree, current, ancestor) {
    const links = (selector) => tree.querySelectorAll(selector).map((a) => a.getAttribute("href"));
    assert.deepEqual(links('[aria-current="location"]'), [current]);
    assert.deepEqual(links('[data-toc-ancestor="true"]'), ancestor ? [ancestor] : []);
  }
  for (const tree of trees) checkLocation(tree, "#install");
  scrollTo("setup");
  for (const tree of trees) checkLocation(tree, "#setup", "#first-run");
  assert.equal(document.querySelector("[data-mobile-current]").textContent, "First run");
  assert.equal(document.querySelector('[data-chapter-sublinks] [aria-current="location"]').href, "#setup");

  trees[1].querySelector('a[href="#doctor"]').removeAttribute("href");
  scrollTo("doctor");
  checkLocation(trees[0], "#doctor", "#first-run");
  checkLocation(trees[1], "#first-run");
  scrollTo("first-run");
  for (const tree of trees) checkLocation(tree, "#first-run");
  scrollTo("demo");
  for (const tree of trees) checkLocation(tree, "#demo");
  assert.equal(document.querySelector("[data-mobile-current]").textContent, "Offline demo");
  assert.equal(document.querySelector("[data-chapter-sublinks]").children.length, 0);
  console.log("PASS 9: Current heading, chapter fallback, mobile label and chapter rail verified");
} finally {
  fs.rmSync(tmpBase, { recursive: true, force: true });
}
