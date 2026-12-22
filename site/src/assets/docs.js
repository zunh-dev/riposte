(function () {
  "use strict";

  var article = document.getElementById("main");
  if (!article || document.body.getAttribute("data-page") !== "docs") return;

  var HEADING_ALIASES = {
    upgrade: ["upgrade", "update", "updating"]
  };

  var ALIASES = {
    install: "macos arm64 apple silicon linux glibc mise cargo source windows #36 sha checksum shasum sha256sum",
    installer: "curl sh script sha checksum local bin upgrade update",
    mise: "mise upgrade update bump github:zunh-dev/riposte minimum_release_age latest",
    manual: "checksums.txt shasum sha256sum tar archive download",
    cargo: "rust source intel macos unix locked",
    demo: "offline try sample 10 seconds",
    "first-run": "setup doctor gh auth login onboarding start",
    upgrade: "upgrade update bump mise install.sh skills status new version latest",
    board: "groups needs you with agent waiting done today overdue teams tabs",
    find: "search filter subsequence",
    agents: "claude antigravity agy codex grok providers picker skills sessions",
    providers: "claude antigravity agy codex grok tmux binary executable",
    workflows: "attack defend fleche flèche riposte slash skills",
    fleche: "fleche flèche bot renovate dependabot update",
    decisions: "hold auto go ahead not yet ask question sha stale",
    ask: "question options delegate reply",
    hold: "go ahead sha commit confirm stale match-head-commit",
    "not-yet": "defer wait for me after the release note",
    phone: "rex mobile narrow 42 columns tap 500ms stability",
    alerts: "notifications sound quiet hours bell osc 7501",
    week: "metrics working hours sparklines trends reports claude prose facts only",
    reports: "weekly markdown claude tools disabled fact check demo writes file",
    configuration: "config.toml toml xdg",
    "cfg-me": "respond_within me.respond_within overdue work_days work_hours days_off timezone tz",
    "cfg-team": "finish auto hold repos key agent",
    "cfg-keys": "keymap rebind shortcuts",
    keymap: "keys shortcuts bindings",
    "decision-keys": "confirm_stop confirm acknowledge option_1 reply delegate note reset_agent",
    "board-keys": "go_ahead not_yet pick_agent start_auto fleche_auto previous_team next_team team_0",
    "editing-keys": "backtab apply_filter previous_result next_result scroll_up scroll_down page_up page_down",
    cli: "commands flags exit codes",
    "cli-protocol": "--session-id --agent heartbeat watch hold ask state history done",
    "cli-go": "focus attach session not go ahead",
    "cli-stop": "stop session --yes confirm",
    "cli-doctor": "doctor diagnostics check auth timezone",
    "cli-files": "toml question hold plan schema",
    security: "permissions read-only branch protection sqlite 0600 0700 privacy telemetry",
    troubleshooting: "windows missing pr doctor offline utc fallback checksum mismatch"
  };

  function fold(text) {
    return (text || "")
      .normalize("NFD")
      .replace(/[\u0300-\u036f]/g, "")
      .toLowerCase();
  }

  function cleanHeadingText(el) {
    if (!el) return "";
    return el.textContent.replace(/\s*(?:\/[a-z]+\s*)?#\s*$/, "").replace(/\s+/g, " ").trim();
  }

  function chapterLabel(el) {
    var explicit = el.getAttribute("data-chapter-title");
    if (explicit) return explicit;
    var h = el.querySelector("h2, h3");
    return h ? cleanHeadingText(h) : el.id;
  }

  function nearestChapterTitle(el) {
    var sec = el.closest(".docs-chapter, #install, #demo");
    if (!sec) return "Manual";
    return chapterLabel(sec);
  }

  function collectIntroOnly(container) {
    var codes = [];
    var texts = [];
    var child = container.firstElementChild;
    while (child) {
      var tag = child.tagName.toLowerCase();
      if (tag === "h3" || tag === "h4" || child.classList.contains("install-tabs-root") || child.id === "demo" || child.classList.contains("chapter-footer")) {
        break;
      }
      if (tag !== "h2") {
        var found = child.querySelectorAll("code, kbd");
        for (var i = 0; i < found.length; i++) codes.push(found[i].textContent.trim());
        texts.push(child.textContent.replace(/\s+/g, " ").trim());
      }
      child = child.nextElementSibling;
    }
    return { primary: [], codes: codes, text: texts.join(" ") };
  }

  function extractCommandPrimary(text) {
    var folded = fold(text).trim();
    var out = [];
    var m = folded.match(/^(riposte(?:\s+[a-z][a-z0-9-]*)?(?:\s+(?:path|docs|check|status|install|list|choose))?)/);
    if (m) {
      out.push(m[1]);
      var parts = m[1].split(/\s+/);
      if (parts.length >= 2) out.push(parts.slice(1).join(" "));
    }
    var flags = folded.match(/--[a-z0-9-]+/g);
    if (flags) {
      for (var f = 0; f < flags.length; f++) out.push(flags[f]);
    }
    return out;
  }

  function collectHeadingScope(headingEl) {
    var tag = headingEl.tagName.toLowerCase();
    var primary = [];
    var codes = [];
    var texts = [];
    var id = headingEl.id || "";

    if (tag === "h4") {
      primary = primary.concat(extractCommandPrimary(cleanHeadingText(headingEl)));
    } else if (tag === "h3") {
      var ownCodes = headingEl.querySelectorAll("code");
      for (var oc = 0; oc < ownCodes.length; oc++) {
        primary.push(fold(ownCodes[oc].textContent.trim()));
      }
    }

    var cursor = headingEl.nextElementSibling;
    while (cursor) {
      var ctag = cursor.tagName.toLowerCase();
      if (
        ctag === "h2" ||
        (tag === "h3" && ctag === "h3") ||
        (tag === "h4" && (ctag === "h3" || ctag === "h4")) ||
        cursor.classList.contains("chapter-footer")
      ) {
        break;
      }
      /* For h4 parent commands, skip nested li[id] children so child entries win their own subcommand queries */
      var hasNestedIdItems = tag === "h4" && cursor.matches("ul.docs-list") && cursor.querySelector("li[id]");
      if (!hasNestedIdItems) {
        if (id.indexOf("cfg-") === 0) {
          var fieldHeads = cursor.querySelectorAll("tbody th code");
          for (var fh = 0; fh < fieldHeads.length; fh++) {
            var fname = fold(fieldHeads[fh].textContent.trim());
            primary.push(fname);
            var dot = fname.indexOf(".");
            if (dot !== -1) primary.push(fname.slice(dot + 1));
          }
        } else if (id.indexOf("-keys") !== -1) {
          var keyCells = cursor.querySelectorAll("tbody td:last-child code");
          for (var kc = 0; kc < keyCells.length; kc++) {
            primary.push(fold(keyCells[kc].textContent.trim()));
          }
        } else if (id === "providers") {
          var provCodes = cursor.querySelectorAll("tbody th code");
          for (var pc = 0; pc < provCodes.length; pc++) {
            primary.push(fold(provCodes[pc].textContent.trim()));
          }
        }
        var found = cursor.querySelectorAll("code, kbd");
        for (var i = 0; i < found.length; i++) codes.push(found[i].textContent.trim());
        texts.push(cursor.textContent.replace(/\s+/g, " ").trim());
      }
      cursor = cursor.nextElementSibling;
    }
    return { primary: primary, codes: codes, text: texts.join(" ") };
  }

  function collectElementOwn(el, isNestedLi) {
    var primary = [];
    var codes = [];
    var found = el.querySelectorAll("code, kbd");
    for (var i = 0; i < found.length; i++) codes.push(found[i].textContent.trim());
    if (isNestedLi && found.length > 0) {
      primary = primary.concat(extractCommandPrimary(found[0].textContent.trim()));
    }
    return { primary: primary, codes: codes, text: el.textContent.replace(/\s+/g, " ").trim() };
  }

  function extractSnippet(bodyText, tokens) {
    var clean = (bodyText || "").replace(/\s+/g, " ").trim();
    if (!clean) return "";
    if (tokens && tokens.length) {
      var folded = fold(clean);
      var hitPos = -1;
      for (var i = 0; i < tokens.length; i++) {
        var idx = folded.indexOf(tokens[i]);
        if (idx !== -1 && (hitPos === -1 || idx < hitPos)) hitPos = idx;
      }
      if (hitPos > 30) {
        var start = Math.max(0, hitPos - 28);
        var space = clean.indexOf(" ", start);
        if (space !== -1 && space < hitPos) start = space + 1;
        var slice = clean.slice(start, start + 115).trim();
        if (start + 115 < clean.length) slice = slice.replace(/\s+\S*$/, "") + "…";
        return "…" + slice;
      }
    }
    if (clean.length <= 120) return clean;
    return clean.slice(0, 120).replace(/\s+\S*$/, "") + "…";
  }

  /* Build deduplicated, narrow-scoped search index with canonical identifiers separate from incidental code */
  var entries = [];
  var seenIds = Object.create(null);
  var candidates = Array.prototype.slice.call(
    article.querySelectorAll(
      "section.docs-chapter[id], #install, #installer, #mise, #manual, #cargo, #demo, h3[id], h4[id], li[id]"
    )
  );

  for (var i = 0; i < candidates.length; i++) {
    var el = candidates[i];
    var id = el.id;
    if (!id || seenIds[id]) continue;
    seenIds[id] = true;

    var tag = el.tagName.toLowerCase();
    var title = "";
    var scopeData = null;
    var specificity = 1;

    if (el.classList.contains("docs-chapter") || id === "install") {
      title = chapterLabel(el);
      scopeData = collectIntroOnly(el);
      specificity = 1;
    } else if (id === "demo" || el.classList.contains("method-panel")) {
      title = chapterLabel(el);
      scopeData = collectElementOwn(el, false);
      specificity = 2;
    } else if (tag === "h3") {
      title = cleanHeadingText(el);
      scopeData = collectHeadingScope(el);
      specificity = 2;
    } else if (tag === "h4") {
      title = cleanHeadingText(el);
      scopeData = collectHeadingScope(el);
      specificity = 3;
    } else if (tag === "li") {
      var firstCode = el.querySelector("code");
      title = firstCode ? firstCode.textContent.trim() : id;
      scopeData = collectElementOwn(el, true);
      specificity = 4;
    } else {
      continue;
    }

    var headingAliases = (HEADING_ALIASES[id] || []).map(fold).filter(Boolean);
    var primaryTokens = scopeData.primary.map(fold).filter(Boolean);
    var codeTokens = scopeData.codes.map(fold).filter(Boolean);

    entries.push({
      id: id,
      order: entries.length,
      specificity: specificity,
      chapter: nearestChapterTitle(el),
      title: title,
      rawBody: scopeData.text,
      titleFold: fold(title),
      headingAliases: headingAliases,
      primaryTokens: primaryTokens,
      primaryFold: primaryTokens.join(" "),
      codeTokens: codeTokens,
      codeFold: codeTokens.join(" "),
      aliasFold: fold(ALIASES[id] || ""),
      bodyFold: fold(scopeData.text)
    });
  }

  function hasExactInList(list, token) {
    for (var k = 0; k < list.length; k++) {
      var raw = list[k];
      if (raw === token) return true;
      var parts = raw.split(/\s+/);
      for (var p = 0; p < parts.length; p++) {
        if (parts[p] === token) return true;
      }
    }
    return false;
  }

  function rankMatches(query) {
    var trimmed = fold(query).trim();
    if (!trimmed) return null;
    var tokens = trimmed.split(/\s+/);
    var hits = [];

    for (var i = 0; i < entries.length; i++) {
      var entry = entries[i];
      var combined =
        entry.primaryFold +
        " " +
        entry.titleFold +
        " " +
        entry.headingAliases.join(" ") +
        " " +
        entry.codeFold +
        " " +
        entry.aliasFold +
        " " +
        entry.bodyFold;
      var ok = true;
      for (var t = 0; t < tokens.length; t++) {
        if (combined.indexOf(tokens[t]) === -1) {
          ok = false;
          break;
        }
      }
      if (!ok) continue;

      var score = 100;
      if (
        hasExactInList(entry.primaryTokens, trimmed) ||
        (entry.primaryTokens.length > 0 &&
          tokens.every(function (tk) { return hasExactInList(entry.primaryTokens, tk); }))
      ) {
        score = 500;
      } else if (
        entry.titleFold === trimmed ||
        entry.titleFold.indexOf(trimmed) === 0 ||
        hasExactInList(entry.headingAliases, trimmed) ||
        (entry.headingAliases.length > 0 &&
          tokens.every(function (tk) {
            return hasExactInList(entry.headingAliases, tk) || entry.titleFold.indexOf(tk) !== -1;
          }))
      ) {
        score = 440;
      } else if (entry.primaryFold.indexOf(trimmed) !== -1) {
        score = 420;
      } else if (entry.titleFold.indexOf(trimmed) !== -1) {
        score = 360;
      } else if (
        hasExactInList(entry.codeTokens, trimmed) ||
        tokens.every(function (tk) { return hasExactInList(entry.codeTokens, tk); })
      ) {
        score = 280;
      } else if (tokens.every(function (tk) { return entry.codeFold.indexOf(tk) !== -1; })) {
        score = 240;
      } else if (tokens.every(function (tk) { return entry.titleFold.indexOf(tk) !== -1 || entry.aliasFold.indexOf(tk) !== -1; })) {
        score = 180;
      }

      hits.push({
        entry: entry,
        score: score + entry.specificity * 10,
        snippet: extractSnippet(entry.rawBody, tokens)
      });
    }

    hits.sort(function (a, b) {
      if (b.score !== a.score) return b.score - a.score;
      return a.entry.order - b.entry.order;
    });
    return hits.slice(0, 20);
  }

  /* Polite status region for search announcements */
  var searchLive = document.createElement("div");
  searchLive.className = "live-status-region";
  searchLive.setAttribute("role", "status");
  searchLive.setAttribute("aria-live", "polite");
  searchLive.setAttribute("aria-atomic", "true");
  document.body.appendChild(searchLive);

  function announceSearch(text) {
    searchLive.textContent = "";
    window.setTimeout(function () {
      searchLive.textContent = text;
    }, 20);
  }

  function navigateToAnchor(id, mobileDetails) {
    var target = document.getElementById(id);
    if (!target) return;
    if (window.__riposteInstallTabs) {
      window.__riposteInstallTabs.revealForTarget(target);
    }
    if (mobileDetails && mobileDetails.open) {
      mobileDetails.open = false;
    }
    window.location.hash = "#" + id;
    var focusEl =
      target.matches("h2, h3, h4") ? target : target.querySelector("h2, h3, h4") || target;
    focusEl.setAttribute("tabindex", "-1");
    focusEl.focus({ preventScroll: false });
    focusEl.addEventListener(
      "blur",
      function () {
        focusEl.removeAttribute("tabindex");
      },
      { once: true }
    );
  }

  /* Wire both desktop and mobile search containers */
  var isFiltering = false;
  var searchWidgets = document.querySelectorAll("[data-docs-search]");
  var mobileDetails = document.querySelector("[data-mobile-contents]");
  var lastSearchInitiator = null;

  for (var w = 0; w < searchWidgets.length; w++) {
    (function (widget) {
      var input = widget.querySelector("[data-search-input]");
      var clearBtn = widget.querySelector("[data-search-clear]");
      var tocTree = widget.parentElement.querySelector("[data-toc-tree]");
      var resultsHost = widget.parentElement.querySelector("[data-search-results]");
      if (!input || !clearBtn || !tocTree || !resultsHost) return;

      widget.hidden = false;
      var announceTimer = null;

      function clearSearch(focusTarget) {
        input.value = "";
        clearBtn.hidden = true;
        isFiltering = false;
        tocTree.hidden = false;
        resultsHost.hidden = true;
        resultsHost.textContent = "";
        if (focusTarget) focusTarget.focus();
      }

      function renderResults() {
        var q = input.value;
        var matches = rankMatches(q);
        if (matches === null) {
          clearSearch(null);
          return;
        }

        isFiltering = true;
        clearBtn.hidden = false;
        tocTree.hidden = true;
        resultsHost.hidden = false;
        resultsHost.textContent = "";

        if (matches.length === 0) {
          var empty = document.createElement("div");
          empty.className = "search-empty";
          var msg = document.createElement("p");
          msg.textContent = "No matching section";
          var btn = document.createElement("button");
          btn.type = "button";
          btn.className = "docs-search-clear";
          btn.textContent = "Clear search";
          btn.addEventListener("click", function () {
            clearSearch(input);
          });
          empty.appendChild(msg);
          empty.appendChild(btn);
          resultsHost.appendChild(empty);
        } else {
          var list = document.createElement("ul");
          list.className = "search-results";
          for (var j = 0; j < matches.length; j++) {
            (function (hit) {
              var item = hit.entry;
              var li = document.createElement("li");
              var a = document.createElement("a");
              a.className = "search-result-link";
              a.href = "#" + item.id;
              var chap = document.createElement("span");
              chap.className = "search-result-chapter";
              chap.textContent = item.chapter;
              var title = document.createElement("span");
              title.className = "search-result-title";
              title.textContent = item.title;
              var snip = document.createElement("span");
              snip.className = "search-result-snippet";
              snip.textContent = hit.snippet;
              a.appendChild(chap);
              a.appendChild(title);
              if (hit.snippet) a.appendChild(snip);
              a.addEventListener("click", function (event) {
                event.preventDefault();
                clearSearch(null);
                navigateToAnchor(item.id, mobileDetails);
              });
              li.appendChild(a);
              list.appendChild(li);
            })(matches[j]);
          }
          resultsHost.appendChild(list);
        }

        if (announceTimer) window.clearTimeout(announceTimer);
        announceTimer = window.setTimeout(function () {
          announceSearch(
            matches.length === 0
              ? "No matching section"
              : matches.length + (matches.length === 1 ? " matching section" : " matching sections")
          );
        }, 150);
      }

      input.addEventListener("input", renderResults);
      clearBtn.addEventListener("click", function () {
        clearSearch(input);
      });

      input.addEventListener("keydown", function (event) {
        if (event.key === "Enter") {
          var firstLink = resultsHost.querySelector("a.search-result-link");
          if (firstLink) {
            event.preventDefault();
            firstLink.click();
          }
        } else if (event.key === "Escape") {
          event.preventDefault();
          if (input.value) {
            clearSearch(input);
          } else if (mobileDetails && mobileDetails.open && mobileDetails.contains(input)) {
            mobileDetails.open = false;
            var summary = mobileDetails.querySelector("summary");
            if (summary) summary.focus();
          } else if (
            lastSearchInitiator &&
            lastSearchInitiator.isConnected &&
            (!mobileDetails || !mobileDetails.contains(lastSearchInitiator)) &&
            typeof lastSearchInitiator.focus === "function"
          ) {
            lastSearchInitiator.focus();
          } else {
            input.blur();
          }
        }
      });

      /* Close mobile disclosure when ordinary TOC link clicked */
      tocTree.addEventListener("click", function (event) {
        var anchor = event.target.closest("a[href^='#']");
        if (anchor && mobileDetails && mobileDetails.open) {
          event.preventDefault();
          navigateToAnchor(anchor.getAttribute("href").slice(1), mobileDetails);
        }
      });
    })(searchWidgets[w]);
  }

  /* Scoped `/` shortcut ONLY when focus is on a Docs contents link or mobile summary */
  document.addEventListener("keydown", function (event) {
    if (
      event.key !== "/" ||
      event.ctrlKey ||
      event.metaKey ||
      event.altKey ||
      event.repeat ||
      event.isComposing
    ) {
      return;
    }
    var active = document.activeElement;
    if (!active) return;
    if (active.matches("input, textarea, select, [contenteditable]")) return;

    var inDesktopToc = active.closest("[data-desktop-toc]");
    var inMobileSummary = active.closest("[data-mobile-contents] > summary");
    var inMobileToc = active.closest("[data-mobile-contents] [data-toc-tree]");

    if (inDesktopToc) {
      var deskInput = inDesktopToc.querySelector("[data-search-input]");
      if (deskInput) {
        event.preventDefault();
        lastSearchInitiator = active;
        deskInput.focus();
      }
    } else if (inMobileSummary || inMobileToc) {
      if (mobileDetails) {
        event.preventDefault();
        lastSearchInitiator = mobileDetails.querySelector("summary") || active;
        mobileDetails.open = true;
        var mobInput = mobileDetails.querySelector("[data-search-input]");
        if (mobInput) mobInput.focus();
      }
    }
  });

  /* Mobile "Contents" return links reopen mobile disclosure */
  var returnLinks = document.querySelectorAll("[data-return-contents]");
  for (var r = 0; r < returnLinks.length; r++) {
    returnLinks[r].addEventListener("click", function (event) {
      if (mobileDetails && window.innerWidth < 1024) {
        event.preventDefault();
        mobileDetails.open = true;
        var summary = mobileDetails.querySelector("summary");
        if (summary) {
          summary.scrollIntoView();
          summary.focus();
        }
      }
    });
  }

  /* Active location tracking & dynamic right "In this chapter" rail */
  (function initLocationSpy() {
    var chapters = Array.prototype.slice.call(article.querySelectorAll("#install, #demo, section.docs-chapter[id]"));
    var tocTrees = document.querySelectorAll("[data-toc-tree]");
    var rightRail = document.querySelector("[data-docs-right-rail]");
    var rightRailList = document.querySelector("[data-chapter-sublinks]");
    var mobileCurrent = document.querySelector("[data-mobile-current]");
    if (!chapters.length) return;
    if (rightRail) rightRail.hidden = false;

    var allTracked = [];
    for (var i = 0; i < chapters.length; i++) {
      var ch = chapters[i];
      var chTitle = chapterLabel(ch);
      var subs = Array.prototype.slice.call(ch.querySelectorAll("h3[id], h4[id]"));
      allTracked.push({
        chapterId: ch.id,
        chapterTitle: chTitle,
        el: ch,
        subs: subs.map(function (s) {
          return {
            id: s.id,
            title: cleanHeadingText(s),
            el: s
          };
        })
      });
    }

    var lastChapterId = "";
    var lastSubId = "";
    var scheduled = false;

    function computeActive() {
      scheduled = false;
      if (isFiltering) return;

      var stickyPx = window.innerWidth >= 1024 && window.innerHeight >= 640 ? 80 : 48;
      var threshold = stickyPx + 24;
      var atBottom = window.innerHeight + window.scrollY >= document.documentElement.scrollHeight - 4;

      var activeChapter = allTracked[0];
      if (atBottom) {
        activeChapter = allTracked[allTracked.length - 1];
      } else {
        for (var i = 0; i < allTracked.length; i++) {
          var rect = allTracked[i].el.getBoundingClientRect();
          if (rect.top <= threshold) {
            activeChapter = allTracked[i];
          }
        }
      }

      var activeSub = null;
      if (activeChapter.subs.length) {
        for (var j = 0; j < activeChapter.subs.length; j++) {
          var srect = activeChapter.subs[j].el.getBoundingClientRect();
          if (srect.top <= threshold) {
            activeSub = activeChapter.subs[j];
          }
        }
      }

      var subId = activeSub ? activeSub.id : "";
      if (activeChapter.chapterId === lastChapterId && subId === lastSubId) return;
      lastChapterId = activeChapter.chapterId;
      lastSubId = subId;

      /* A heading may be absent from an index. Fall back to its chapter in that tree. */
      for (var k = 0; k < tocTrees.length; k++) {
        var tree = tocTrees[k];
        var previous = tree.querySelector("[aria-current]");
        var ancestor = tree.querySelector("[data-toc-ancestor]");
        if (previous) previous.removeAttribute("aria-current");
        if (ancestor) ancestor.removeAttribute("data-toc-ancestor");

        var chapterLink = tree.querySelector('a[href="#' + activeChapter.chapterId + '"]');
        var subLink = subId && tree.querySelector('a[href="#' + subId + '"]');
        var current = subLink || chapterLink;
        if (current) current.setAttribute("aria-current", "location");
        if (subLink && chapterLink) chapterLink.setAttribute("data-toc-ancestor", "true");
      }

      if (mobileCurrent) {
        mobileCurrent.textContent = activeChapter.chapterTitle;
      }

      if (rightRailList) {
        rightRailList.textContent = "";
        for (var m = 0; m < activeChapter.subs.length; m++) {
          var sub = activeChapter.subs[m];
          var li = document.createElement("li");
          var a = document.createElement("a");
          a.className = "toc-link";
          a.href = "#" + sub.id;
          a.textContent = sub.title;
          if (sub.id === subId) a.setAttribute("aria-current", "location");
          li.appendChild(a);
          rightRailList.appendChild(li);
        }
      }
    }

    function requestUpdate() {
      if (!scheduled) {
        scheduled = true;
        window.requestAnimationFrame(computeActive);
      }
    }

    window.addEventListener("scroll", requestUpdate, { passive: true });
    window.addEventListener("resize", requestUpdate, { passive: true });
    computeActive();
  })();

  window.__riposteDocsSearch = {
    rank: rankMatches,
    entries: entries
  };
})();
