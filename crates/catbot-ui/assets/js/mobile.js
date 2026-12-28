// Mobile & Android Companion Shell controller.
// Activates automatically on phone widths (<= 820px), with ?mobile=1, or inside the Android WebView shell.
import { h, fill } from "./dom.js";
import { watch } from "./store.js";
import { show, onBoardChange } from "./board.js";
import { waiting } from "./inbox.js";
import { dialogOpen, closeMenu } from "./dialogs.js";
import { openConnectionDialog } from "./pairing.js";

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
  { id: "team", icon: "🗺", label: "Team Hub" },
  { id: "auto", icon: "⏰", label: "Automation" },
  { id: "models", icon: "⚙", label: "Local Models" },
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
  return h("div", { class: "mobile-more-sheet", hidden: true, role: "dialog", "aria-label": "More cards" },
    h("div", { class: "mobile-more-head" },
      h("span", null, "Catbot V2 Cards"),
      h("button", { type: "button", class: "btn btn-sm", onclick: () => { moreOpen = false; syncDom(); } }, "Close")),
    h("div", { class: "mobile-more-grid" }, actions));
}

export function startMobile() {
  navEl = h("nav", { class: "mobile-nav", "aria-label": "Mobile navigation" });
  sheetEl = buildMoreSheet();
  document.body.append(sheetEl, navEl);

  mq.addEventListener("change", syncDom);
  onBoardChange(syncDom);
  watch(["asks", "inbox"], drawNav);

  // Tapping any bot, team, or thread on a phone jumps straight into Chat.
  const toChat = () => { if (isMobileMode()) showMobileCard("chat"); };
  document.addEventListener("catbot:open-bot", toChat);
  document.addEventListener("catbot:open-team", toChat);
  document.addEventListener("catbot:open-old-chat", toChat);
  document.addEventListener("catbot:show-box", (e) => {
    if (isMobileMode() && typeof e.detail === "string") showMobileCard(e.detail);
  });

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
    if (isMobileMode() && activeCard !== "chat") {
      showMobileCard("chat");
      return true;
    }
    return false;
  };

  syncDom();
}
