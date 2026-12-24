"use strict";
const viewer = one("#viewer");
const viewerContent = one(".viewer-content");
const viewerFoot = one(".viewer-foot");
const phone = one("#phone img");

// Pick a starting view once. A resize must never hide an active demo.
const initialPreview = one(narrow.matches ? '[aria-controls="terminal"]' : '[aria-controls="desktop"]');
const tabs = all('[role="tab"]');
function activate(tab) {
  for (const other of all('[role="tab"]', tab.parentElement)) {
    const panel = document.getElementById(other.getAttribute("aria-controls"));
    other.setAttribute("aria-selected", tab === other);
    other.tabIndex = tab === other ? 0 : -1;
    panel.hidden = tab !== other;
  }
}
function selectTab(tab) {
  activate(tab);
  tab.focus({ preventScroll: true });
  const hash = "#" + tab.getAttribute("aria-controls");
  if (location.hash !== hash) history.pushState(null, "", hash);
}
all('[role="tablist"]').forEach((list) => {
  const group = all('[role="tab"]', list);
  group.forEach((tab, i) => {
    const id = tab.getAttribute("aria-controls");
    tab.id = "tab-" + id;
    const panel = document.getElementById(id);
    panel.setAttribute("aria-labelledby", tab.id);
    panel.tabIndex = 0;
    tab.onclick = () => selectTab(tab);
    tab.onkeydown = (e) => {
      const index = {
        ArrowRight: (i + 1) % group.length,
        ArrowLeft: (i + group.length - 1) % group.length,
        Home: 0,
        End: group.length - 1,
      }[e.key];
      if (index !== undefined) {
        e.preventDefault();
        group[index].focus();
      }
    };
  });
  activate(group.includes(initialPreview) ? initialPreview : group[0]);
});
function followHash() {
  const target = location.hash.slice(1);
  if (!target || target === "install") activate(one('[aria-controls="installer"]'));
  if (!target || target === "board") activate(initialPreview);
  if (target === "board-transcript") return readWalkthrough();
  const tab = tabs.find((item) => item.getAttribute("aria-controls") === target.replace(/-heading$/, ""));
  if (tab) {
    activate(tab);
    tab.closest("section").scrollIntoView({ behavior: "instant" });
  }
}
window.addEventListener("hashchange", followHash);
window.addEventListener("load", () => {
  if (tabs.some((tab) => location.hash === "#" + tab.getAttribute("aria-controls"))) followHash();
});
const descriptions = {
  list: "Start with the oldest PR at the top. Open web-app #95 to see what’s ready.",
  details:
    "Check the resolved threads and merge status. Go ahead opens a separate confirmation. Choose Not yet to defer.",
  "not-yet":
    "Send “After the release” with one tap or write a note. Claude waits until it’s time to ask again.",
};
all("[data-phone]").forEach(
  (button) =>
    (button.onclick = () => {
      all("[data-phone]").forEach((other) => other.setAttribute("aria-pressed", button === other));
      const step = button.dataset.phone;
      phone.dataset.shot = phone.parentElement.dataset.capture = "phone-" + step;
      phone.alt = "Riposte on a phone — " + button.textContent;
      one("#step-description").textContent = descriptions[step];
      setTheme();
    }),
);

if (window.isSecureContext && navigator.clipboard)
  all("pre").forEach((pre) => {
    const code = one("code", pre);
    const button = document.createElement("button");
    button.className = "icon";
    button.innerHTML = icon("copy");
    button.title = "Copy command";
    button.setAttribute("aria-label", "Copy " + code.innerText.split(" ")[0] + " command");
    pre.append(button);
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(code.textContent);
        button.innerHTML = icon("check");
        notify("Command copied");
        setTimeout(() => (button.innerHTML = icon("copy")), 1800);
      } catch {
        const range = document.createRange();
        range.selectNodeContents(code);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        notify("Command selected. Use your device’s Copy action.");
      }
    };
  });

