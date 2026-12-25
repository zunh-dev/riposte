#!/usr/bin/env node
// Zero-dependency static site builder for https://riposte.zunh.dev (Node 24 built-ins only).
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = process.env.SITE_REPO_ROOT
  ? path.resolve(process.env.SITE_REPO_ROOT)
  : path.resolve(__dirname, "..");
const SITE_SRC = path.join(__dirname, "src");
const DEFAULT_OUT_DIR = path.join(__dirname, "dist");
const OUT_DIR = process.env.SITE_OUT_DIR
  ? path.resolve(process.env.SITE_OUT_DIR)
  : DEFAULT_OUT_DIR;

const ORIGIN = "https://riposte.zunh.dev";
const REPO_URL = "https://github.com/zunh-dev/riposte";
const RAW_BASE = "https://raw.githubusercontent.com/zunh-dev/riposte";
const VERSION_RE =
  /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.(0|[1-9][0-9]*))?$/;

const IS_PREVIEW =
  process.env.SITE_PREVIEW === "1" ||
  (process.env.WORKERS_CI === "1" &&
    Boolean(process.env.WORKERS_CI_BRANCH) &&
    process.env.WORKERS_CI_BRANCH !== "main") ||
  (process.env.CF_PAGES === "1" &&
    Boolean(process.env.CF_PAGES_BRANCH) &&
    process.env.CF_PAGES_BRANCH !== "main");

const APPROVED_EXTERNAL_HOSTS = new Set([
  "github.com",
  "raw.githubusercontent.com",
  "www.superlogical.com",
  "riposte.zunh.dev",
  "mise.jdx.dev",
]);

const DOCS_TOC_GROUPS = [
  {
    label: "Start",
    items: [
      {
        id: "install",
        title: "Install",
        children: [{ id: "windows-wsl", title: "Windows (WSL 2)" }],
      },
      { id: "demo", title: "Terminal demo", children: [] },
      {
        id: "desktop",
        title: "Desktop Inbox",
        children: [
          { id: "desktop-build", title: "Install desktop app" },
          { id: "desktop-launch", title: "Start a round" },
          { id: "desktop-keys", title: "Terminal focus" },
          { id: "desktop-settings", title: "Settings" },
        ],
      },
      {
        id: "first-run",
        title: "First run",
        children: [
          { id: "setup", title: "Setup" },
          { id: "doctor", title: "Doctor" },
          { id: "upgrade", title: "Upgrade" },
        ],
      },
    ],
  },
  {
    label: "Daily use",
    items: [
      {
        id: "board",
        title: "Board",
        children: [
          { id: "scope", title: "Scope" },
          { id: "groups", title: "Groups" },
          { id: "find", title: "Find" },
          { id: "freshness", title: "Freshness" },
        ],
      },
      {
        id: "agents",
        title: "Coding agents",
        children: [
          { id: "providers", title: "Providers" },
          { id: "picker", title: "Picker" },
          { id: "skills", title: "Skills" },
          { id: "sessions", title: "Sessions" },
        ],
      },
      {
        id: "workflows",
        title: "Workflows",
        children: [
          { id: "attack", title: "Attack" },
          { id: "defend", title: "Defend" },
          { id: "fleche", title: "Flèche" },
          { id: "riposte-skill", title: "/riposte" },
        ],
      },
      {
        id: "decisions",
        title: "Decisions",
        children: [
          { id: "finish", title: "Hold vs auto" },
          { id: "ask", title: "Questions" },
          { id: "hold", title: "Go ahead" },
          { id: "not-yet", title: "Not yet" },
        ],
      },
      {
        id: "phone",
        title: "Phone and Rex",
        children: [
          { id: "narrow", title: "Narrow layout" },
          { id: "rex", title: "Rex integration" },
        ],
      },
      {
        id: "alerts",
        title: "Alerts",
        children: [
          { id: "interruptions", title: "Three reasons" },
          { id: "quiet", title: "Quiet hours" },
        ],
      },
      {
        id: "week",
        title: "Week and reports",
        children: [
          { id: "metrics", title: "Working hours" },
          { id: "reports", title: "Reports" },
        ],
      },
    ],
  },
  {
    label: "Reference",
    items: [
      {
        id: "configuration",
        title: "Configuration",
        children: [
          { id: "cfg-scope", title: "Top-level scope" },
          { id: "cfg-agent", title: "[agent]" },
          { id: "cfg-me", title: "[me]" },
          { id: "cfg-team", title: "[[team]]" },
          { id: "cfg-repo", title: "[[repo]]" },
          { id: "cfg-alerts", title: "[alerts]" },
          { id: "cfg-look", title: "[look]" },
          { id: "cfg-keys", title: "[keys]" },
        ],
      },
      {
        id: "keymap",
        title: "Keymap",
        children: [
          { id: "board-keys", title: "Board" },
          { id: "decision-keys", title: "Decisions" },
          { id: "week-keys", title: "Week" },
          { id: "editing-keys", title: "Editing & rules" },
        ],
      },
      {
        id: "cli",
        title: "CLI reference",
        children: [
          { id: "cli-global", title: "Global options" },
          { id: "cli-user", title: "User commands" },
          { id: "cli-dashboard", title: "riposte" },
          { id: "cli-list", title: "list" },
          { id: "cli-week", title: "week" },
          { id: "cli-setup", title: "setup" },
          { id: "cli-doctor", title: "doctor" },
          { id: "cli-config", title: "config" },
          { id: "cli-skills", title: "skills" },
          { id: "cli-start", title: "start" },
          { id: "cli-sessions", title: "sessions" },
          { id: "cli-go", title: "go" },
          { id: "cli-stop", title: "stop" },
          { id: "cli-alert", title: "alert" },
          { id: "cli-palette", title: "palette" },
          { id: "cli-protocol", title: "Skill commands" },
          { id: "cli-state", title: "state" },
          { id: "cli-watch", title: "watch" },
          { id: "cli-history", title: "history" },
          { id: "cli-hold", title: "hold" },
          { id: "cli-ask", title: "ask" },
          { id: "cli-done", title: "done" },
          { id: "cli-files", title: "TOML files" },
          { id: "cli-exits", title: "Exit codes" },
        ],
      },
    ],
  },
  {
    label: "Help",
    items: [
      {
        id: "security",
        title: "Security",
        children: [
          { id: "permissions", title: "Permissions" },
          { id: "local-data", title: "Local data" },
          { id: "outbound", title: "Outbound" },
        ],
      },
      {
        id: "troubleshooting",
        title: "Troubleshooting",
        children: [
          { id: "installation-help", title: "Installation" },
          { id: "missing-pr", title: "Missing PR" },
          { id: "launch-help", title: "Agent launch" },
          { id: "decision-help", title: "Decisions & config" },
          { id: "terminal-help", title: "Terminal & phone" },
          { id: "report-help", title: "Week & reports" },
        ],
      },
    ],
  },
];

