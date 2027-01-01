// The top bar's 1-to-1 card toggle strip, plus the Skydive, Local Models, and Remote Door board cards.
import { h, fill } from "./dom.js";
import { state, watch, load, engineById } from "./store.js";
import { post, id } from "./api.js";
import { attempt, toast } from "./dialogs.js";
import { shortWhen } from "./words.js";
import { halt, mountSkydiveViewport, isGeneration } from "./stage.js";
import { isPdfAsset } from "./pdfs.js";
import { waiting } from "./inbox.js";
import { isOpen, toggleCard, onBoardChange } from "./board.js";
import { openConnectionDialog } from "./pairing.js";
import { toggleSettings } from "./panels/window.js";

let bar = null;
let code = null;

const driveBadge = () => (state.drive.hud?.active ? "HUD ON" : state.drive.hud?.halted ? "HALTED" : "SAFE");

/** Pairing a phone or another computer, and the devices that are paired. */
export function devicesView(redraw = () => {}) {
  const paired = state.devices.filter((d) => d.active);
  const copyText = (text, label) => navigator.clipboard?.writeText(text).then(() => toast(`Copied ${label}.`)).catch(() => toast(text));
  return h("div", { class: "stack" },
    h("div", { class: "card-row wrap" },
      h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => { code = (await post("/rpc/v1/devices/pairing")).pairing; redraw(); }, { button: e.currentTarget, failed: "No pairing code (only at home)" }) }, "+ Pairing Code"),
      h("button", { class: "btn btn-sm", onclick: openConnectionDialog }, "🔗 Switch Server / Work PC")),
    code ? h("div", { class: "card" },
      h("div", { class: "card-row" },
        h("strong", null, "Pairing code"),
        h("span", { class: "pill pill-ok pair-code" }, code.code),
        h("button", { class: "btn btn-sm", onclick: () => copyText(code.code, "pairing code") }, "Copy")),
      h("div", { class: "mono" }, "Open your Catbot V2 Remote Door URL on your Android phone or Work PC (or open ?pair=" + code.code + ") and enter this code. Single-use, valid 10 minutes.")) : null,
    paired.length ? paired.map((d) => h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, d.name), h("button", { class: "btn btn-sm btn-danger", onclick: (e) => attempt(async () => { await post(`/rpc/v1/devices/${id(d.device_id)}/unpair`); await load("devices"); redraw(); }, { button: e.currentTarget, failed: "Still paired" }) }, "Unpair")), h("div", { class: "mono" }, `Paired ${shortWhen(d.paired_at)}`))) : h("div", { class: "mono" }, "No devices are paired."));
}

export const skydiveWidget = {
  id: "skydive", icon: "⚡", short: "Skydive",
  title: () => "Local Skydive (Drive)",
  badge: () => driveBadge(),
  mount(body) {
    const controls = h("div", { class: "stack" });
    const viewport = h("div", { class: "stack" });
    fill(body, controls, viewport);
    const draw = () => {
      const activeInput = controls.querySelector("input");
      if (activeInput && activeInput === document.activeElement && activeInput.value) return;
      const hud = state.drive.hud || {};
      const env = state.drive.environment;
      const blocked = state.drive.blocked_apps || [];
      const words = h("input", { class: "filter-input grow", placeholder: "Steer mid-flight...", "aria-label": "Steer" });
      fill(controls,
        h("div", { class: "card" },
          h("div", { class: "card-row" },
            h("strong", null, hud.active ? "Driving Active" : hud.halted ? "Halted (Kill Switch)" : "Standby (Safe)"),
            h("span", { class: `pill ${hud.active ? "pill-ok" : "pill-muted"}` }, driveBadge())),
          h("div", { class: "mono" }, env ? `${env.os} · ${env.session_type} · ${env.desktop} · pipewire=${env.has_pipewire} · docker=${env.has_docker}` : "Looking at the desktop…"),
          hud.intent ? h("div", { class: "mono" }, `Intent: ${hud.intent}`) : null,
          h("div", { class: "card-row wrap" },
            h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => { await post("/rpc/v1/drive/start", { bot_id: state.activeBot, target: "virtual_desktop", scope: { kind: "virtual_sandbox", container_name: "catbot-sandbox" }, intent: "Interactive Local Skydive preview" }); await load("drive"); }, { button: e.currentTarget, failed: "Did not start" }) }, "▶ Start Virtual Drive"),
            h("button", { class: "btn btn-sm btn-danger", onclick: () => halt("UI Kill Switch") }, "■ Kill Switch (Esc×2)")),
          hud.active ? h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); if (words.value.trim()) attempt(() => post("/rpc/v1/drive/steer", { text: words.value.trim(), source: "ui-steer" }), { failed: "Could not steer" }).then(() => { words.value = ""; }); } }, words, h("button", { class: "btn btn-sm", type: "submit" }, "Steer")) : null,
          h("div", { class: "mono" }, `Blocked apps (${blocked.length}): ${blocked.slice(0, 6).join(", ")}`)));
    };
    watch("drive", draw);
    draw();
    mountSkydiveViewport(viewport);
  },
};

