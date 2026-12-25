// The bar at the bottom: quick tools that pop up over the board, and the doors to the bigger panels.
import { h, fill } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post, id } from "./api.js";
import { attempt, toast } from "./dialogs.js";
import { shortWhen } from "./words.js";
import { halt } from "./stage.js";

let open = null;
let bar = null;
let code = null;

const pop = (title, badge, ...body) => h("div", { class: "popout-card", role: "dialog", "aria-label": title },
  h("div", { class: "popout-head" }, h("strong", null, title), h("span", { class: "chat-banner-row" }, badge, h("button", { class: "icon-btn", "aria-label": "Close", onclick: () => toggle(null) }, "✕"))),
  h("div", { class: "popout-body" }, body));

const POPS = {
  skydive() {
    const hud = state.drive.hud || {};
    const env = state.drive.environment;
    const blocked = state.drive.blocked_apps || [];
    const words = h("input", { class: "filter-input grow", placeholder: "Steer mid-flight...", "aria-label": "Steer" });
    return pop("⚡ Local Skydive (Drive)", h("span", { class: `pill ${hud.active ? "pill-ok" : "pill-muted"}` }, badge()),
      h("strong", null, hud.active ? "Driving Active" : hud.halted ? "Halted (Kill Switch)" : "Standby (Safe)"),
      h("div", { class: "mono" }, env ? `${env.os} · ${env.session_type} · ${env.desktop} · pipewire=${env.has_pipewire} · docker=${env.has_docker}` : "Looking at the desktop…"),
      hud.intent ? h("div", { class: "mono" }, `Intent: ${hud.intent}`) : null,
      h("div", { class: "card-row" },
        h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => { await post("/rpc/v1/drive/start", { bot_id: state.activeBot, target: "virtual_desktop", scope: { kind: "virtual_sandbox", container_name: "catbot-sandbox" }, intent: "Interactive Local Skydive preview" }); await load("drive"); }, { button: e.currentTarget, failed: "Did not start" }) }, "▶ Start Virtual Drive"),
        h("button", { class: "btn btn-sm btn-danger", onclick: () => halt("UI Kill Switch") }, "■ Kill Switch (Esc×2)")),
      hud.active ? h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); if (words.value.trim()) attempt(() => post("/rpc/v1/drive/steer", { text: words.value.trim(), source: "ui-steer" }), { failed: "Could not steer" }).then(() => { words.value = ""; }); } }, words, h("button", { class: "btn btn-sm", type: "submit" }, "Steer")) : null,
      h("div", { class: "mono" }, `Blocked apps (${blocked.length}): ${blocked.slice(0, 6).join(", ")}`));
  },
  models: () => pop(`⚙ Local Models (${state.slots.length})`, null,
    h("button", { class: "btn btn-sm btn-accent", title: "Looks for Ollama's models. Downloads nothing.", onclick: (e) => attempt(async () => { const r = await post("/rpc/v1/infer/discover"); toast(`Found ${r.discovered} local models.`); await load("slots", "engines"); }, { button: e.currentTarget, failed: "Ollama does not answer" }) }, "↻ Discover Models"),
    state.slots.length ? state.slots.map((s) => h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, s.slot.model_name), h("span", { class: `pill ${s.slot.supports_vision ? "pill-ok" : "pill-muted"}` }, s.slot.tier)), h("div", { class: "mono" }, `gpu=${s.preferred_gpu_id || "auto"} · ${s.slot.vram_mb} MiB · ctx=${s.slot.context_tokens}`))) : h("div", { class: "mono" }, "No local models yet. Press Discover Models.")),
  remote: () => pop("📡 Remote Door & Apps", null, devicesView(),
    h("div", { class: "card" }, h("strong", null, `Published pages (${state.pages.length}) · connected apps (${state.mcpServers.length})`), state.pages.slice(0, 5).map((p) => h("a", { class: "mono", href: `/pages/${id(p.slug)}`, target: "_blank", rel: "noopener" }, `/pages/${p.slug} — ${p.title}`)), h("button", { class: "btn btn-sm self-start", data: { openSettings: "pages" } }, "All pages"))),
};

/** Pairing a phone or another computer, and the devices that are paired. */
export function devicesView(redraw = () => draw()) {
  const paired = state.devices.filter((d) => d.active);
  return h("div", { class: "stack" },
    h("div", { class: "card-row" }, h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => { code = (await post("/rpc/v1/devices/pairing")).pairing; redraw(); }, { button: e.currentTarget, failed: "No pairing code (only at home)" }) }, "+ Pairing Code")),
    code ? h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, "Pairing code"), h("span", { class: "pill pill-ok pair-code" }, code.code)), h("div", { class: "mono" }, "Open Catbot's remote address on the other device and type this code. It works once, for 10 minutes.")) : null,
    paired.length ? paired.map((d) => h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, d.name), h("button", { class: "btn btn-sm btn-danger", onclick: (e) => attempt(async () => { await post(`/rpc/v1/devices/${id(d.device_id)}/unpair`); await load("devices"); redraw(); }, { button: e.currentTarget, failed: "Still paired" }) }, "Unpair")), h("div", { class: "mono" }, `Paired ${shortWhen(d.paired_at)}`))) : h("div", { class: "mono" }, "No devices are paired."));
}

const badge = () => (state.drive.hud?.active ? "HUD ON" : state.drive.hud?.halted ? "HALTED" : "SAFE");
function toggle(what) { open = open === what ? null : what; draw(); }

function draw() {
  if (!bar) return;
  // A refresh must not take the words out of a box someone types in.
  if (open && bar.querySelector(".popout-card input") === document.activeElement && document.activeElement.value) return;
  const at = document.activeElement?.dataset?.dock;
  const button = (key, words, extra) => h("button", { class: `btn btn-sm dock-btn ${open === key ? "active" : ""}`, "aria-expanded": String(open === key), data: { dock: key }, onclick: () => toggle(key) }, h("span", null, words), extra);
  fill(bar, open ? POPS[open]() : null,
    h("div", { class: "dockbar-left" },
      button("skydive", "⚡ Skydive", h("span", { class: `pill ${state.drive.hud?.active ? "pill-ok" : "pill-muted"}` }, badge())),
      button("models", `⚙ Models (${state.slots.length})`), button("remote", "📡 Remote"),
      h("button", { class: "btn btn-sm dock-btn", data: { openSettings: "teammap", dock: "team" } }, "👥 Team"),
      h("button", { class: "btn btn-sm dock-btn", data: { openSettings: "schedules", dock: "auto" } }, "⏰ Automation"),
      h("button", { class: "btn btn-sm dock-btn", data: { openSettings: "ais", dock: "settings" } }, "🧰 Settings")),
    h("span", { class: "mono dock-hint" }, "Drag any box title bar to stack over/under or pop into its own column · Click any Team name for Team Chat"));
  if (at) bar.querySelector(`[data-dock="${at}"]`)?.focus();
}

export function startDock(el) {
  bar = el;
  watch(["drive", "slots", "devices", "pages", "mcpServers"], draw);
  bar.addEventListener("keydown", (e) => { if (e.key === "Escape" && open) { e.stopPropagation(); const was = open; toggle(null); bar.querySelector(`[data-dock="${was}"]`)?.focus(); } });
  draw();
}