const captureNames = {
  desktop: "Desktop Inbox",
  board: "The full terminal board",
  "phone-list": "Phone · List",
  "phone-details": "Phone · Details",
  "phone-not-yet": "Phone · Not yet",
  "go-ahead": "Confirm approval and merge",
  question: "Include archives?",
  week: "Week · Wide terminal",
  "phone-week": "Week · Mobile",
};
function showViewer(label, media) {
  one("#viewer-label").textContent = label;
  viewerContent.replaceChildren(media);
  one(".current-step", viewer)?.remove();
  viewerFoot.replaceChildren();
  if (!viewer.open) viewer.showModal();
  viewerContent.scrollTo(0, 0);
}
function viewerButton(title, action) {
  const button = document.createElement("button");
  button.className = "link";
  button.textContent = title;
  button.onclick = action;
  viewerFoot.append(button);
  return button;
}
function showCapture(id, mode = appearance()) {
  const img = new Image();
  img.alt = captureNames[id];
  img.src = "/assets/" + id + "-" + mode + ".png";
  showViewer(captureNames[id], img);
  const toggle = () => {
    const zoomed = img.classList.toggle("zoomed");
    zoom.textContent = zoomed ? "Fit to window" : "Full size";
  };
  img.onclick = toggle;
  const zoom = viewerButton("Full size", toggle);
  const swap = { board: "phone-list", "phone-list": "board", week: "phone-week", "phone-week": "week" }[id];
  if (swap)
    viewerButton(id.startsWith("phone-") ? "Wide view" : "Phone view", () => showCapture(swap, mode));
  viewerButton(mode === "dark" ? "Light theme" : "Dark theme", () =>
    showCapture(id, mode === "dark" ? "light" : "dark"),
  );
}
all("[data-capture]").forEach((button) => {
  if (button.classList.contains("capture")) button.insertAdjacentHTML("beforeend", icon("zoom"));
  button.onclick = (event) => {
    if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    event.preventDefault();
    const id = button.dataset.capture;
    const small = narrow.matches && !button.hasAttribute("data-wide");
    showCapture(small && id === "week" ? "phone-week" : id);
  };
});
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
function readWalkthrough() {
  const text = one("#board-transcript ol").cloneNode(true);
  text.hidden = false;
  showViewer("Reply to an agent · 12s", text);
  viewerButton("View terminal", () => showCapture("board"));
}
function stopPlayback() {
  const video = one("video", viewer);
  if (!video) return;
  video.pause();
  readWalkthrough();
}
reducedMotion.addEventListener("change", () => {
  if (reducedMotion.matches) stopPlayback();
});
scheme.addEventListener("change", () => {
  if (!root.dataset.theme) stopPlayback();
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) stopPlayback();
});
function watchDemo() {
  if (reducedMotion.matches) return readWalkthrough();
  const video = document.createElement("video");
  if (!video.canPlayType('video/mp4; codecs="avc1.640032"')) return readWalkthrough();
  video.addEventListener("error", () => {
    if (video.isConnected) stopPlayback();
  });
  video.controls = true;
  video.muted = true;
  video.playsInline = true;
  video.src = "/assets/answer-" + appearance() + ".mp4";
  video.poster = "/assets/board-" + appearance() + ".png";
  video.setAttribute("aria-label", "Watch Antigravity ask a question and receive a reply");
  showViewer("Reply to an agent · 12s", video);
  const caption = document.createElement("p");
  caption.className = "current-step";
  viewerContent.after(caption);
  const steps = [
    "Three pull requests need you. The longest wait comes first.",
    "Press 2 to see the API team’s export request.",
    "Antigravity asks whether to include archives. Two integrations rely on the current format.",
    "Press 1 to leave archives out. Antigravity resumes the review. Two requests still need you.",
  ];
  caption.textContent = steps[0];
  video.ontimeupdate = () => {
    const time = video.currentTime;
    caption.textContent = steps[time < 2 ? 0 : time < 4 ? 1 : time < 9 ? 2 : 3];
  };
  const transcript = one("#board-transcript ol").cloneNode(true);
  transcript.hidden = true;
  viewerContent.append(transcript);
  const toggle = viewerButton("Read walkthrough", () => {
    const reading = transcript.hidden;
    if (reading) video.pause();
    video.hidden = caption.hidden = reading;
    transcript.hidden = !reading;
    toggle.textContent = reading ? "Back to video" : "Read walkthrough";
    viewerContent.scrollTo(0, 0);
  });
  const full = document.createElement("a");
  full.href = video.src;
  full.textContent = "Open video";
  full.target = "_blank";
  full.rel = "noopener";
  viewerFoot.append(full);
  viewerButton("View terminal", () => {
    video.pause();
    showCapture("board");
  });
  video.play().catch(() => {
    /* Native controls stay available if playback requires a second gesture. */
  });
}
all("[data-watch]").forEach((button) => (button.onclick = watchDemo));
one(".close", viewer).onclick = () => viewer.close();
viewer.onclose = () => {
  one("video", viewer)?.pause();
  viewerContent.replaceChildren();
};
all("dialog").forEach((dialog) =>
  dialog.addEventListener("click", (event) => {
    if (event.target !== dialog) return;
    const box = dialog.getBoundingClientRect();
    if (
      event.clientX < box.left ||
      event.clientX > box.right ||
      event.clientY < box.top ||
      event.clientY > box.bottom
    )
      dialog.close();
  }),
);

followHash();