const HOME_STYLES = ["board.css", "workflows.css"];
const DOCS_STYLES = ["docs.css"];
const HOME_SCRIPTS = ["site.js", "board.js", "workflows.js"];
const DOCS_SCRIPTS = ["search.js", "docs.js"];
const SHARED_SCRIPTS = ["theme.js", "shell.js"];
const DESIGN_ASSETS = {
  "geist.woff2": 32,
  "geist-mono.woff2": 26,
  "jetbrains-mono-Regular.woff2": 95,
  "jetbrains-mono-Bold.woff2": 95,
  "geist-LICENSE.txt": 5,
  "geist-mono-LICENSE.txt": 5,
  "jetbrains-mono-OFL.txt": 5,
  "fencer-384.webp": 35,
  "fencer-768.webp": 85,
  "fencer-1536.webp": 210,
};

const REUSED_DOCS_ASSETS = [
  { file: "desktop-dark.png", capKiB: 500 },
  { file: "desktop-light.png", capKiB: 500 },
  { file: "board-dark.png", capKiB: 285 },
  { file: "board-light.png", capKiB: 285 },
  { file: "question-dark.png", capKiB: 70 },
  { file: "question-light.png", capKiB: 70 },
  { file: "go-ahead-dark.png", capKiB: 85 },
  { file: "go-ahead-light.png", capKiB: 85 },
  { file: "phone-list-dark.png", capKiB: 65 },
  { file: "phone-list-light.png", capKiB: 65 },
  { file: "phone-details-dark.png", capKiB: 55 },
  { file: "phone-details-light.png", capKiB: 55 },
  { file: "week-dark.png", capKiB: 145 },
  { file: "week-light.png", capKiB: 145 },
];

