// Mobile & Android Companion Shell controller.
// Activates automatically on phone widths (<= 820px), with ?mobile=1, or inside the Android WebView shell.
import { h, fill } from "./dom.js";
import { state, watch } from "./store.js";
import { show, isExpansionOpen, onBoardChange } from "./board.js";
import { waiting } from "./inbox.js";
import { dialogOpen, closeMenu } from "./dialogs.js";
import { openConnectionDialog } from "./pairing.js";
import { BUILT_IN_MODULE_SLOTS, switchMode } from "./studio_mode.js";
import { openSettings } from "./panels/window.js";

const TABS = [
  { id: "chat", icon: "◈", label: "Chat" },
  { id: "bots", icon: "👥", label: "Bots" },
  { id: "projects", icon: "📁", label: "Projects" },
  { id: "inbox", icon: "📥", label: "Inbox", badge: () => waiting() },
  { id: "__more__", icon: "⋯", label: "More" },
];

const MORE_CARDS = [
  { id: "chief", icon: "★", label: "Chief of Staff" },
  { id: "stage", icon: "🖼", label: "Artifacts" },
  { id: "generations", icon: "✨", label: "Generations" },
  { id: "apps", icon: "🎮", label: "Apps & Games" },
  { id: "pdfs", icon: "📄", label: "PDFs" },
  { id: "team", icon: "🗺", label: "Team Hub" },
  { id: "auto", icon: "⏰", label: "Automation" },
  { id: "models", icon: "⚙", label: "Local Models" },
  { id: "modules", icon: "🧩", label: "Modules" },
  { id: "gpus", icon: "⚡", label: "Dual-GPU Deck" },
  { id: "remote", icon: "📡", label: "Remote Door" },
  { id: "settings", icon: "🧰", label: "Settings" },
];

const mq = matchMedia("(max-width: 820px)");
let forced = new URLSearchParams(location.search).get("mobile") === "1" || Boolean(window.CatbotAndroid);
let activeCard = "chat";
let moreOpen = false;
let navEl = null;
let sheetEl = null;

export const isMobileMode = () => forced || mq.matches;

function syncDom() {
  const on = isMobileMode();
  document.body.classList.toggle("mobile-mode", on);
  if (!on) {
    moreOpen = false;
    if (sheetEl) sheetEl.hidden = true;
    document.querySelectorAll(".mobile-active-card").forEach((el) => el.classList.remove("mobile-active-card"));
    document.querySelectorAll(".mobile-has-active").forEach((el) => el.classList.remove("mobile-has-active"));
    return;
  }
  const board = document.getElementById("workspace-grid");
  if (!board) return;
  if (isExpansionOpen()) {
    const expCol = board.querySelector(".expansion-col");
    const expPanel = expCol?.querySelector(".panel");
    board.querySelectorAll(".panel").forEach((p) => p.classList.toggle("mobile-active-card", p === expPanel));
    board.querySelectorAll(".board-col").forEach((c) => c.classList.toggle("mobile-has-active", c === expCol));
    drawNav();
    if (sheetEl) sheetEl.hidden = !moreOpen;
    return;
  }
  let target = board.querySelector(`.widget-box[data-widget="${activeCard}"]`);
  if (!target) {
    show(activeCard);
    target = board.querySelector(`.widget-box[data-widget="${activeCard}"]`);
  }
  board.querySelectorAll(".panel").forEach((p) => p.classList.toggle("mobile-active-card", p === target));
  board.querySelectorAll(".board-col").forEach((c) => c.classList.toggle("mobile-has-active", Boolean(target && c.contains(target))));
  drawNav();
  if (sheetEl) sheetEl.hidden = !moreOpen;
}

export function showMobileCard(cardId) {
  if (cardId === "settings") {
    moreOpen = false;
    syncDom();
    openSettings();
    return;
  }
  if (isExpansionOpen()) switchMode("catbot");
  activeCard = cardId;
  moreOpen = false;
  show(cardId);
  syncDom();
}

function drawNav() {
  if (!navEl) return;
  fill(navEl, TABS.map((t) => {
    const count = t.badge ? t.badge() : 0;
    const isActive = t.id === "__more__" ? moreOpen : (!moreOpen && activeCard === t.id);
    return h("button", {
      type: "button",
      class: `mobile-nav-btn ${isActive ? "active" : ""}`,
      "aria-pressed": String(isActive),
      onclick: () => {
        if (t.id === "__more__") {
          moreOpen = !moreOpen;
          syncDom();
        } else {
          showMobileCard(t.id);
        }
      },
    },
      h("span", { class: "m-ico", "aria-hidden": "true" }, t.icon),
      h("span", null, t.label),
      count ? h("span", { class: "mobile-nav-badge" }, String(count)) : null);
  }));
}