export const modelsWidget = {
  id: "models", icon: "⚙", short: "Models",
  title: () => "Local Models",
  badge: () => String(state.slots.length),
  mount(body) {
    const draw = () => fill(body,
      h("button", { class: "btn btn-sm btn-accent self-start", title: "Looks for Ollama's models. Downloads nothing.", onclick: (e) => attempt(async () => { const r = await post("/rpc/v1/infer/discover"); toast(`Found ${r.discovered} local models.`); await load("slots", "engines"); }, { button: e.currentTarget, failed: "Ollama does not answer" }) }, "↻ Discover Models"),
      state.slots.length
        ? state.slots.map((s) => h("div", { class: "card" },
          h("div", { class: "card-row" }, h("strong", null, s.slot.model_name), h("span", { class: `pill ${s.slot.supports_vision ? "pill-ok" : "pill-muted"}` }, s.slot.tier)),
          h("div", { class: "mono" }, `gpu=${s.preferred_gpu_id || "auto"} · ${s.slot.vram_mb} MiB · ctx=${s.slot.context_tokens}`)))
        : h("div", { class: "mono" }, engineById("ollama")?.installed === false ? "Ollama isn't on this computer. Catbot works without it." : "No local models yet. Press Discover Models."));
    watch(["slots", "engines"], draw);
    draw();
  },
};

export const remoteWidget = {
  id: "remote", icon: "📡", short: "Remote",
  title: () => "Remote Door & Apps",
  badge: () => { const n = state.devices.filter((d) => d.active).length; return n ? String(n) : ""; },
  mount(body) {
    const draw = () => fill(body,
      devicesView(draw),
      h("div", { class: "card" },
        h("strong", null, `Published pages (${state.pages.length}) · connected apps (${state.mcpServers.length})`),
        state.pages.slice(0, 5).map((p) => h("a", { class: "mono", href: `/pages/${id(p.slug)}`, target: "_blank", rel: "noopener" }, `/pages/${p.slug} — ${p.title}`)),
        h("button", { class: "btn btn-sm self-start", data: { openSettings: "pages" } }, "All pages")));
    watch(["devices", "pages", "mcpServers"], draw);
    draw();
  },
};