const SITE_MEDIA_ASSETS = [
  { file: "phone-not-yet-dark.png", dest: "assets/phone-not-yet-dark.png", capKiB: 65 },
  { file: "phone-not-yet-light.png", dest: "assets/phone-not-yet-light.png", capKiB: 65 },
  { file: "phone-week-dark.png", dest: "assets/phone-week-dark.png", capKiB: 90 },
  { file: "phone-week-light.png", dest: "assets/phone-week-light.png", capKiB: 90 },
  { file: "answer-dark.mp4", dest: "assets/answer-dark.mp4", capKiB: 1536 },
  { file: "answer-light.mp4", dest: "assets/answer-light.mp4", capKiB: 1536 },
  { file: "og.png", dest: "og.png", capKiB: 220 },
];

const PAIRED_MEDIA_STEMS = [
  { stem: "desktop", ext: ".png" },
  { stem: "board", ext: ".png" },
  { stem: "question", ext: ".png" },
  { stem: "go-ahead", ext: ".png" },
  { stem: "phone-list", ext: ".png" },
  { stem: "phone-details", ext: ".png" },
  { stem: "phone-not-yet", ext: ".png" },
  { stem: "week", ext: ".png" },
  { stem: "phone-week", ext: ".png" },
  { stem: "answer", ext: ".mp4" },
];

function fail(message) {
  console.error(`site/build.mjs error: ${message}`);
  process.exit(1);
}

function readUtf8(filePath) {
  if (!fs.existsSync(filePath)) {
    fail(`Missing required source file: ${filePath}`);
  }
  return fs.readFileSync(filePath, "utf8");
}

function parseWorkspaceRelease(repoRoot) {
  const cargoPath = path.join(repoRoot, "Cargo.toml");
  const installPath = path.join(repoRoot, "scripts", "install.sh");
  const cargoText = readUtf8(cargoPath);
  const installText = readUtf8(installPath);

  let inPkg = false;
  const versions = [];
  const rustVersions = [];
  for (const rawLine of cargoText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.startsWith("[")) {
      inPkg = line === "[workspace.package]";
      continue;
    }
    if (!inPkg) continue;
    const vMatch = line.match(/^version\s*=\s*"([^"]+)"$/);
    if (vMatch) versions.push(vMatch[1]);
    const rMatch = line.match(/^rust-version\s*=\s*"([^"]+)"$/);
    if (rMatch) rustVersions.push(rMatch[1]);
  }

  if (versions.length !== 1) {
    fail(`Expected exactly 1 version in [workspace.package] of Cargo.toml, found ${versions.length}`);
  }
  if (rustVersions.length !== 1) {
    fail(`Expected exactly 1 rust-version in [workspace.package] of Cargo.toml, found ${rustVersions.length}`);
  }
  const version = versions[0];
  const rustVersion = rustVersions[0];
  if (!VERSION_RE.test(version)) {
    fail(`Invalid workspace version format "${version}" in Cargo.toml`);
  }

  const installMatches = [
    ...installText.matchAll(/^RIPOSTE_VERSION="\$\{RIPOSTE_VERSION:-([^}]+)\}"$/gm),
  ];
  if (installMatches.length !== 1) {
    fail(`Expected exactly 1 RIPOSTE_VERSION default in scripts/install.sh, found ${installMatches.length}`);
  }
  const installerVersion = installMatches[0][1];
  if (installerVersion !== version) {
    fail(
      `Version mismatch: Cargo.toml has "${version}" but scripts/install.sh defaults to "${installerVersion}"`
    );
  }

  return { version, tag: `v${version}`, rustVersion };
}

function renderTocHtml() {
  return DOCS_TOC_GROUPS.map((group) => {
    const itemsHtml = group.items
      .map((item) => {
        const subHtml =
          item.children.length > 0
            ? `<ul class="toc-sublist">${item.children
                .map(
                  (child) =>
                    `<li><a class="toc-link" href="#${child.id}">${child.title}</a></li>`
                )
                .join("")}</ul>`
            : "";
        return `<li><a class="toc-link" href="#${item.id}">${item.title}</a>${subHtml}</li>`;
      })
      .join("");
    return `<div class="toc-group"><p class="toc-group-label">${group.label}</p><ul class="toc-list">${itemsHtml}</ul></div>`;
  }).join("");
}

function substitute(template, vars) {
  let out = template;
  for (const [key, value] of Object.entries(vars)) {
    out = out.replaceAll(`{{${key}}}`, value);
  }
  return out;
}

