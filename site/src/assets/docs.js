"use strict";
(() => {
  const chapters = all(".chapter");
  const chapterLinks = all("#contents a");
  const rail = one(".guide-index");
  const outline = one(".chapter-nav .outline");
  const small = matchMedia("(max-width:52rem)");
  const tablet = matchMedia("(max-width:68rem)");
  const drawer = one("#chapters");
  const finder = one("#finder");
  const query = one("#query");
  const results = one("#results");
  const methods = all(".method-tab");
  const desktopTabs = all(".desktop-tab");
  const label = (node) => node.textContent.trim().replace(/\s+/g, " ");
  const jump = (id) => document.getElementById(id);
  const fragment = () => location.hash.slice(1);
  const methodForHash = () => methods.find((link) => link.hash === location.hash);
  const desktopTabForHash = () => desktopTabs.find((link) => link.hash === location.hash);
  let chapter,
    selection,
    frame = 0;

  // Enhance the original anchor links so all four installation methods also work without JS.
  function tabset(list, buttons, panels, prefix, initial, linkHash) {
    list.hidden = false;
    list.setAttribute("role", "tablist");
    function activate(index, fromKeyboard = false) {
      buttons.forEach((b, i) => {
        b.tabIndex = i === index ? 0 : -1;
        b.setAttribute("aria-selected", i === index);
        panels[i].hidden = i !== index;
      });
      if (fromKeyboard) buttons[index].focus({ preventScroll: true });
    }
    function choose(index, keyboard) {
      activate(index, keyboard);
      if (linkHash && location.hash !== buttons[index].hash)
        history.pushState(null, "", buttons[index].hash);
      schedule();
    }
    buttons.forEach((b, i) => {
      const panel = panels[i];
      panel.id ||= prefix + "-panel-" + i;
      b.id = prefix + "-tab-" + i;
      b.setAttribute("role", "tab");
      b.setAttribute("aria-controls", panel.id);
      panel.setAttribute("role", "tabpanel");
      panel.setAttribute("aria-labelledby", b.id);
      panel.tabIndex = 0;
      b.addEventListener("click", (e) => {
        if (e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
        e.preventDefault();
        choose(i, false);
      });
      b.addEventListener("keydown", (e) => {
        const to = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: buttons.length - 1, " ": i }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        if (e.key === " ") choose(i, true);
        else buttons[(to + buttons.length) % buttons.length].focus();
      });
    });
    activate(initial);
    return activate;
  }
  const install = tabset(
    one(".method-nav"),
    methods,
    all(".method-panel"),
    "method",
    Math.max(0, methods.indexOf(methodForHash())),
    true,
  );
  const desktopInstall = one(".desktop-nav")
    ? tabset(
        one(".desktop-nav"),
        desktopTabs,
        all(".desktop-panel"),
        "desktop-install",
        Math.max(0, desktopTabs.indexOf(desktopTabForHash())),
        true,
      )
    : null;
  tabset(one(".phone-step-tabs"), all(".step-tab"), all("[data-step-panel]"), "phone", 0, false);

  // Highlight with text nodes only. The copy action always uses the untouched source.
  function highlight(code, language) {
    const raw = code.textContent;
    const tokens =
      language === "toml" || language === "json"
        ? /(#.*$)|("[^"\n]*")|(^\s*\[+[\w.-]+\]+)|(\b(?:true|false|\d+)\b)|(^[\w.-]+(?=\s*=))/gm
        : /(# .*$)|("[^"\n]*")|(^[\w.\/-]+|\|\s*sh\b)|(--?[\w-]+)|(\bhttps?:\/\/\S+)/gm;
    let pos = 0;
    for (const match of raw.matchAll(tokens)) {
      if (!pos) code.replaceChildren();
      const token = document.createElement("span");
      token.className = match[1]
        ? "syn-comment"
        : match[2]
          ? "syn-string"
          : match[3]
            ? "syn-first"
            : match[4]
              ? "syn-arg"
              : language === "sh"
                ? "syn-url"
                : "syn-first";
      if (token.className === "syn-url") {
        match[0].split(/(?<=\/)(?!\/)/).forEach((part, i) => {
          if (i > 1) token.append(document.createElement("wbr"));
          token.append(part);
        });
      } else token.textContent = match[0];
      code.append(raw.slice(pos, match.index), token);
      pos = match.index + match[0].length;
    }
    if (pos) code.append(raw.slice(pos));
  }
  const codeObserver = new ResizeObserver((entries) => {
    for (const { target } of entries) {
      if (target.scrollHeight > target.clientHeight || target.scrollWidth > target.clientWidth)
        target.tabIndex = 0;
      else target.removeAttribute("tabindex");
    }
  });
  all(".code-box").forEach((box) => {
    const code = one("code", box);
    codeObserver.observe(code.parentElement);
    const raw = code.textContent;
    const title = one(".code-lang", box);
    const lang = title ? label(title).split(" · ")[0] : "sh";
    const language = ["toml", "json", "text", "tsv"].includes(lang) ? lang : "sh";
    if (title) {
      title.textContent = label(title).replace(/^sh · /, "");
      title.insertAdjacentHTML("afterbegin", icon(language === "sh" ? "prompt" : "columns"));
    }
    if (language === "sh") box.classList.add("shell-code");
    if (!["text", "tsv"].includes(language)) highlight(code, language);
    const button = one("[data-copy-btn]", box);
    if (!button || !window.isSecureContext || !navigator.clipboard) return;
    if (title) one(".code-box-head", box).append(button);
    button.hidden = false;
    const normal = icon("copy") + "Copy";
    button.innerHTML = normal;
    button.setAttribute("aria-label", "Copy " + (title ? label(title) : "demo command"));
    let timer;
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(raw);
        button.innerHTML = icon("check") + "Copied";
        button.classList.add("is-copied");
        clearTimeout(timer);
        timer = setTimeout(() => {
          button.classList.remove("is-copied");
          button.innerHTML = normal;
        }, 1700);
        notify("Copied to clipboard");
      } catch {
        const range = document.createRange();
        range.selectNodeContents(code);
        window.getSelection().removeAllRanges();
        window.getSelection().addRange(range);
        notify("Text selected. Use your device’s Copy action.");
      }
    };
  });

  // Keep the table relationships when rows reflow at small widths.
  all(".data-table").forEach((table) => {
    const heads = Array.from(table.tHead.rows[0].cells).map(label);
    table.dataset.kind = table.closest("#keymap")
      ? "keys"
      : table.closest("#configuration")
        ? "settings"
        : heads.length === 2
          ? "pair"
          : "general";
    table.setAttribute("role", "table");
    all("thead,tbody", table).forEach((section) => section.setAttribute("role", "rowgroup"));
    for (const row of table.rows) {
      row.setAttribute("role", "row");
      Array.from(row.cells).forEach((cell, i) => {
        cell.setAttribute(
          "role",
          cell.tagName === "TD" ? "cell" : cell.scope === "row" ? "rowheader" : "columnheader",
        );
        cell.dataset.column = heads[i];
      });
    }
  });
  all(".docs-cmd-head").forEach((heading) => {
    const signature = label(heading);
    const name = signature.match(/^riposte(?: [a-z]+)?/)[0];
    const command = document.createElement("b");
    command.textContent = name;
    const tail = signature
      .slice(name.length)
      .split(/(--[\w-]+)/g)
      .map((part) => {
        if (!part.startsWith("--")) return part;
        const flag = document.createElement("span");
        flag.className = "cli-flag";
        flag.textContent = part;
        return flag;
      });
    heading.firstChild.replaceWith(command, ...tail);
  });

  // Short rail labels keep the full command signatures in the article.
  const captions = {
    install: "Installation methods",
    verify: "Verify installation",
    demo: "Offline demo",
    requirements: "System requirements",
    setup: "Teams and clones",
    doctor: "Run diagnostics",
    upgrade: "Upgrade",
    scope: "Which PRs appear",
    groups: "Attention groups",
    find: "Find a PR",
    freshness: "Refresh and cache",
    providers: "Providers",
    picker: "Agent picker",
    skills: "Install skills",
    sessions: "Sessions",
    attack: "Attack",
    defend: "Defend",
    fleche: "Flèche",
    "riposte-skill": "Configuration skill",
    finish: "Hold and auto",
    ask: "Questions",
    hold: "Go ahead",
    "not-yet": "Not yet",
    narrow: "Narrow layout",
    rex: "Rex integration",
    interruptions: "When to alert",
    quiet: "Quiet hours",
    metrics: "Working hours",
    reports: "Reports",
    "cfg-scope": "Top-level scope",
    "board-keys": "Board controls",
    "decision-keys": "Decisions",
    "week-keys": "Week view",
    "editing-keys": "Editing and remapping",
    "cli-global": "Global options",
    "cli-user": "User commands",
    "cli-dashboard": "riposte",
    "cli-protocol": "Skill protocol",
    "cli-files": "TOML files",
    "cli-exits": "Exit codes",
    permissions: "Permissions",
    "local-data": "Local data",
    outbound: "Outbound traffic",
    "installation-help": "Installation and PATH",
    "missing-pr": "Missing PRs",
    "launch-help": "Agent sessions",
    "decision-help": "Blocked decisions",
    "terminal-help": "Terminal display",
    "report-help": "Week and reports",
  };
  const sections = chapters.map((item, i) => {
    const points = [item, ...all("h3[id], h4[id], #demo", item)];
    return points.map((target) => ({
      target,
      name:
        captions[target.id] ||
        (target === item
          ? label(chapterLinks[i])
          : target.matches("h4")
            ? target.id.slice(4)
            : label(target)),
    }));
  });
  function keepInView(container, el) {
    const view = container.getBoundingClientRect();
    const rect = el.getBoundingClientRect();
    const top = container === rail ? one(".launch-search").getBoundingClientRect().bottom + 8 : view.top;
    if (rect.top < top) container.scrollTop -= top - rect.top + 10;
    else if (rect.bottom > view.bottom) container.scrollTop += rect.bottom - view.bottom + 10;
  }
  function mark(links, id) {
    for (const link of links) {
      if (link.hash === "#" + id) link.setAttribute("aria-current", "location");
      else link.removeAttribute("aria-current");
    }
  }
  function showChapter(index) {
    const entry = chapterLinks[index];
    mark(chapterLinks, chapters[index].id);
    one("[data-open-index] span").textContent = label(entry);
    one(".try-board").hidden = index !== 0;
    outline.replaceChildren();
    for (const { target, name } of sections[index]) {
      const link = document.createElement("a");
      link.textContent = name;
      link.href = "#" + target.id;
      if (target.matches("h4")) link.className = "is-command";
      outline.append(link);
    }
    if (tablet.matches && !small.matches) entry.after(outline);
    else one(".chapter-nav .guide-label").after(outline);
    if (!small.matches) keepInView(rail, entry);
  }
  function update() {
    frame = 0;
    const cutoff = parseFloat(getComputedStyle(chapters[0]).scrollMarginTop) + 10;
    const bottom = scrollY + innerHeight >= root.scrollHeight - 3;
    const { index, id } = window.__riposteDocsSearch.readingPosition(chapters, sections, cutoff, bottom);
    if (chapter !== index) {
      chapter = index;
      showChapter(index);
      selection = null;
    }
    if (selection === id) return;
    selection = id;
    mark(outline.children, id);
    if (!small.matches && !tablet.matches) keepInView(one(".chapter-nav"), one("[aria-current]", outline));
    if (!small.matches && tablet.matches && selection !== chapters[chapter].id)
      keepInView(rail, one("[aria-current]", outline));
  }
  function schedule() {
    if (!frame) frame = requestAnimationFrame(update);
  }
  addEventListener("scroll", schedule, { passive: true });
  addEventListener("resize", schedule);
  for (const media of [tablet, small])
    media.onchange = () => {
      chapter = null;
      schedule();
      if (drawer.open) drawer.close();
    };
  new ResizeObserver(schedule).observe(one("#main"));
  function openChapters() {
    const body = one(".drawer-body");
    const groups = all(".guide-group", rail).map((group) => group.cloneNode(true));
    body.replaceChildren(...groups);
    one(".outline", body)?.remove();
    const link = one("a[aria-current]", body);
    if (link) link.after(outline.cloneNode(true));
    drawer.showModal();
    if (link) keepInView(body, link);
  }
  one("[data-open-index]").onclick = openChapters;
  drawer.addEventListener("click", (e) => {
    if (e.target.closest("a")) drawer.close();
  });
  function follow() {
    if (!fragment() || fragment() === "install") install(0);
    if (desktopInstall && fragment() === "desktop-build") desktopInstall(0);
    const method = methodForHash();
    const desktopTab = desktopTabForHash();
    if (method) {
      install(methods.indexOf(method));
      jump("install").scrollIntoView();
    } else if (desktopInstall && desktopTab) {
      desktopInstall(desktopTabs.indexOf(desktopTab));
      jump("desktop-build").scrollIntoView();
    } else if (fragment() === "contents" && small.matches) openChapters();
    else {
      const target = jump(fragment());
      if (target && target.closest(".doc")) target.scrollIntoView();
    }
    schedule();
  }
  addEventListener("hashchange", follow);
  update();
  if (location.hash) {
    follow();
    document.fonts.ready.then(follow);
  }

  // The static article is indexed before decorative syntax and table labels are added.
  const index = window.__riposteDocsSearch;
  const quick = ["install", "desktop", "first-run", "workflows", "keymap", "configuration", "cli", "troubleshooting"];
  let matches = [],
    cursor = 0;
  function chooseResult(i, scroll) {
    if (!matches.length) return;
    cursor = (i + matches.length) % matches.length;
    Array.from(results.children).forEach((el, k) => el.setAttribute("aria-selected", cursor === k));
    query.setAttribute("aria-activedescendant", results.children[cursor].id);
    if (scroll) keepInView(results, results.children[cursor]);
  }
  function search() {
    const q = query.value.trim();
    matches = q
      ? index.rank(q)
      : quick.map((id) => ({ entry: index.entries.find((item) => item.id === id) }));
    results.replaceChildren();
    query.removeAttribute("aria-activedescendant");
    one("#result-count").textContent = q
      ? matches.length + (matches.length === 1 ? " result" : " results")
      : "Quick links";
    if (!matches.length)
      results.innerHTML = '<p class="empty">No matching sections. Try a command, setting or shortcut.</p>';
    matches.forEach(({ entry: item, snippet }, i) => {
      const row = document.createElement("div");
      row.className = "result";
      row.id = "match-" + i;
      row.setAttribute("role", "option");
      row.innerHTML = icon("book") + "<div><strong></strong><small></small></div>" + icon("enter");
      one("strong", row).textContent = item.title;
      const info = item.chapter !== item.title ? item.chapter + " · " : "";
      one("small", row).textContent = info + (snippet || item.rawBody).slice(0, 135);
      row.onpointermove = () => {
        if (cursor !== i) chooseResult(i, false);
      };
      row.onclick = () => openResult(i);
      results.append(row);
    });
    results.scrollTop = 0;
    chooseResult(0, false);
  }
  function openResult(i) {
    if (!matches[i]) return;
    const id = matches[i].entry.id;
    finder.close();
    if (location.hash !== "#" + id) history.pushState(null, "", "#" + id);
    const target = jump(id);
    for (let node = target.parentElement; node; node = node.parentElement) {
      if (node.tagName === "DETAILS") node.open = true;
    }
    follow();
    if (!target.hasAttribute("tabindex")) target.tabIndex = -1;
    target.focus({ preventScroll: true });
  }
  function openSearch() {
    if (finder.open) return;
    if (drawer.open) drawer.close();
    menus();
    query.value = "";
    search();
    finder.showModal();
    query.focus();
  }
  query.oninput = search;
  query.onkeydown = (e) => {
    if (e.isComposing) return;
    if (e.key === "Escape") {
      e.preventDefault();
      finder.close();
      return;
    }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      chooseResult(cursor + (e.key === "ArrowDown" ? 1 : -1), true);
    }
    if (e.key === "Enter") {
      e.preventDefault();
      openResult(cursor);
    }
  };
  all("[data-search]").forEach((button) => (button.onclick = openSearch));
  document.addEventListener("keydown", (e) => {
    if (e.defaultPrevented || e.isComposing || e.target.closest("input,textarea,[contenteditable]")) return;
    if (
      (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey) ||
      ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k")
    ) {
      e.preventDefault();
      openSearch();
    }
  });
  all("[data-dismiss]").forEach((button) => (button.onclick = () => button.closest("dialog").close()));
  for (const dialog of [drawer, finder]) {
    dialog.addEventListener("click", (e) => {
      const r = dialog.getBoundingClientRect();
      if (
        e.target === dialog &&
        (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)
      )
        dialog.close();
    });
  }
})();