const ITEMS = {
  chief: { id: "chief", icon: "★", label: () => "Chief", title: "Chief of Staff", desc: "Your lead coordinator bot for roster changes, briefings, and delegation." },
  bots: { id: "bots", icon: "👥", label: () => "Bots", title: "Teams & Bots", desc: "Browse departments, open bot or team chats, and toggle PitCrew routing." },
  chat: { id: "chat", icon: "◈", label: () => "Chat", title: "Bot & Team Chat", desc: "Active conversation pane for talking with a bot or a whole team." },
  projects: { id: "projects", icon: "📁", label: () => "Projects", title: "Projects", desc: "Inspect project folders, assign bots or teams, and track project tasks." },
  stage: { id: "stage", icon: "🖼", label: () => "Artifacts", title: "Artifacts", desc: "All files, documents, and outputs published by bots onto the Asset Bus." },
  generations: { id: "generations", icon: "✨", label: () => "Generations", title: "Generations", desc: "Gallery of images and concept art rendered by Studio V2 or picture tools.", count: () => state.assets.filter(isGeneration).length || null },
  apps: { id: "apps", icon: "🎮", label: () => "Apps", title: "Apps & Games", desc: "Play and test interactive web apps or games built by your bots.", count: () => state.pages.length || null },
  pdfs: { id: "pdfs", icon: "📄", label: () => "PDFs", title: "PDF Reader & Creator", desc: "View PDF pages, extract text, or turn Markdown and files into styled PDFs.", count: () => (state.pdfs.length || state.assets.filter(isPdfAsset).length) || null },
  firefox: { id: "firefox", icon: "🦊", label: () => "Firefox", title: "Catbot Firefox", desc: "Catbot's own built-in Firefox browser card. Auto-opens whenever a bot visits a webpage.", badge: () => (state.firefox?.running ? { text: "LIVE", cls: "ok" } : (state.firefox?.install?.stage === "downloading" || state.firefox?.install?.stage === "extracting") ? { text: `${state.firefox.install.percent ?? 0}%`, cls: "warn" } : null) },
  drives: { id: "drives", icon: "☁", label: () => "Drives", title: "Cloud Drives", desc: "Connect and browse Google Drive, Proton Drive, and OneDrive for you and your bots.", count: () => (state.cloudDrives || []).filter((d) => d.enabled).length || null },
  skydive: { id: "skydive", icon: "⚡", label: () => "Skydive", title: "Local Skydive", desc: "Watch and control live desktop driving with an instant Double-Esc Kill Switch.", badge: () => (state.drive.hud?.active ? { text: "ON", cls: "ok" } : state.drive.hud?.halted ? { text: "HALT", cls: "warn" } : null) },
  audit: { id: "audit", icon: "🧾", label: () => "Audit", title: "Audit Log", desc: "Chronological log of approvals, tool calls, and system actions." },
  gpus: { id: "gpus", icon: "⚡", label: () => "GPUs", title: "Dual-GPU VRAM Deck", desc: "Real-time VRAM usage and lease deck for your AMD and NVIDIA cards." },
  inbox: { id: "inbox", icon: "📥", label: () => "Inbox", title: "Team Inbox", desc: "Pending bot approval requests, questions, and team branch updates.", badge: () => (waiting() ? { text: String(waiting()), cls: "warn" } : null) },
  models: { id: "models", icon: "⚙", label: () => "Models", title: "Local Models", desc: "Inspect loaded Ollama model slots, memory usage, and warm status.", count: () => state.slots.length || null },
  modules: { id: "modules", icon: "🧩", label: () => "Modules", title: "Standalone Modules", desc: "Install, enable, build, and hot-restart add-on modules independently.", count: () => (state.modules?.installed || []).filter((m) => m.online).length || null },
  remote: { id: "remote", icon: "📡", label: () => "Remote", title: "Remote Door & Apps", desc: "Pair your Android phone or remote browser and manage published pages." },
  team: { id: "team", icon: "🗺", label: () => "Team Hub", title: "Team Hub", desc: "Visual team map, shared task board, handoffs, bursts, and Chief rules." },
  auto: { id: "auto", icon: "⏰", label: () => "Auto", title: "Automation", desc: "Scheduled jobs, delayed messages, and event-driven bot triggers." },
};

const CATEGORIES = [
  { id: "media", label: "Media", desc: "Artifacts, PDFs, Catbot Firefox, Cloud Drives, generated art, and bot-built apps & games.", ids: ["stage", "pdfs", "firefox", "drives", "generations", "apps"] },
  { id: "team", label: "Team", desc: "Chief of Staff, teams & bots, chat, Team Hub, and Inbox.", ids: ["chief", "bots", "chat", "team", "inbox"] },
  { id: "system", label: "System", desc: "Projects, GPUs, local models, modules, Skydive, remote door, and logs.", ids: ["projects", "gpus", "models", "modules", "skydive", "remote", "auto", "audit"] },
];