function socialTags(canonicalUrl, title, description) {
  const ogAlt =
    "Riposte’s desktop Inbox and terminal dashboard show the same GitHub pull request waiting for review.";
  return [
    `<link rel="canonical" href="${canonicalUrl}">`,
    `<meta property="og:type" content="website">`,
    `<meta property="og:site_name" content="Riposte">`,
    `<meta property="og:url" content="${canonicalUrl}">`,
    `<meta property="og:title" content="${title}">`,
    `<meta property="og:description" content="${description}">`,
    `<meta property="og:image" content="${ORIGIN}/og.png">`,
    `<meta property="og:image:type" content="image/png">`,
    `<meta property="og:image:width" content="1200">`,
    `<meta property="og:image:height" content="630">`,
    `<meta property="og:image:alt" content="${ogAlt}">`,
    `<meta name="twitter:card" content="summary_large_image">`,
    `<meta name="twitter:title" content="${title}">`,
    `<meta name="twitter:description" content="${description}">`,
    `<meta name="twitter:image" content="${ORIGIN}/og.png">`,
    `<meta name="twitter:image:alt" content="${ogAlt}">`,
  ].join("\n  ");
}

function writeFileEnsureDir(filePath, content) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, content, "utf8");
}

function copyBinaryChecked(srcPath, destPath, capKiB) {
  if (!fs.existsSync(srcPath)) {
    fail(`Missing media file: ${srcPath}`);
  }
  const bytes = fs.readFileSync(srcPath);
  const maxBytes = capKiB * 1024;
  if (bytes.length > maxBytes) {
    fail(
      `Media asset ${path.basename(srcPath)} is ${bytes.length} bytes (${(
        bytes.length / 1024
      ).toFixed(1)} KiB), exceeding cap of ${capKiB} KiB`
    );
  }
  fs.mkdirSync(path.dirname(destPath), { recursive: true });
  fs.writeFileSync(destPath, bytes);
  return bytes.length;
}

function collectIds(html, routeName) {
  const ids = new Set();
  for (const match of html.matchAll(/(?:^|\s)id="([^"]+)"/g)) {
    const id = match[1];
    if (ids.has(id)) {
      fail(`Duplicate id="${id}" in ${routeName}`);
    }
    ids.add(id);
  }
  return ids;
}

function verifyHtmlDocument(routeName, html, allPageIds, outDir) {
  const unresolved = html.match(/\{\{[A-Z0-9_]+\}\}/g);
  if (unresolved) {
    fail(`Unresolved template token(s) in ${routeName}: ${[...new Set(unresolved)].join(", ")}`);
  }

  // Strict CSP static audit: zero inline script, inline style attr, event handlers, or data: URIs
  if (/<script(?![^>]*\bsrc=)[^>]*>/i.test(html)) {
    fail(`Inline <script> forbidden by CSP in ${routeName}`);
  }
  if (/<style\b/i.test(html) || /\sstyle="/i.test(html)) {
    fail(`Inline <style> or style="..." attribute forbidden by CSP in ${routeName}`);
  }
  if (/\son[a-z]+\s*=/i.test(html)) {
    fail(`Inline event handler attribute forbidden by CSP in ${routeName}`);
  }
  if (/(?:src|href|srcset)="data:/i.test(html)) {
    fail(`data: URI forbidden by CSP in ${routeName}`);
  }

  // Verify local links, fragments, media references, and external hosts
  const attrRe =
    /\b(href|src|srcset|data-wide-dark|data-wide-light|data-narrow-dark|data-narrow-light|data-href-dark|data-href-light|data-narrow-href-dark|data-narrow-href-light)="([^"]+)"/g;
  for (const match of html.matchAll(attrRe)) {
    const attr = match[1];
    const value = match[2];

    if (attr === "srcset" && value.includes(",")) {
      for (const candidate of value.split(",")) {
        const [file, width] = candidate.trim().split(/\s+/);
        if (!/^\/assets\/[\w.-]+$/.test(file) || !/^\d+w$/.test(width) || !fs.existsSync(path.join(outDir, file))) {
          fail(`Invalid responsive image candidate: ${candidate}`);
        }
      }
      continue;
    }

    if (value.startsWith("https://")) {
      let parsed;
      try {
        parsed = new URL(value);
      } catch {
        fail(`Invalid external URL "${value}" in ${routeName}`);
      }
      if (!APPROVED_EXTERNAL_HOSTS.has(parsed.hostname)) {
        fail(`Unapproved external host "${parsed.hostname}" in ${routeName} (${value})`);
      }
      if (attr !== "href") {
        fail(`External resource forbidden on ${attr}="${value}" in ${routeName}`);
      }
      continue;
    }

    if (value.startsWith("http://")) {
      fail(`Insecure http:// link "${value}" in ${routeName}`);
    }

    if (value.startsWith("#")) {
      const frag = value.slice(1);
      if (!allPageIds.get(routeName).has(frag)) {
        fail(`Broken local fragment "${value}" in ${routeName}`);
      }
      continue;
    }

    if (value.startsWith("/")) {
      const [rawPath, frag] = value.split("#");
      if (rawPath === "/") {
        if (frag && !allPageIds.get("/").has(frag)) {
          fail(`Broken target fragment "${value}" referenced from ${routeName}`);
        }
        continue;
      }
      if (rawPath === "/docs/") {
        if (frag && !allPageIds.get("/docs/").has(frag)) {
          fail(`Broken target fragment "${value}" referenced from ${routeName}`);
        }
        continue;
      }
      const diskPath = path.join(outDir, rawPath.replace(/^\/+/, ""));
      if (!fs.existsSync(diskPath)) {
        fail(`Missing local asset/route "${value}" referenced in ${routeName}`);
      }
      continue;
    }

    fail(`Non-root-relative path "${value}" on ${attr} in ${routeName}`);
  }
}

