// Panels hosted directly as moveable, resizeable cards on the board: Team Hub, Automation, and
// Settings. Each panel is a brick of its own; this file knows none of them.
import { h, fill } from "../dom.js";
import { openCard } from "../board.js";

const GROUPS = ["AIs", "Team", "Automation", "Tools", "Memory", "Catbot"];
const TEAM_TABS = ["teammap", "tasks", "handoffs", "bursts", "chief"];
const AUTO_TABS = ["schedules", "later", "triggers"];

const panels = new Map();

/** `{ id, group, icon, title, mount(body, params) }`; mount may answer a function that cleans up. */
export const registerPanels = (...list) => { for (const p of list) panels.set(p.id, p); };

function makeTabbedWidget({ id, icon, title, short, tabIds, defaultTab }) {
  let bodyEl = null;
  let tabsEl = null;
  let pageEl = null;
  let active = defaultTab;
  let clean = null;
  let mounted = false;

  const stop = () => {
    if (typeof clean === "function") clean();
    clean = null;
    mounted = false;
    if (pageEl) fill(pageEl);
  };

  const go = (next, params = {}) => {
    const pick = tabIds.includes(next) ? next : active;
    const panel = panels.get(pick) || panels.get(defaultTab);
    if (!panel || !pageEl) return;
    stop();
    active = panel.id;
    for (const b of tabsEl.querySelectorAll("button")) {
      const on = b.dataset.panel === panel.id;
      b.classList.toggle("active", on);
      b.setAttribute("aria-current", on ? "page" : "false");
    }
    pageEl.scrollTop = 0;
    mounted = true;
    clean = panel.mount(pageEl, params);
  };

  return {
    id, icon, short,
    title: () => title,
    badge: () => "",
    mount(body) {
      bodyEl = body;
      tabsEl = h("nav", { class: "card-tabs", "aria-label": `${title} sections` });
      pageEl = h("div", { class: "panel-page", tabindex: "-1" });
      for (const tid of tabIds) {
        const p = panels.get(tid);
        if (!p) continue;
        tabsEl.append(h("button", { class: "btn btn-sm card-tab", data: { panel: p.id }, onclick: () => go(p.id) }, `${p.icon} ${p.title}`));
      }
      fill(bodyEl, tabsEl, pageEl);
    },
    onOpen(params) {
      if (params?.panel) go(params.panel, params);
      else if (!mounted) go(active, params || {});
    },
    onClose() { stop(); },
  };
}

function makeSettingsWidget() {
  let navEl = null;
  let pageEl = null;
  let active = "ais";
  let clean = null;
  let mounted = false;

  const stop = () => {
    if (typeof clean === "function") clean();
    clean = null;
    mounted = false;
    if (pageEl) fill(pageEl);
  };

  const go = (next, params = {}) => {
    const panel = panels.get(next) || panels.get(active) || panels.values().next().value;
    if (!panel || !pageEl) return;
    stop();
    active = panel.id;
    for (const b of navEl.querySelectorAll("button")) {
      const on = b.dataset.panel === panel.id;
      b.classList.toggle("active", on);
      b.setAttribute("aria-current", on ? "page" : "false");
      if (on) b.scrollIntoView({ block: "nearest", inline: "nearest" });
    }
    pageEl.scrollTop = 0;
    mounted = true;
    clean = panel.mount(pageEl, params);
  };

  return {
    id: "settings", icon: "🧰", short: "Settings",
    title: () => "Settings",
    badge: () => "",
    mount(body) {
      navEl = h("nav", { class: "panel-nav", "aria-label": "Pages" });
      pageEl = h("div", { class: "panel-page", tabindex: "-1" });
      for (const group of GROUPS) {
        const mine = [...panels.values()].filter((p) => p.group === group);
        if (mine.length) {
          navEl.append(
            h("div", { class: "panel-nav-head" }, group),
            ...mine.map((p) => h("button", { class: "panel-nav-item", data: { panel: p.id }, onclick: () => go(p.id) }, h("span", { "aria-hidden": "true" }, p.icon), p.title)),
          );
        }
      }
      fill(body, h("div", { class: "settings-card-shell" }, navEl, pageEl));
    },
    onOpen(params) {
      if (params?.panel) go(params.panel, params);
      else if (!mounted) go(active, params || {});
    },
    onClose() { stop(); },
  };
}

export const teamWidget = makeTabbedWidget({
  id: "team", icon: "🗺", title: "Team Hub", short: "Team",
  tabIds: TEAM_TABS, defaultTab: "teammap",
});

export const autoWidget = makeTabbedWidget({
  id: "auto", icon: "⏰", title: "Automation", short: "Auto",
  tabIds: AUTO_TABS, defaultTab: "schedules",
});

export const settingsWidget = makeSettingsWidget();

export function openPanel(panelId, params = {}) {
  if (!params.inSettings && TEAM_TABS.includes(panelId)) {
    openCard("team", { ...params, panel: panelId });
  } else if (!params.inSettings && AUTO_TABS.includes(panelId)) {
    openCard("auto", { ...params, panel: panelId });
  } else {
    openCard("settings", { ...params, panel: panelId });
  }
}

// Cards stay open alongside chat until closed via their top-bar button or ✕.
export function closePanels() {}