const PIN_KEY = "catbot_v2_pinned_fences";
const DEFAULT_PINS = ["bots", "chat", "projects", "pdfs", "firefox", "drives", "inbox"];

function loadPins() {
  try {
    const raw = JSON.parse(localStorage.getItem(PIN_KEY) || "null");
    if (Array.isArray(raw)) {
      const list = raw.filter((k) => Boolean(ITEMS[k]));
      if (!localStorage.getItem("catbot_v2_pin_migrated_firefox")) {
        localStorage.setItem("catbot_v2_pin_migrated_firefox", "1");
        if (!list.includes("firefox")) {
          const idx = list.indexOf("pdfs");
          if (idx >= 0) list.splice(idx + 1, 0, "firefox");
          else list.push("firefox");
          try { localStorage.setItem(PIN_KEY, JSON.stringify(list)); } catch { /* ignore */ }
        }
      }
      if (!localStorage.getItem("catbot_v2_pin_migrated_drives")) {
        localStorage.setItem("catbot_v2_pin_migrated_drives", "1");
        if (!list.includes("drives")) {
          const idx = list.indexOf("firefox");
          if (idx >= 0) list.splice(idx + 1, 0, "drives");
          else list.push("drives");
          try { localStorage.setItem(PIN_KEY, JSON.stringify(list)); } catch { /* ignore */ }
        }
      }
      return list;
    }
  } catch { /* ignore */ }
  return [...DEFAULT_PINS];
}

let pinned = loadPins();
let openCatId = null;
let popoverEl = null;

function savePins() {
  try { localStorage.setItem(PIN_KEY, JSON.stringify(pinned)); } catch { /* ignore */ }
}

function togglePin(itemId) {
  if (pinned.includes(itemId)) pinned = pinned.filter((k) => k !== itemId);
  else pinned = [...pinned, itemId];
  savePins();
  drawBar();
  if (openCatId) drawPopover();
}

function closePopover() {
  if (popoverEl) {
    popoverEl.remove();
    popoverEl = null;
  }
  if (openCatId) {
    openCatId = null;
    drawBar();
  }
}

document.addEventListener("pointerdown", (e) => {
  if (!popoverEl) return;
  if (popoverEl.contains(e.target) || e.target.closest?.("[data-cat-trigger]")) return;
  closePopover();
});
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape" && popoverEl) closePopover();
});

function itemBadge(item) {
  if (item.badge) return item.badge();
  const n = item.count?.();
  return n ? { text: String(n), cls: "muted" } : null;
}

function drawPopover(anchor) {
  const cat = CATEGORIES.find((c) => c.id === openCatId);
  if (!cat) return closePopover();
  const btn = (anchor && anchor.isConnected ? anchor : null) || bar?.querySelector(`[data-cat-trigger="${cat.id}"]`);
  if (!btn) return closePopover();

  if (!popoverEl) {
    popoverEl = h("div", { class: "cat-popover", role: "menu", "aria-label": `${cat.label} fences` });
    document.body.append(popoverEl);
  }

  fill(popoverEl,
    h("div", { class: "cat-popover-head" },
      h("span", null, cat.label),
      h("span", { class: "mono" }, "Click to toggle · 📌 pin")),
    h("div", { class: "cat-popover-list" }, cat.ids.map((itemId) => {
      const item = ITEMS[itemId];
      if (!item) return null;
      const open = isOpen(itemId);
      const isPinned = pinned.includes(itemId);
      const b = itemBadge(item);
      return h("div", { class: `cat-row ${open ? "open" : ""}` },
        h("button", {
          type: "button",
          class: "cat-row-main",
          role: "menuitemcheckbox",
          "aria-checked": String(open),
          data: { tipTitle: item.title, tip: item.desc },
          onclick: () => { toggleCard(itemId); drawPopover(); },
        },
          h("span", { class: `cat-check ${open ? "on" : ""}`, "aria-hidden": "true" }, open ? "✓" : ""),
          h("span", { class: "cat-ico", "aria-hidden": "true" }, item.icon),
          h("span", { class: "cat-title" }, item.title),
          b ? h("span", { class: `cat-count ${b.cls}` }, b.text) : null),
        h("button", {
          type: "button",
          class: `cat-pin-btn ${isPinned ? "pinned" : ""}`,
          title: isPinned ? `Unpin ${item.label()} from top strip` : `Pin ${item.label()} to top strip`,
          "aria-label": isPinned ? `Unpin ${item.title}` : `Pin ${item.title}`,
          onclick: (e) => { e.stopPropagation(); togglePin(itemId); },
        }, "📌"));
    })));

  const r = btn.getBoundingClientRect();
  const w = Math.max(240, popoverEl.offsetWidth || 256);
  const left = Math.max(8, Math.min(window.innerWidth - w - 8, r.left));
  popoverEl.style.left = `${left}px`;
  popoverEl.style.top = `${r.bottom + 6}px`;
}

