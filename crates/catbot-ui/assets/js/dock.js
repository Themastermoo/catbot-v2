// The top bar's 1-to-1 card toggle strip, plus the Skydive, Local Models, and Remote Door board cards.
import { h, fill } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post, id } from "./api.js";
import { attempt, toast } from "./dialogs.js";
import { shortWhen } from "./words.js";
import { halt, mountSkydiveViewport, isGeneration } from "./stage.js";
import { isPdfAsset } from "./pdfs.js";
import { waiting } from "./inbox.js";
import { isOpen, toggleCard, onBoardChange } from "./board.js";
import { openConnectionDialog } from "./pairing.js";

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
        : h("div", { class: "mono" }, "No local models yet. Press Discover Models."));
    watch("slots", draw);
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

const GROUPS = [
  [
    { id: "chief", icon: "★", label: () => "Chief", title: "Chief of Staff" },
    { id: "bots", icon: "👥", label: () => "Bots", title: "Teams & Bots" },
    { id: "chat", icon: "◈", label: () => "Chat", title: "Bot & Team Chat" },
    { id: "projects", icon: "📁", label: () => "Projects", title: "Projects" },
    { id: "stage", icon: "🖼", label: () => "Artifacts", title: "Artifacts" },
  ],
  [
    { id: "generations", icon: "✨", label: () => "Generations", title: "Generations", pill: () => { const n = state.assets.filter(isGeneration).length; return n ? { text: String(n), cls: "pill-muted" } : null; } },
    { id: "apps", icon: "🎮", label: () => "Apps", title: "Apps & Games", pill: () => (state.pages.length ? { text: String(state.pages.length), cls: "pill-ok" } : null) },
    { id: "pdfs", icon: "📄", label: () => "PDFs", title: "PDF Reader & Creator", pill: () => { const n = state.assets.filter(isPdfAsset).length; return n ? { text: String(n), cls: "pill-ok" } : null; } },
    { id: "skydive", icon: "⚡", label: () => "Skydive", title: "Local Skydive (Drive & Viewport)", pill: () => (state.drive.hud?.active ? { text: "ON", cls: "pill-ok" } : state.drive.hud?.halted ? { text: "HALT", cls: "pill-warn" } : null) },
    { id: "audit", icon: "🧾", label: () => "Audit", title: "Audit Log" },
    { id: "gpus", icon: "⚡", label: () => "GPUs", title: "Dual-GPU VRAM Deck" },
    { id: "inbox", icon: "📥", label: () => "Inbox", title: "Team Inbox & Branches", pill: () => (waiting() ? { text: String(waiting()), cls: "pill-warn" } : null) },
    { id: "models", icon: "⚙", label: () => `Models (${state.slots.length})`, title: "Local Models" },
    { id: "modules", icon: "🧩", label: () => "Modules", title: "Standalone Modules (Install & Update Independently)", pill: () => { const n = (state.modules?.installed || []).filter((m) => m.online).length; return n ? { text: String(n), cls: "pill-ok" } : null; } },
    { id: "remote", icon: "📡", label: () => "Remote", title: "Remote Door & Apps" },
  ],
  [
    { id: "team", icon: "🗺", label: () => "Team", title: "Team Hub" },
    { id: "auto", icon: "⏰", label: () => "Auto", title: "Automation" },
  ],
];

function syncSettingsTrigger() {
  const btn = document.getElementById("btn-top-settings");
  if (!btn) return;
  const open = isOpen("settings");
  btn.classList.toggle("active", open);
  btn.setAttribute("aria-pressed", String(open));
  btn.title = `${open ? "Close" : "Open"} Settings (Ctrl+,)`;
}

function drawBar() {
  syncSettingsTrigger();
  if (!bar) return;
  const at = document.activeElement?.dataset?.dock;
  const items = [];
  GROUPS.forEach((group, gi) => {
    if (gi > 0) items.push(h("span", { class: "dock-sep", "aria-hidden": "true" }));
    for (const item of group) {
      const open = isOpen(item.id);
      const p = item.pill?.();
      items.push(h("button", {
        class: `btn btn-sm dock-btn ${open ? "active" : ""}`,
        "aria-pressed": String(open),
        title: `${open ? "Close" : "Open"} ${item.title} card`,
        data: { dock: item.id },
        onclick: () => toggleCard(item.id),
      },
        h("span", { class: `dock-dot ${open ? "on" : ""}`, "aria-hidden": "true" }),
        h("span", null, `${item.icon} ${item.label()}`),
        p ? h("span", { class: `pill dock-pill ${p.cls}` }, p.text) : null));
    }
  });
  fill(bar, h("div", { class: "dockbar-left" }, items));
  if (at) bar.querySelector(`[data-dock="${at}"]`)?.focus();
}

export function startDock(el) {
  bar = el;
  const settingsBtn = document.getElementById("btn-top-settings");
  if (settingsBtn) settingsBtn.onclick = () => toggleCard("settings");
  watch(["drive", "slots", "modules", "devices", "pages", "mcpServers", "asks", "inbox", "assets"], drawBar);
  onBoardChange(drawBar);
  drawBar();
}