function gzipSize(filePath) {
  return gzipSync(fs.readFileSync(filePath), { level: 9 }).length;
}

function resolveRealAncestry(targetPath) {
  let cursor = path.resolve(targetPath);
  const trailing = [];
  while (!fs.existsSync(cursor)) {
    const parent = path.dirname(cursor);
    if (parent === cursor) break;
    trailing.unshift(path.basename(cursor));
    cursor = parent;
  }
  const realBase = fs.existsSync(cursor) ? fs.realpathSync(cursor) : cursor;
  return path.join(realBase, ...trailing);
}

function prepareOutputDirectory(outDir) {
  const resolvedOut = path.resolve(outDir);
  const resolvedDefault = path.resolve(DEFAULT_OUT_DIR);

  if (fs.existsSync(resolvedDefault) && fs.lstatSync(resolvedDefault).isSymbolicLink()) {
    fail(`Refusing to clean symlinked default output directory: ${resolvedDefault}`);
  }

  if (resolvedOut === resolvedDefault) {
    fs.rmSync(resolvedDefault, { recursive: true, force: true });
    fs.mkdirSync(path.join(resolvedDefault, "assets"), { recursive: true });
    fs.mkdirSync(path.join(resolvedDefault, "docs"), { recursive: true });
    return;
  }

  if (fs.existsSync(resolvedOut) && fs.lstatSync(resolvedOut).isSymbolicLink()) {
    fail(`Refusing to write or clean symlinked SITE_OUT_DIR: ${outDir}`);
  }

  const realOut = resolveRealAncestry(resolvedOut);
  const realTmp = fs.realpathSync(os.tmpdir());
  const relFromTmp = path.relative(realTmp, realOut);
  if (
    !relFromTmp ||
    relFromTmp.startsWith("..") ||
    path.isAbsolute(relFromTmp)
  ) {
    fail(
      `Refusing to write or clean SITE_OUT_DIR outside site/dist or os.tmpdir(): ${outDir}`
    );
  }

  if (fs.existsSync(resolvedOut)) {
    const stat = fs.lstatSync(resolvedOut);
    if (!stat.isDirectory()) {
      fail(`Refusing to overwrite non-directory SITE_OUT_DIR: ${outDir}`);
    }
    const entries = fs.readdirSync(resolvedOut);
    if (entries.length > 0) {
      fail(
        `Refusing to delete non-empty SITE_OUT_DIR override (${outDir}); pass an empty or non-existent path inside os.tmpdir()`
      );
    }
  }

  fs.mkdirSync(path.join(resolvedOut, "assets"), { recursive: true });
  fs.mkdirSync(path.join(resolvedOut, "docs"), { recursive: true });
}

