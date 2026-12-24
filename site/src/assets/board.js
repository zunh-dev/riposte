"use strict";
(() => {
  const terminal = one(".terminal");
  const preview = terminal.parentElement;
  const board = one("#demo-board");
  const expanded = one("#expanded");
  const expand = one("#term-expand");
  const tone = one("#term-theme");
  const teams = ["All", "WEB", "API", "KIT"];
  const groups = {
    needs: ["🔔", "Needs you"],
    agent: ["🤖", "Delegated"],
    waiting: ["⏳", "Waiting"],
    done: ["🎉", "Done today"],
  };
  const sample = [
    {
      id: 95,
      team: "WEB",
      repo: "web-app",
      by: "you",
      title: "WEB-311 Mark months held",
      age: "Overdue · 9h",
      agent: "Claude",
      status: "asks to merge",
      group: "needs",
    },
    {
      id: 121,
      team: "API",
      repo: "api",
      by: "@Mina",
      title: "API-408 Export history",
      age: "45m",
      agent: "Antigravity",
      status: "asks — Include archives?",
      group: "needs",
    },
    {
      id: 64,
      team: "KIT",
      repo: "design-kit",
      by: "bot",
      title: "Update tokens to 4.2.1",
      age: "18m",
      status: "Package update ready",
      group: "needs",
    },
    {
      id: 118,
      team: "API",
      repo: "api",
      by: "@Aiko",
      title: "API-402 Retry webhook",
      age: "15m",
      agent: "Codex",
      status: "rechecking",
      group: "agent",
      blocker: '<span class="urgent">1 review point open</span>',
      note: "One of your review points is still open. Codex will recheck the fix.",
    },
    {
      id: 98,
      team: "WEB",
      repo: "web-app",
      by: "you",
      title: "WEB-319 Date picker",
      age: "10m",
      agent: "Grok",
      status: "watching",
      group: "agent",
      blocker: 'Waiting for <span class="pink">Mina</span>',
      note: "Grok is watching for Mina’s review.",
    },
    {
      id: 99,
      team: "WEB",
      repo: "web-app",
      by: "you",
      title: "WEB-324 Sidebar width",
      age: "5m",
      status: "Checks running",
      group: "waiting",
      note: "Required checks are still running.",
    },
    {
      id: 72,
      team: "KIT",
      repo: "design-kit",
      by: "you",
      title: "KIT-90 Form labels",
      age: "4m",
      status: "Waiting for 2 reviews",
      group: "waiting",
      note: "Two reviewers still need to approve this change.",
    },
    {
      id: 61,
      team: "KIT",
      repo: "design-kit",
      by: "@Aiko",
      title: "KIT-88 Focus rings",
      age: "Merged 13:50",
      group: "done",
    },
    {
      id: 115,
      team: "API",
      repo: "api",
      by: "you",
      title: "API-399 Parse dates",
      age: "Merged 13:10",
      group: "done",
    },
    {
      id: 94,
      team: "WEB",
      repo: "web-app",
      by: "you",
      title: "WEB-307 Save filters",
      age: "Merged 12:20",
      group: "done",
    },
  ];
  let rows, team, id, panel, focused, folded;
  const matches = (row, t) => t === "All" || row.team === t;
  const count = (t) => rows.filter((row) => row.group === "needs" && matches(row, t)).length;
  const inGroup = (group) => rows.filter((row) => row.group === group && matches(row, team));
  const visible = () => Object.keys(groups).flatMap(inGroup);
  const current = () => rows.find((p) => p.id === id);
  function reset() {
    rows = sample.map((p) => ({ ...p }));
    team = "All";
    id = rows[0].id;
    panel = "base";
    focused = false;
    folded = new Set(["agent", "waiting", "done"]);
  }

  // Text cells keep the TUI legible and selectable. Decorative rules stay out of speech output.
  const glyph = (text) => `<span aria-hidden="true" class="glyph">${text}</span>`;
  const rule = '<span class="rule" aria-hidden="true">' + "─".repeat(100) + "</span>";
  const topic = (text) => `<div class="topic">${text}${rule}</div>`;
  const ownerTone = (row) => (row.by === "you" ? "aqua" : "pink");
  function entry(row) {
    const color = ownerTone(row);
    const done = row.group === "done";
    const age = done ? "green" : row.id === 95 && row.group === "needs" ? "urgent" : "";
    const agent = row.agent ? `<span class="sky">${row.agent}</span> ` : "";
    let status = agent + (row.status || "");
    if (row.blocker) status = `<span>${row.blocker}</span><span>${status}</span>`;
    return `<button class="entry ${done ? "merged" : ""}" data-id="${row.id}" aria-pressed="${row.id === id}">
      <span class="identity"><span class="repo">${row.repo}</span><span class="${color}">#${row.id}</span></span>
      <span class="byline">by <span class="${color}">${row.by}</span></span>
      <span class="subject">${row.title}</span>
      <span class="age ${age}">${row.age}</span>
      ${done ? "" : `<span class="status-text ${row.id === 64 && !row.agent ? "green" : ""}">${status}</span>`}
    </button>`;
  }
  function group(key) {
    const list = inGroup(key);
    if (!list.length && key !== "needs") return "";
    const [mark, title] = groups[key];
    const label = glyph(mark) + title + "<span>" + list.length + "</span>" + rule;
    return `<div class="group ${key} ${folded.has(key) ? "folded" : ""}">
      <div class="group-title">${label}</div>
      <button class="group-title group-switch" data-group="${key}" aria-controls="rows-${key}" aria-expanded="${!folded.has(key)}">${label}${glyph(folded.has(key) ? "[+]" : "[−]")}</button>
      <div class="group-rows" id="rows-${key}">${list.map(entry).join("") || '<div class="empty">Nothing waiting on you.</div>'}</div>
    </div>`;
  }
  function action(name, key, title) {
    return `<button data-action="${name}" data-key="${key}"><span class="bracket" aria-hidden="true">[ </span>${key ? `<kbd>${key}</kbd> ` : ""}${title}<span class="bracket" aria-hidden="true"> ]</span></button>`;
  }
  const commands = (...buttons) => '<div class="commands">' + buttons.join("") + "</div>";
  const facts = (list) =>
    '<ul class="facts">' +
    list.map((item) => '<li><span class="green">✓</span> ' + item + "</li>").join("") +
    "</ul>";
  function detail(row) {
    const intro = `<h3>${row.title}</h3>
      <div class="dim">acme/<b>${row.repo}</b><span class="${ownerTone(row)}">#${row.id}</span>${row.id === 95 ? " · 3f9c2ab" : ""} · by <span class="${ownerTone(row)}">${row.by}</span></div>`;
    if (panel === "help")
      return `<h3>Keyboard shortcuts</h3>
      ${topic("Board")}
      <dl class="pairs">
        <dt>↑↓</dt><dd>Move between PRs</dd>
        <dt>←→</dt><dd>Switch team</dd>
        <dt>0–3</dt><dd>All, WEB, API, KIT</dd>
        <dt>Space</dt><dd>Focus details</dd>
        <dt>Esc</dt><dd>Go back</dd>
      </dl>
      ${topic("Selected PR")}
      <dl class="pairs">
        <dt>g / n</dt><dd>Inspect or defer a plan</dd>
        <dt>y</dt><dd>Confirm a demo plan</dd>
        <dt>Enter</dt><dd>Open a question</dd>
        <dt>1–3</dt><dd>Choose a reply</dd>
        <dt>f</dt><dd>Try Flèche on a bot update</dd>
      </dl>
      ${topic("Preview")}Sample data only. No GitHub writes.
      ${commands(action("close-help", "Esc", "Back"))}`;
    if (row.group === "done")
      return (
        intro +
        topic("Done today") +
        `<div class="green">✓ ${row.age}</div><div class="dim">No action needed.</div>`
      );
    if (row.group === "waiting")
      return intro + topic("Waiting") + `<div>${row.status}</div><div class="dim">${row.note}</div>`;
    if (row.group === "agent")
      return (
        intro +
        `<div><span class="sky">${row.agent}</span> ${row.status}</div>
      ${topic("Delegated")}
      <div>${row.blocker || row.status}</div><div class="dim">${row.note}</div>
      ${row.id === 118 || row.id === 98 ? "" : commands(action("reset", "", "Reset demo"))}`
      );
    if (row.id === 121)
      return (
        intro +
        `
      ${topic(glyph("🙋") + '<span class="sky">Antigravity asks</span>')}
      <h3>Include archives?</h3>
      <div class="paragraph">Mina expects archived items.<br>Two integrations depend on the current export format.</div>
      <div class="commands stacked">
        ${action("omit", "1", "Leave them out (recommended)")}
        ${action("add", "2", "Include them")}
        ${action("flag", "3", "Add an opt-in query flag")}
      </div>
      ${topic("In progress")}
      <span class="dim">Antigravity is testing the export.</span>`
      );
    if (row.id === 64)
      return (
        intro +
        `
      ${topic("Package update")}
      <div class="green">Update ready</div>
      <div class="paragraph">Check release notes and the lockfile with Flèche. The agent will ask if code changes are needed.</div>
      ${commands(action("fleche", "f", "Try Flèche"))}`
      );
    if (panel === "plan")
      return `<h3>Confirm merge</h3>
      <div class="dim">acme/web-app<span class="aqua">#95</span></div>
      <dl class="pairs paragraph">
        <dt>Agent</dt><dd class="sky">Claude</dd>
        <dt>Action</dt><dd>Squash and merge into main</dd>
        <dt>Commit</dt><dd><b>3f9c2ab49786adc0a21b56c0a556ea2193eb5d10</b></dd>
        <dt>Checks</dt><dd class="green">✓ Required checks passing</dd>
        <dt>Reviews</dt><dd class="green">✓ Approved by Mina</dd>
        <dt>Impact</dt><dd>Deploys web-app after merge</dd>
      </dl>
      ${topic("Review summary")}
      Verified monthly hold boundaries and rollback tests. All three review points from Mina are resolved.
      ${topic("Merge plan")}
      Squash WEB-311 Mark months held into main
      <div class="dim paragraph">Demo only. Nothing is sent to GitHub.</div>
      ${commands(action("confirm", "y", "Confirm go ahead"), action("cancel", "Esc", "Cancel"))}`;
    if (panel === "defer")
      return (
        intro +
        topic("Not yet") +
        `
      Claude will wait and ask again.
      <div class="commands stacked">
        ${action("wait", "1", "Wait for me")}
        ${action("release", "2", "After the release")}
        ${action("look", "3", "I want to look first")}
        ${action("cancel", "Esc", "Cancel")}
      </div>`
      );
    return (
      intro +
      `
      <div class="dim"><span class="sky">Claude</span> · author · hold</div>
      ${topic("Ready to merge")}
      ${facts(["Required checks passing", "Approved by Mina", "No merge conflicts", "3 threads resolved"])}
      ${topic("Claude asks to merge")}
      <div>Squash into main</div>
      <div class="dim">Deploys web-app after merge</div>
      ${commands(action("plan", "g", "Go ahead"), action("defer", "n", "Not yet"))}
      ${topic("History")}
      <ul class="history">
        <li><time>14:10</time>${glyph("✅")}Approved by Mina</li>
        <li><time>13:35</time>${glyph("🔧")}You pushed 3f9c2ab</li>
        <li><time>12:55</time>${glyph("❌")}Mina requested changes (3)</li>
        <li><time>11:30</time>${glyph("🔧")}You pushed 7b31ec9</li>
      </ul>`
    );
  }
  function render(focus = "", message = "") {
    const row = current();
    board.innerHTML = `
      <div class="screen">
        <div class="term-head">
          <span class="term-logo">${glyph("🤺")}Riposte</span>
          <div class="filters" role="group" aria-label="Filter by team">
            ${teams.map((t) => `<button data-team="${t}" aria-pressed="${team === t}">${t} <span>(${count(t)})</span></button>`).join("")}
          </div>
          <span class="uptodate">Up to date</span>
        </div>
        <div class="panes ${focused ? "inspecting" : ""}">
          <div class="queue">${Object.keys(groups).map(group).join("")}</div>
          <div class="info" role="region" aria-label="Selected pull request" tabindex="-1">
            <button class="back" data-action="back">← Back to list</button>
            ${detail(row)}
          </div>
        </div>
        <div class="term-foot">
          <span><kbd>↑↓</kbd> Move</span><span><kbd>←→</kbd> Team</span><span><kbd>Space</kbd> Details</span>
          ${row.group === "needs" && row.id === 95 && panel === "base" ? '<span class="shortcut"><kbd>g</kbd> Go ahead</span><span class="shortcut"><kbd>n</kbd> Not yet</span>' : ""}
          <button data-action="help"><kbd>?</kbd> Help</button>
          <button data-action="watch"><kbd>▶</kbd> Demo</button>
          <button data-action="reset"><kbd>↺</kbd> Reset</button>
        </div>
      </div>`;
    if (focus) {
      const target = one(focus, board);
      const active = target?.offsetWidth ? target : one(".info", board);
      active.focus({ preventScroll: true });
      const box = active.getBoundingClientRect();
      const top = expanded.open ? expanded.getBoundingClientRect().top : one(".masthead").offsetHeight;
      if (box.top < top || box.top > innerHeight - 80) {
        active.scrollIntoView({ block: "start", behavior: "instant" });
      }
    }
    one("#board-status").textContent = message;
  }
  function chooseTeam(t) {
    team = t;
    id = visible()[0].id;
    folded.delete(current().group);
    panel = "base";
    focused = false;
    render('[data-team="' + t + '"]', t + ", " + count(t) + " need you");
  }
  function select(rowId, inspect) {
    id = rowId;
    folded.delete(current().group);
    focused = inspect;
    panel = "base";
    render('[data-id="' + id + '"]', current().title);
  }
  function act(name) {
    if (name === "watch") return watchDemo();
    if (name === "back" || name === "close-help" || (name === "help" && panel === "help"))
      return select(id, false);
    if (name === "reset") {
      reset();
      return render('[data-action="reset"]', "Demo reset");
    }
    if (name === "inspect") {
      focused = true;
      return render(".info", current().title);
    }
    const row = current();
    const results = {
      confirm: [
        "Claude",
        "received your go-ahead",
        "Demo confirmed for 3f9c2ab. Nothing was sent to GitHub.",
      ],
      wait: ["Claude", "waiting for you", "Claude will wait for you to come back."],
      look: ["Claude", "waiting for your review", "You asked to look at the changes first."],
      release: [
        "Claude",
        "waiting until after the release",
        "You asked Claude to check back after the release.",
      ],
      omit: [
        "Antigravity",
        "reviewing",
        "Reply sent in the demo. Archives stay out to keep both integrations working.",
      ],
      add: ["Antigravity", "reviewing", "Demo reply sent. Include archived items in the export."],
      flag: ["Antigravity", "reviewing", "Demo reply sent. Add an opt-in query flag for archives."],
      fleche: [
        "Grok",
        "checking the update",
        "Grok is reviewing the release notes and lockfile in this demo.",
      ],
    };
    if (results[name]) {
      [row.agent, row.status, row.note] = results[name];
      row.group = "agent";
      folded.delete(row.group);
      row.age = "now";
      panel = "base";
    } else panel = name === "cancel" ? "base" : name;
    focused = true;
    render(".info", row.note || panel);
  }
  board.addEventListener("click", (e) => {
    const button = e.target.closest("button");
    if (!button) return;
    const { team, id, action, group } = button.dataset;
    if (group) {
      if (folded.has(group)) folded.delete(group);
      else folded.add(group);
      render('[data-group="' + group + '"]');
    } else if (team) chooseTeam(team);
    else if (id) select(Number(id), true);
    else if (action) act(action);
  });
  board.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    const key = e.key;
    if (["ArrowDown", "ArrowUp"].includes(key)) {
      const list = visible();
      const pos = list.findIndex((row) => row.id === id);
      select(list[(pos + (key === "ArrowDown" ? 1 : -1) + list.length) % list.length].id, false);
    } else if (["ArrowRight", "ArrowLeft"].includes(key)) {
      chooseTeam(
        teams[(teams.indexOf(team) + (key === "ArrowRight" ? 1 : -1) + teams.length) % teams.length],
      );
    } else if (key === "Escape" && (panel !== "base" || focused)) {
      if (panel === "base" || panel === "help") select(id, false);
      else act("cancel");
    } else if (key === "Enter" && e.target.matches('[data-action="confirm"]')) {
      // As in the CLI, Enter never confirms a plan.
      one("#board-status").textContent = "Press y to confirm the demo or Escape to cancel.";
    } else if (key === "?" && !e.repeat) {
      act("help");
    } else if (key === " " && !e.target.closest("[data-action],[data-group]")) {
      act("inspect");
    } else if (key === "Enter" && e.target.matches('.entry, [data-team][aria-pressed="true"]')) {
      act("inspect");
    } else if (key.length === 1 && /^[0-3gnyf]$/.test(key)) {
      const command = one('[data-key="' + key + '"]', board);
      if (command?.offsetWidth && (!/[1-3]/.test(key) || focused || e.target.closest(".info")))
        act(command.dataset.action);
      else if (/[0-3]/.test(key)) chooseTeam(teams[Number(key)]);
      else return;
    } else return;
    e.preventDefault();
  });
  tone.onclick = () => {
    const dark = terminal.dataset.tone === "light";
    terminal.dataset.tone = dark ? "dark" : "light";
    tone.title = "Use " + (dark ? "light" : "dark") + " terminal";
    tone.setAttribute("aria-label", tone.title);
    tone.innerHTML = icon(dark ? "sun" : "moon");
  };
  function expansion(open) {
    expand.innerHTML = icon(open ? "cross" : "expand");
    expand.title = open ? "Close expanded demo" : "Expand demo";
    expand.setAttribute("aria-label", expand.title);
  }
  expand.onclick = () => {
    if (expanded.open) return expanded.close();
    preview.style.minHeight = preview.offsetHeight + "px";
    expanded.append(terminal);
    expansion(true);
    expanded.showModal();
    expand.focus();
  };
  expanded.onclose = () => {
    preview.prepend(terminal);
    preview.style.minHeight = "";
    expansion(false);
    expand.focus({ preventScroll: true });
  };
  reset();
  render();
})();