function catAttention(cat) {
  let openCount = 0;
  let warn = false;
  let active = false;
  for (const itemId of cat.ids) {
    if (isOpen(itemId)) openCount++;
    const b = itemBadge(ITEMS[itemId]);
    if (b?.cls === "warn") warn = true;
    if (b?.cls === "ok") active = true;
  }
  return { openCount, warn, active };
}

function drawBar() {
  if (!bar) return;
  const at = document.activeElement?.dataset?.dock;
  const pinEls = pinned.map((itemId) => {
    const item = ITEMS[itemId];
    if (!item) return null;
    const open = isOpen(itemId);
    const b = itemBadge(item);
    return h("button", {
      type: "button",
      class: `dock-chip ${open ? "active" : ""}`,
      "aria-pressed": String(open),
      data: { dock: itemId, tipTitle: item.title, tip: `${item.desc} Right-click to unpin.` },
      onclick: () => toggleCard(itemId),
      oncontextmenu: (e) => { e.preventDefault(); togglePin(itemId); toast(`Unpinned ${item.label()}.`); },
    },
      h("span", null, item.label()),
      b ? h("span", { class: `chip-count ${b.cls}` }, b.text) : null);
  });

  const catEls = CATEGORIES.map((cat) => {
    const { openCount, warn, active } = catAttention(cat);
    const isMenuOpen = openCatId === cat.id;
    return h("button", {
      type: "button",
      class: `dock-cat ${isMenuOpen ? "open" : ""} ${openCount ? "has-open" : ""}`,
      "aria-haspopup": "menu",
      "aria-expanded": String(isMenuOpen),
      data: { catTrigger: cat.id, tipTitle: `${cat.label} Fences`, tip: cat.desc },
      onclick: () => {
        if (openCatId === cat.id) return closePopover();
        openCatId = cat.id;
        drawBar();
        drawPopover();
      },
    },
      warn ? h("span", { class: "cat-dot warn", "aria-hidden": "true" }) : active ? h("span", { class: "cat-dot ok", "aria-hidden": "true" }) : null,
      h("span", null, cat.label),
      h("span", { class: "cat-caret", "aria-hidden": "true" }, "▾"));
  });

  fill(bar,
    h("div", { class: "dockbar-pins" }, pinEls),
    h("span", { class: "dock-sep", "aria-hidden": "true" }),
    h("div", { class: "dockbar-cats" }, catEls));

  if (at) bar.querySelector(`[data-dock="${at}"]`)?.focus();
  if (openCatId && popoverEl) drawPopover();
}

export function startDock(el) {
  bar = el;
  const settingsBtn = document.getElementById("btn-top-settings");
  if (settingsBtn) settingsBtn.onclick = () => toggleSettings();
  watch(["drive", "slots", "modules", "devices", "pages", "mcpServers", "asks", "inbox", "assets", "pdfs", "firefox", "cloudDrives"], drawBar);
  onBoardChange(drawBar);
  drawBar();
}