function buildMoreSheet() {
  const actions = [
    ...MORE_CARDS.map((c) => h("button", {
      type: "button",
      class: "mobile-more-btn",
      onclick: () => showMobileCard(c.id),
    }, h("span", null, c.icon), h("span", null, c.label))),
    h("button", {
      type: "button",
      class: "mobile-more-btn",
      onclick: () => { moreOpen = false; syncDom(); openConnectionDialog(); },
    }, h("span", null, "🔗"), h("span", null, "Switch Server / PC")),
  ];
  // Built-in module slots: hidden & inert by default until reported installed+enabled by the host PC.
  const modBtns = BUILT_IN_MODULE_SLOTS.map((slot) => h("button", {
    type: "button",
    class: "mobile-more-btn",
    hidden: true,
    disabled: true,
    data: { mobileModuleSlot: slot.id },
    onclick: (e) => {
      if (e.currentTarget.hidden || e.currentTarget.disabled) return;
      moreOpen = false;
      syncDom();
      switchMode(slot.id);
    },
  }, h("span", null, slot.icon), h("span", null, slot.label)));
  const modSection = h("div", { class: "mobile-modules-section", hidden: true },
    h("div", { class: "mobile-more-head" }, h("span", null, "Modules on this PC")),
    h("div", { class: "mobile-more-grid", data: { mobileModuleGrid: "1" } }, modBtns));

  return h("div", { class: "mobile-more-sheet", hidden: true, role: "dialog", "aria-label": "More cards" },
    h("div", { class: "mobile-more-head" },
      h("span", null, "Catbot V2 Cards"),
      h("button", { type: "button", class: "btn btn-sm", onclick: () => { moreOpen = false; syncDom(); } }, "Close")),
    modSection,
    h("div", { class: "mobile-more-grid" }, actions));
}

function syncMobileModules() {
  if (!sheetEl) return;
  const section = sheetEl.querySelector(".mobile-modules-section");
  const grid = sheetEl.querySelector("[data-mobile-module-grid]");
  if (!section || !grid) return;
  const list = (state.workspaces || []).filter((w) => w && w.id && w.enabled !== false);
  const byId = new Map(list.map((w) => [w.id, w]));
  const staticIds = new Set();

  for (const btn of grid.querySelectorAll("[data-mobile-module-slot]")) {
    const mid = btn.dataset.mobileModuleSlot;
    staticIds.add(mid);
    const visible = byId.has(mid);
    btn.hidden = !visible;
    btn.disabled = !visible;
  }
  for (const btn of [...grid.querySelectorAll("[data-mobile-dynamic-module]")]) {
    if (!byId.has(btn.dataset.mobileDynamicModule)) btn.remove();
  }
  for (const ws of list) {
    if (staticIds.has(ws.id)) continue;
    if (!grid.querySelector(`[data-mobile-dynamic-module="${ws.id}"]`)) {
      grid.appendChild(h("button", {
        type: "button",
        class: "mobile-more-btn",
        data: { mobileDynamicModule: ws.id },
        onclick: () => { moreOpen = false; syncDom(); switchMode(ws.id); },
      }, h("span", null, ws.icon || "🧩"), h("span", null, ws.name || ws.id)));
    }
  }
  section.hidden = list.length === 0;
}

export function startMobile() {
  navEl = h("nav", { class: "mobile-nav", "aria-label": "Mobile navigation" });
  sheetEl = buildMoreSheet();
  document.body.append(sheetEl, navEl);

  mq.addEventListener("change", syncDom);
  // Board navigation also covers direct bot taps, links, and programmatic opens.
  onBoardChange((opened) => {
    if (isMobileMode() && opened) {
      activeCard = opened;
      moreOpen = false;
    }
    syncDom();
  });
  watch(["asks", "inbox"], drawNav);
  watch("workspaces", syncMobileModules);
  syncMobileModules();

  // Hardware back button hook for the Android companion shell.
  window.__catbotBack = () => {
    closeMenu();
    if (dialogOpen()) {
      document.querySelector(".modal-close, .dialog-close")?.click();
      return true;
    }
    if (moreOpen) {
      moreOpen = false;
      syncDom();
      return true;
    }
    if (isExpansionOpen()) {
      switchMode("catbot");
      return true;
    }
    if (isMobileMode() && activeCard !== "chat") {
      showMobileCard("chat");
      return true;
    }
    return false;
  };

  syncDom();
}
