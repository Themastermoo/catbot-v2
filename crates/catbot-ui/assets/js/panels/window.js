// Team Hub and Automation live as moveable, resizeable cards on the board; Settings opens as a
// floating pop-over dialog from the standalone top-left Settings button (and Ctrl+,).
import { h, fill } from "../dom.js";
import { openCard } from "../board.js";
import { openDialog } from "../dialogs.js";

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

let settingsDialog = null;
let settingsNav = null;
let settingsPage = null;
let settingsActive = "ais";
let settingsClean = null;

function syncSettingsButton(open) {
  const btn = document.getElementById("btn-top-settings");
  if (!btn) return;
  btn.classList.toggle("active", open);
  btn.setAttribute("aria-pressed", String(open));
  btn.title = `${open ? "Close" : "Open"} Settings (Ctrl+,)`;
}

function stopSettingsPanel() {
  if (typeof settingsClean === "function") settingsClean();
  settingsClean = null;
  if (settingsPage) fill(settingsPage);
}

function showSettingsTab(next, params = {}) {
  const panel = panels.get(next) || panels.get(settingsActive) || panels.values().next().value;
  if (!panel || !settingsPage || !settingsNav) return;
  stopSettingsPanel();
  settingsActive = panel.id;
  for (const b of settingsNav.querySelectorAll("button")) {
    const on = b.dataset.panel === panel.id;
    b.classList.toggle("active", on);
    b.setAttribute("aria-current", on ? "page" : "false");
    if (on) b.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
  settingsPage.scrollTop = 0;
  settingsClean = panel.mount(settingsPage, params);
}

export const isSettingsOpen = () => Boolean(settingsDialog);

export function openSettings(panelId, params = {}) {
  if (settingsDialog) {
    showSettingsTab(panelId || settingsActive, params);
    return;
  }
  settingsNav = h("nav", { class: "panel-nav", "aria-label": "Settings pages" });
  settingsPage = h("div", { class: "panel-page", tabindex: "-1" });
  for (const group of GROUPS) {
    const mine = [...panels.values()].filter((p) => p.group === group);
    if (mine.length) {
      settingsNav.append(
        h("div", { class: "panel-nav-head" }, group),
        ...mine.map((p) => h("button", { class: "panel-nav-item", data: { panel: p.id }, onclick: () => showSettingsTab(p.id) }, h("span", { "aria-hidden": "true" }, p.icon), p.title)),
      );
    }
  }
  settingsDialog = openDialog({
    title: "⚙ Settings",
    label: "Settings",
    className: "panel-window settings-popover",
    body: [settingsNav, settingsPage],
    onClose: () => {
      stopSettingsPanel();
      settingsDialog = null;
      settingsNav = null;
      settingsPage = null;
      syncSettingsButton(false);
    },
  });
  syncSettingsButton(true);
  showSettingsTab(panelId || settingsActive, params);
}

export function toggleSettings(panelId) {
  if (settingsDialog) settingsDialog.close();
  else openSettings(panelId);
}

export const teamWidget = makeTabbedWidget({
  id: "team", icon: "🗺", title: "Team Hub", short: "Team",
  tabIds: TEAM_TABS, defaultTab: "teammap",
});

export const autoWidget = makeTabbedWidget({
  id: "auto", icon: "⏰", title: "Automation", short: "Auto",
  tabIds: AUTO_TABS, defaultTab: "schedules",
});

export function openPanel(panelId, params = {}) {
  if (!params.inSettings && TEAM_TABS.includes(panelId)) {
    closePanels();
    openCard("team", { ...params, panel: panelId });
  } else if (!params.inSettings && AUTO_TABS.includes(panelId)) {
    closePanels();
    openCard("auto", { ...params, panel: panelId });
  } else {
    openSettings(panelId, params);
  }
}

export function closePanels() {
  if (settingsDialog) settingsDialog.close();
}
