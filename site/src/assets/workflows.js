"use strict";
(() => {
  // A local illustration. Each example uses one PR, one workflow and one terminal tab.
  const demo = one(".rounds");
  const board = one(".rounds-board", demo);
  const detail = one(".rounds-detail", demo);
  const tabs = one(".rounds-sessions", demo);
  const paths = one(".rounds-branches", demo);
  const hint = one("#rounds-hint", demo);
  const live = one("#rounds-live", demo);
  const rounds = [
    {
      id: 118,
      title: "Retry webhook",
      owner: "A teammate’s PR",
      repo: "api",
      sha: "72bfe10",
      key: "a",
      name: "Attack",
      skill: "/attack",
      agent: "Codex",
      symbol: "sword",
      work: "Reviewing changes",
      hold: "Ready to approve",
      done: "Approved · Awaiting author",
      task: "Review the diff in an isolated worktree. Post findings and verify the author’s fixes.",
      report: "The author fixed the retry loop. The regression test passes. Approve this revision?",
      result: "Approved. The author can now merge the PR.",
    },
    {
      id: 95,
      title: "Mark months held",
      owner: "Your PR",
      repo: "web-app",
      sha: "3f9c2ab",
      key: "d",
      name: "Defend",
      skill: "/defend",
      agent: "Claude",
      symbol: "shield",
      work: "Fixing review feedback",
      hold: "Ready to merge",
      done: "Merged",
      task: "Address review comments, test the changes, push fixes and resolve the threads.",
      report:
        "Fixed the date calculation and resolved both threads. Reviewers approved and CI passed. Merge this revision?",
      result: "Merged. All review threads are resolved.",
    },
    {
      id: 64,
      title: "Update tokens to 4.2.1",
      owner: "A bot update",
      repo: "design-kit",
      sha: "c8a615e",
      key: "f",
      name: "Flèche",
      skill: "/fleche",
      agent: "Grok",
      symbol: "bolt",
      work: "Checking lockfile",
      hold: "Ready to approve & merge",
      done: "Merged",
      task: "Check the release notes, lockfile changes and CI results for this dependency update.",
      report:
        "Only the expected dependency changed. No breaking changes and CI passed. Approve and merge this revision?",
      result: "Approved and merged the dependency update.",
    },
  ];
  let selected = 0;
  let panel = "board";
  const lines = [
    "M300 0 V12 Q300 24 288 24 H112 Q100 24 100 36 V50",
    "M300 0 V50",
    "M300 0 V12 Q300 24 312 24 H488 Q500 24 500 36 V50",
  ];
  paths.innerHTML = `<svg viewBox="0 0 600 50" preserveAspectRatio="none">
    ${lines.map((line) => `<path d="${line}" vector-effect="non-scaling-stroke"/>`).join("")}
  </svg>`;
  rounds.forEach((r, i) => {
    r.row = document.createElement("div");
    r.row.className = "rounds-row";
    r.row.innerHTML = `
      <button type="button" class="rounds-pick">
        <span class="rounds-name" id="round-name-${r.id}"><span>#${r.id}</span> ${r.title}</span>
        <span class="rounds-note"></span>
      </button>
      <button type="button" class="rounds-action"></button>`;
    board.append(r.row);
    r.pick = one(".rounds-pick", r.row);
    r.action = one(".rounds-action", r.row);
    r.action.setAttribute("aria-describedby", "round-name-" + r.id);
    r.note = one(".rounds-note", r.row);
    r.wire = paths.querySelectorAll("path")[i];
    r.tab = document.createElement("button");
    r.tab.type = "button";
    r.tab.setAttribute("aria-describedby", "round-name-" + r.id);
    r.tab.innerHTML = `<span>${icon("prompt")}<b></b><small>#${r.id}</small><i></i></span>
      <span>${icon(r.symbol)}${r.skill}</span>`;
    tabs.append(r.tab);
    r.pick.onclick = () => select(i);
    r.pick.onfocus = r.action.onfocus = () => select(i, false);
    r.action.onclick = () => run(i);
    r.tab.onclick = () => (r.state === "idle" ? run(i) : show(i, "session"));
  });

  function describe() {
    const r = rounds[selected];
    const count = rounds.filter((item) => item.state !== "idle").length;
    one("#session-count", demo).textContent = count + (count === 1 ? " agent tab" : " agent tabs");
    if (panel === "session")
      hint.textContent = "Sample terminal tab. Other agents keep working while you’re here.";
    else if (panel === "decision") hint.textContent = "This example only affects the sample pull requests.";
    else if (!count)
      hint.innerHTML = `Try a sample round. Click ${r.name} or press <kbd>${r.key}</kbd> on #${r.id}.`;
    else if (count < rounds.length)
      hint.textContent = "Start another round or open an agent tab to see its work.";
    else hint.textContent = "Open a tab to follow the work. Review each result on the dashboard.";
  }

  function select(index, focus = true) {
    selected = index;
    rounds.forEach((item, i) => {
      item.pick.setAttribute("aria-pressed", String(i === index));
      item.pick.tabIndex = i === index ? 0 : -1;
      item.row.classList.toggle("picked", i === index);
    });
    if (focus) rounds[index].pick.focus({ preventScroll: true });
    describe();
  }

  function update(r) {
    const idle = r.state === "idle";
    const stage = { idle: r.owner, running: r.work + "…", hold: r.hold, done: r.done }[r.state];
    const action = { idle: r.name, running: "View tab", hold: "Review", done: "View tab" }[r.state];
    r.row.dataset.state = r.tab.dataset.state = r.state;
    r.wire.setAttribute("class", r.state);
    r.note.textContent = idle ? stage : r.agent + " · " + stage;
    r.action.innerHTML = idle
      ? `<kbd>${r.key}</kbd> ${r.name}`
      : (r.state === "hold" ? icon("shield") : icon("prompt")) + action;
    one("b", r.tab).textContent = idle ? "New tab" : r.agent;
    one("small", r.tab).hidden = idle;
    r.tab.setAttribute("aria-pressed", String(panel === "session" && rounds[selected] === r));
    describe();
  }

  function pulse(i, returning) {
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const animate = document.createElementNS("http://www.w3.org/2000/svg", "animateMotion");
    const dot = document.createElementNS(animate.namespaceURI, "circle");
    dot.setAttribute("r", "3.6");
    animate.setAttribute("path", lines[i]);
    animate.setAttribute("dur", "0.72s");
    animate.setAttribute("begin", "indefinite");
    animate.setAttribute("calcMode", "linear");
    animate.setAttribute("keyTimes", "0;1");
    animate.setAttribute("keyPoints", returning ? "1;0" : "0;1");
    dot.append(animate);
    one("svg", paths).append(dot);
    animate.addEventListener("endEvent", () => dot.remove(), { once: true });
    animate.beginElement();
  }

  function run(i) {
    const r = rounds[i];
    if (r.state !== "idle") return show(i, r.state === "hold" ? "decision" : "session");
    panel = "board";
    board.hidden = false;
    detail.hidden = true;
    select(i);
    r.state = "running";
    rounds.forEach(update);
    pulse(i, false);
    live.textContent = r.agent + " opened a tab for PR #" + r.id + ". " + r.work + ".";
    r.timer = setTimeout(
      () => {
        pulse(i, true);
        r.timer = setTimeout(() => {
          r.state = "hold";
          update(r);
          if (panel === "session" && selected === i) one(".rounds-log", detail).textContent = r.report;
          live.textContent = r.agent + " reports on PR #" + r.id + ". " + r.hold + ".";
        }, 720);
      },
      3500 + 300 * i,
    );
  }

  function back() {
    panel = "board";
    board.hidden = false;
    detail.hidden = true;
    select(selected);
    rounds.forEach(update);
  }

  function show(i, view) {
    panel = view;
    selected = i;
    const r = rounds[i];
    const question = panel === "decision";
    const output = { running: r.work + "…", hold: r.report, done: r.result }[r.state];
    board.hidden = true;
    detail.hidden = false;
    detail.innerHTML = `
      <strong>${icon(question ? "shield" : "prompt")}${question ? "Needs you" : r.agent + "  " + r.skill}</strong>
      <div class="rounds-ref">${r.repo}#${r.id} · ${r.sha}</div>
      ${question ? "" : "<p>" + r.task + "</p>"}
      <p class="rounds-log">${output}</p>
      <div class="rounds-controls">
        <button type="button" class="rounds-back">${question ? "Not yet" : "← Dashboard"}</button>
        ${question ? '<button type="button" class="rounds-yes">Go ahead ' + icon("check") + "</button>" : ""}
      </div>`;
    one(".rounds-back", detail).onclick = back;
    if (question)
      one(".rounds-yes", detail).onclick = () => {
        r.state = "done";
        live.textContent = "Sample PR #" + r.id + ". " + r.result;
        back();
      };
    rounds.forEach(update);
    one(".rounds-back", detail).focus({ preventScroll: true });
  }

  function reset() {
    rounds.forEach((r) => {
      clearTimeout(r.timer);
      r.state = "idle";
    });
    all("circle", paths).forEach((dot) => dot.remove());
    panel = "board";
    detail.hidden = true;
    board.hidden = false;
    select(0, false);
    rounds.forEach(update);
    live.textContent = "";
  }
  one(".rounds-reset", demo).onclick = () => {
    reset();
    select(0);
  };
  one("#workflows").addEventListener("keydown", (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.target.closest("a")) return;
    if (panel !== "board") {
      if (e.key === "Escape") {
        e.preventDefault();
        back();
      }
      return;
    }
    const r = rounds[selected];
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      select((selected + (e.key === "ArrowUp" ? -1 : 1) + rounds.length) % rounds.length);
    } else if (e.key === r.key) {
      e.preventDefault();
      if (r.state === "idle") run(selected);
      else show(selected, "session");
    } else if (e.key === "t" && r.state !== "idle") {
      e.preventDefault();
      show(selected, "session");
    } else if (rounds.some((item) => item.key === e.key)) {
      const match = rounds.find((item) => item.key === e.key);
      hint.textContent = "Select #" + match.id + " with ↑ ↓ to try " + match.name + " in this example.";
      live.textContent = hint.textContent;
    }
  });
  reset();
})();