function build() {
  const release = parseWorkspaceRelease(REPO_ROOT);
  const { version, tag, rustVersion } = release;

  const commonVars = {
    DESKTOP_DEMO: "mise run gui-dev -- --demo",
    DESKTOP_SHOT: readUtf8(path.join(SITE_SRC, "shared", "desktop-shot.html")).trim(),
    INSTALL_COMMAND: `curl -fsSL ${RAW_BASE}/${tag}/scripts/install.sh | sh`,
    MISE_COMMAND: `mise use -g github:zunh-dev/riposte@${version}`,
    CARGO_COMMAND: `cargo install --git ${REPO_URL} --tag ${tag} --locked riposte`,
    MAC_CHECK: "shasum -a 256 -c --ignore-missing checksums.txt",
    LINUX_CHECK: "sha256sum -c --ignore-missing checksums.txt",
    EXTRACT_COMMAND: "tar -xzf riposte-*.tar.gz\nmkdir -p \"$HOME/.local/bin\"\ninstall -m 755 riposte \"$HOME/.local/bin/riposte\"",
    VERSION: version,
    TAG: tag,
    RUST_VERSION: rustVersion,
    ORIGIN,
    REPO_URL,
    RELEASE_URL: `${REPO_URL}/releases/tag/${tag}`,
    INSTALLER_RAW_URL: `${RAW_BASE}/${tag}/scripts/install.sh`,
    INSTALLER_BLOB_URL: `${REPO_URL}/blob/${tag}/scripts/install.sh`,
    CHECKSUMS_URL: `${REPO_URL}/releases/download/${tag}/checksums.txt`,
    DESKTOP_DMG_URL: `${REPO_URL}/releases/download/${tag}/Riposte-darwin-arm64.dmg`,
    DESKTOP_APPIMAGE_AMD64_URL: `${REPO_URL}/releases/download/${tag}/Riposte-linux-amd64.AppImage`,
    DESKTOP_APPIMAGE_ARM64_URL: `${REPO_URL}/releases/download/${tag}/Riposte-linux-arm64.AppImage`,
    DESKTOP_DEB_AMD64_URL: `${REPO_URL}/releases/download/${tag}/Riposte-linux-amd64.deb`,
    DESKTOP_DEB_ARM64_URL: `${REPO_URL}/releases/download/${tag}/Riposte-linux-arm64.deb`,
    ARCHIVE_DARWIN_ARM64_URL: `${REPO_URL}/releases/download/${tag}/riposte-darwin-arm64.tar.gz`,
    ARCHIVE_LINUX_AMD64_URL: `${REPO_URL}/releases/download/${tag}/riposte-linux-amd64.tar.gz`,
    ARCHIVE_LINUX_ARM64_URL: `${REPO_URL}/releases/download/${tag}/riposte-linux-arm64.tar.gz`,
    LICENSE_MIT_URL: `${REPO_URL}/blob/${tag}/LICENSE-MIT`,
    LICENSE_APACHE_URL: `${REPO_URL}/blob/${tag}/LICENSE-APACHE`,
    SECURITY_MD_URL: `${REPO_URL}/blob/${tag}/SECURITY.md`,
    SKILL_CLI_SPEC_URL: `${REPO_URL}/blob/${tag}/openspec/specs/skill-workflow-cli/spec.md`,
    HOST_CHECKS_ISSUE_URL: `${REPO_URL}/issues/12`,
  };

  prepareOutputDirectory(OUT_DIR);

  // Read shared partials and page sources
  const headTpl = readUtf8(path.join(SITE_SRC, "shared", "head.html"));
  const headerTpl = readUtf8(path.join(SITE_SRC, "shared", "header.html"));
  const footerTpl = readUtf8(path.join(SITE_SRC, "shared", "footer.html"));
  const installTpl = readUtf8(path.join(SITE_SRC, "shared", "install.html"));
  const livePrereqTpl = readUtf8(path.join(SITE_SRC, "shared", "live-prereq.html"));
  const phoneStepsTpl = readUtf8(path.join(SITE_SRC, "shared", "phone-steps.html"));

  const homeBody = readUtf8(path.join(SITE_SRC, "home.html"));
  const docsBody = readUtf8(path.join(SITE_SRC, "docs.html"));
  const errorBody = readUtf8(path.join(SITE_SRC, "404.html"));
  const docsTocHtml = renderTocHtml();

  function assemblePage(cfg) {
    const robotsMeta = cfg.alwaysNoindex || IS_PREVIEW
      ? `<meta name="robots" content="${cfg.alwaysNoindex ? "noindex" : "noindex, nofollow"}">`
      : "";
    const canonicalAndSocial = cfg.canonical
      ? socialTags(cfg.canonical, cfg.title, cfg.description)
      : "";

    const pageVars = {
      ...commonVars,
      PAGE_TITLE: cfg.title,
      PAGE_DESCRIPTION: cfg.description,
      ROBOTS_META: robotsMeta,
      CANONICAL_AND_SOCIAL: canonicalAndSocial,
      BODY_CLASS: cfg.bodyClass,
      PAGE_ID: cfg.pageId,
      EXTRA_SKIP_LINK: cfg.extraSkipLink || "",
      BRAND_CURRENT: cfg.brandCurrent ? 'aria-current="page"' : "",
      DOCS_CURRENT: cfg.docsCurrent ? 'aria-current="page"' : "",
      INSTALL_HREF: cfg.installHref,
      EXTRA_STYLES: (cfg.styles || []).map((file) => `<link rel="stylesheet" href="/assets/${file}">`).join("\n  "),
      EXTRA_SCRIPTS: (cfg.scripts || []).map((file) => `<script defer src="/assets/${file}"></script>`).join("\n"),
      DOCS_TOC_HTML: docsTocHtml,
    };

    const expandedLive = substitute(livePrereqTpl, pageVars);
    const expandedInstall = substitute(installTpl, { ...pageVars, PARTIAL_LIVE_PREREQ: expandedLive });
    const expandedPhone = substitute(phoneStepsTpl, pageVars);
    const bodyWithPartials = substitute(cfg.body, {
      ...pageVars,
      PARTIAL_INSTALL: expandedInstall,
      PARTIAL_PHONE_STEPS: expandedPhone,
    });

    return [
      substitute(headTpl, pageVars),
      substitute(headerTpl, pageVars),
      bodyWithPartials,
      substitute(footerTpl, pageVars),
    ].join("\n");
  }

  const homeHtml = assemblePage({
    title: "Riposte — A GitHub PR inbox for desktop and terminal",
    description:
      "Review GitHub pull requests in the native desktop Inbox or terminal dashboard. Work with coding agents and respond from your phone through Rex.",
    canonical: `${ORIGIN}/`,
    bodyClass: "page-home",
    pageId: "home",
    brandCurrent: true,
    docsCurrent: false,
    installHref: "#install-desktop",
    styles: HOME_STYLES,
    scripts: HOME_SCRIPTS,
    body: homeBody,
  });

  const docsHtml = assemblePage({
    title: "Riposte manual — Desktop Inbox, terminal dashboard and CLI",
    description:
      "Install the standalone Riposte desktop Inbox or terminal CLI, and try either demo. Learn shared settings, agent workflows, keyboard shortcuts and phone access via Rex.",
    canonical: `${ORIGIN}/docs/`,
    bodyClass: "page-docs manual",
    pageId: "docs",
    brandCurrent: false,
    docsCurrent: true,
    installHref: "#install",
    extraSkipLink: '<a class="skip" href="#cli">Skip to reference</a>',
    styles: DOCS_STYLES,
    scripts: DOCS_SCRIPTS,
    body: docsBody,
  });

  const errorHtml = assemblePage({
    title: "Page not found — Riposte",
    description: "The requested page does not exist on riposte.zunh.dev.",
    canonical: null,
    alwaysNoindex: true,
    bodyClass: "page-error",
    pageId: "error",
    brandCurrent: false,
    docsCurrent: false,
    installHref: "/#install-desktop",
    body: errorBody,
  });

  writeFileEnsureDir(path.join(OUT_DIR, "index.html"), homeHtml);
  writeFileEnsureDir(path.join(OUT_DIR, "docs", "index.html"), docsHtml);
  writeFileEnsureDir(path.join(OUT_DIR, "404.html"), errorHtml);

  // Copy static assets (CSS + JS)
  for (const assetFile of ["site.css", ...HOME_STYLES, ...DOCS_STYLES, ...SHARED_SCRIPTS, ...HOME_SCRIPTS, ...DOCS_SCRIPTS]) {
    const src = path.join(SITE_SRC, "assets", assetFile);
    const content = readUtf8(src);
    writeFileEnsureDir(path.join(OUT_DIR, "assets", assetFile), content);
  }

  for (const [file, cap] of Object.entries(DESIGN_ASSETS)) {
    copyBinaryChecked(path.join(SITE_SRC, "assets", file), path.join(OUT_DIR, "assets", file), cap);
  }

  // Copy _headers verbatim
  writeFileEnsureDir(path.join(OUT_DIR, "_headers"), readUtf8(path.join(SITE_SRC, "_headers")));

  // Emit robots.txt and sitemap.xml
  const robotsTxt = `User-agent: *\nAllow: /\nSitemap: ${ORIGIN}/sitemap.xml\n`;
  writeFileEnsureDir(path.join(OUT_DIR, "robots.txt"), robotsTxt);

  const sitemapXml = [
    '<?xml version="1.0" encoding="UTF-8"?>',
    '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">',
    `  <url><loc>${ORIGIN}/</loc></url>`,
    `  <url><loc>${ORIGIN}/docs/</loc></url>`,
    "</urlset>",
    "",
  ].join("\n");
  writeFileEnsureDir(path.join(OUT_DIR, "sitemap.xml"), sitemapXml);

  // Copy reused docs/assets/*.png byte-for-byte
  const docsAssetsDir = path.join(REPO_ROOT, "docs", "assets");
  for (const item of REUSED_DOCS_ASSETS) {
    copyBinaryChecked(
      path.join(docsAssetsDir, item.file),
      path.join(OUT_DIR, "assets", item.file),
      item.capKiB
    );
  }

  // One mark for the native app, website and browser tab.
  copyBinaryChecked(
    path.join(REPO_ROOT, "crates", "riposte-gui", "assets", "Riposte.svg"),
    path.join(OUT_DIR, "favicon.svg"),
    4
  );

  // Copy newly manufactured media from site/src/media
  const siteMediaDir = path.join(SITE_SRC, "media");
  for (const item of SITE_MEDIA_ASSETS) {
    copyBinaryChecked(
      path.join(siteMediaDir, item.file),
      path.join(OUT_DIR, item.dest),
      item.capKiB
    );
  }

  // Verify every paired dark/light media asset exists
  for (const pair of PAIRED_MEDIA_STEMS) {
    for (const polarity of ["dark", "light"]) {
      const target = path.join(OUT_DIR, "assets", `${pair.stem}-${polarity}${pair.ext}`);
      if (!fs.existsSync(target)) {
        fail(`Missing paired media asset: ${target}`);
      }
    }
  }

  // Verify unique IDs and all links/fragments/CSP invariants
  const allPageIds = new Map([
    ["/", collectIds(homeHtml, "/")],
    ["/docs/", collectIds(docsHtml, "/docs/")],
    ["/404.html", collectIds(errorHtml, "/404.html")],
  ]);
  verifyHtmlDocument("/", homeHtml, allPageIds, OUT_DIR);
  verifyHtmlDocument("/docs/", docsHtml, allPageIds, OUT_DIR);
  verifyHtmlDocument("/404.html", errorHtml, allPageIds, OUT_DIR);

  // Verify compressed transfer budgets from docs/site-design.md Section 7
  const bundleSize = (...files) => files.reduce(
    (total, file) => total + gzipSize(path.join(OUT_DIR, "assets", file)), 0
  );
  const budgets = [
    { label: "Home HTML", bytes: gzipSize(path.join(OUT_DIR, "index.html")), maxKiB: 14 },
    { label: "Docs HTML", bytes: gzipSize(path.join(OUT_DIR, "docs", "index.html")), maxKiB: 50 },
    { label: "404 HTML", bytes: gzipSize(path.join(OUT_DIR, "404.html")), maxKiB: 5 },
    { label: "Home CSS", bytes: bundleSize("site.css", ...HOME_STYLES), maxKiB: 14 },
    { label: "Docs CSS", bytes: bundleSize("site.css", ...DOCS_STYLES), maxKiB: 14 },
    { label: "Early theme.js", bytes: bundleSize("theme.js"), maxKiB: 1 },
    { label: "Home JS total", bytes: bundleSize(...SHARED_SCRIPTS, ...HOME_SCRIPTS), maxKiB: 16 },
    { label: "Docs JS total", bytes: bundleSize(...SHARED_SCRIPTS, ...DOCS_SCRIPTS), maxKiB: 14 },
  ];
  for (const b of budgets) {
    if (b.bytes > b.maxKiB * 1024) {
      fail(
        `Budget exceeded for ${b.label}: ${(b.bytes / 1024).toFixed(2)} KiB gzip > ${b.maxKiB} KiB`
      );
    }
  }

  // Deterministic summary output
  const digest = createHash("sha256")
    .update(homeHtml)
    .update(docsHtml)
    .update(errorHtml)
    .digest("hex")
    .slice(0, 12);

  console.log(`Built riposte.zunh.dev (${tag}, Rust ${rustVersion}+${IS_PREVIEW ? ", preview noindex" : ""}) -> ${OUT_DIR} [${digest}]`);
  for (const b of budgets) {
    console.log(`  ${b.label}: ${(b.bytes / 1024).toFixed(2)} KiB gzip (cap ${b.maxKiB} KiB)`);
  }
}

build();
