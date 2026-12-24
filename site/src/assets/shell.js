"use strict";
const one = (selector, root = document) => root.querySelector(selector);
const all = (selector, root = document) => Array.from(root.querySelectorAll(selector));
function icon(name) {
  return '<svg aria-hidden="true"><use href="#' + name + '"/></svg>';
}
const root = document.documentElement;
const scheme = matchMedia("(prefers-color-scheme: dark)");
const narrow = matchMedia("(max-width: 44rem)");
const menu = one(".hamburger");
const nav = one("#nav");
const theme = one("#theme-button");
const options = one("#theme-options");
const assets = new URL("./", document.currentScript.src);
const appearance = () => {
  const value = root.dataset.theme;
  return ["light", "dark"].includes(value) ? value : scheme.matches ? "dark" : "light";
};
function setTheme(choice) {
  const mode = window.__riposteTheme.apply(
    typeof choice === "string" ? choice : root.dataset.theme || "system",
  );
  theme.innerHTML = icon(mode === "light" ? "sun" : "moon");
  all("[data-mode]").forEach((button) =>
    button.setAttribute("aria-pressed", button.dataset.mode === (root.dataset.theme || "system")),
  );
  all("[data-shot]").forEach((image) => {
    // A picture source follows the OS until the site's theme control takes over.
    image.closest("picture")?.querySelector("source")?.remove();
    const id = image.dataset.shot;
    const smallWeek = id === "week" && narrow.matches;
    if (id === "week") {
      image.width = smallWeek ? 816 : 2256;
      image.height = smallWeek ? 924 : 1148;
    }
    image.src = new URL((smallWeek ? "phone-week" : id) + "-" + mode + ".png", assets);
    const link = image.closest("figure")?.querySelector("[data-fullsize-link]");
    if (link) link.href = image.src;
    if (image.closest("a.capture")) image.closest("a.capture").href = image.src;
  });
}
function menus(which) {
  options.hidden = which !== "theme";
  theme.setAttribute("aria-expanded", !options.hidden);
  nav.classList.toggle("open", which === "nav");
  menu.setAttribute("aria-expanded", which === "nav");
  menu.innerHTML = icon(which === "nav" ? "cross" : "bars");
}
theme.onclick = () => menus(options.hidden ? "theme" : "");
menu.onclick = () => {
  const show = !nav.classList.contains("open");
  menus(show ? "nav" : "");
  if (show) one("a", nav).focus({ preventScroll: true });
};
all("[data-mode]").forEach(
  (button) =>
    (button.onclick = () => {
      try {
        localStorage.setItem(window.__riposteTheme.key, button.dataset.mode);
      } catch {}
      setTheme(button.dataset.mode);
      menus();
      theme.focus();
    }),
);
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  if (!options.hidden) theme.focus();
  if (nav.classList.contains("open")) menu.focus();
  menus();
});
document.addEventListener("click", (e) => {
  // The hamburger swaps its SVG when opened. Use the original click path.
  if (!e.composedPath().includes(menu) && !e.composedPath().includes(theme)) menus();
});
document.addEventListener("focusin", (e) => {
  if (!e.target.closest(".masthead")) menus();
});
matchMedia("(max-width:52rem)").onchange = () => menus();
scheme.addEventListener("change", setTheme);
narrow.addEventListener("change", setTheme);
setTheme();

let toastTimer;
function notify(text) {
  clearTimeout(toastTimer);
  const toast = one("#toast");
  toast.textContent = text;
  toastTimer = setTimeout(() => (toast.textContent = ""), 2600);
}
