// The window with everything that is not on the board: a list of pages at the left, one page open.
// Each page is a brick of its own; this file knows none of them.
import { h, fill } from "../dom.js";
import { openDialog } from "../dialogs.js";

const GROUPS = ["AIs", "Team", "Automation", "Tools", "Memory", "Catbot"];
const panels = new Map();
let shown = null;

/** `{ id, group, icon, title, mount(body, params) }`; mount may answer a function that cleans up. */
export const registerPanels = (...list) => { for (const p of list) panels.set(p.id, p); };

export function openPanel(panelId, params = {}) {
  if (shown) return shown.go(panelId, params);
  const nav = h("nav", { class: "panel-nav", "aria-label": "Pages" });
  const body = h("div", { class: "panel-page", tabindex: "-1" });
  const title = h("span");
  let clean = null;
  const go = (next, more = {}) => {
    const panel = panels.get(next) || panels.values().next().value;
    if (typeof clean === "function") clean();
    title.textContent = panel.title;
    for (const b of nav.querySelectorAll("button")) {
      const on = b.dataset.panel === panel.id;
      b.classList.toggle("active", on);
      b.setAttribute("aria-current", on ? "page" : "false");
      if (on) b.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
    fill(body);
    body.scrollTop = 0;
    clean = panel.mount(body, more);
  };
  for (const group of GROUPS) {
    const mine = [...panels.values()].filter((p) => p.group === group);
    if (mine.length) nav.append(h("div", { class: "panel-nav-head" }, group), ...mine.map((p) => h("button", { class: "panel-nav-item", data: { panel: p.id }, onclick: () => go(p.id) }, h("span", { "aria-hidden": "true" }, p.icon), p.title)));
  }
  const d = openDialog({ title, label: "Settings", className: "panel-window", body: [nav, body], onClose: () => { if (typeof clean === "function") clean(); shown = null; } });
  shown = { go, close: d.close };
  go(panelId, params);
}
export const closePanels = () => shown?.close();
