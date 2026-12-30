// Workspace Mode Switcher (Catbot | built-in hidden-by-default Module buttons like Studio & PitCrew).
// Every known module has a pre-built button that stays hidden & inert until the host PC reports that
// module as installed & enabled via /rpc/v1/expansions/workspaces (works on both desktop and phone).
import { h, fill, options } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post, id } from "./api.js";
import { attempt, toast } from "./dialogs.js";
import { openAsset } from "./assets_view.js";
import { setExpansionWorkspace } from "./board.js";

const REDUCED = () => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

export const BUILT_IN_MODULE_SLOTS = [
  { id: "studio", icon: "🎨", label: "Studio", title: "Catbot Studio V2" },
  { id: "pitcrew", icon: "🏁", label: "PitCrew", title: "Catbot PitCrew" },
];

const STUDIO_PRODUCER_ID = "studio-producer";
let activeMode = "catbot"; // "catbot" | "<module-id>"
let switching = false;
let pendingProducerSelect = false;
let switchEl = null;
let subTab = "desk"; // "desk" | "blinds" (for Studio)
let studioShell = null;
let studioDoorWrap = null;
let studioContentWrap = null;
let studioStatusPill = null;
let subBody = null;
let botPicker = null;
let brief = "";
let style = "painterly concept art, dramatic volumetric lighting";
let rounds = 1;
let deskFrame = null;

// Reusable generic module workspace shells keyed by module id (e.g. pitcrew, custom modules).
const moduleShells = new Map();
let activeShell = null;
let activeDoorWrap = null;
let activeContentWrap = null;

function activeWorkspaces() {
  return (state.workspaces || []).filter((w) => w && w.id && w.enabled !== false);
}

function findWorkspace(modId) {
  return activeWorkspaces().find((w) => w.id === modId) || null;
}

function makeDoors(rightLabel) {
  return h("div", { class: "digital-doors", "aria-hidden": "true" },
    h("div", { class: "door-leaf door-left" },
      h("div", { class: "door-emblem door-emblem-left" }, "CATBOT")),
    h("div", { class: "door-seam" }),
    h("div", { class: "door-leaf door-right" },
      h("div", { class: "door-emblem door-emblem-right" }, rightLabel.toUpperCase())));
}

function buildStudioShell() {
  if (studioShell) return { shell: studioShell, doorWrap: studioDoorWrap, contentWrap: studioContentWrap };
  studioStatusPill = h("span", { class: "pill pill-muted" }, "CHECKING…");
  botPicker = h("select", {
    class: "studio-bot-picker",
    "aria-label": "Directing bot",
    title: "Switch which bot is in the left chat panel",
    onchange: (e) => {
      if (e.target.value) document.dispatchEvent(new CustomEvent("catbot:open-bot", { detail: e.target.value }));
    },
  });
  const tabDesk = h("button", { class: "btn btn-sm active", data: { stab: "desk" }, onclick: () => { subTab = "desk"; drawSub(); } }, "🎨 Studio Desk");
  const tabBlinds = h("button", { class: "btn btn-sm", data: { stab: "blinds" }, onclick: () => { subTab = "blinds"; drawSub(); } }, "⚡ Quick Produce");
  const reloadDeskBtn = h("button", { class: "btn btn-sm", title: "Reload Studio Desk", onclick: () => { if (deskFrame) deskFrame.src = `/x/studio/desk?t=${Date.now()}`; } }, "↻");
  const closeBtn = h("button", { class: "btn btn-sm", title: "Close Studio doors and return to Catbot board", onclick: () => switchMode("catbot") }, "✕ Back to Catbot");

  const head = h("div", { class: "panel-head studio-ws-head" },
    h("span", { class: "panel-title" },
      h("span", { "aria-hidden": "true" }, "🎨"),
      h("span", null, "Catbot Studio V2"),
      studioStatusPill),
    h("div", { class: "panel-head-actions studio-ws-actions" },
      h("span", { class: "mono studio-ws-label" }, "Chat:"),
      botPicker,
      tabDesk,
      tabBlinds,
      reloadDeskBtn,
      closeBtn));

  subBody = h("div", { class: "panel-body studio-ws-body" });
  studioContentWrap = h("div", { class: "studio-ws-inner" }, head, subBody);
  studioDoorWrap = makeDoors("STUDIO V2");
  studioShell = h("section", { class: "panel studio-workspace", "aria-label": "Catbot Studio V2 Workspace" }, studioContentWrap, studioDoorWrap);

  watch(["studioHealth", "assets", "bots", "activeBot"], () => {
    syncWorkspaceSlots();
    if (activeMode === "studio" && !switching) drawSub();
  });
  return { shell: studioShell, doorWrap: studioDoorWrap, contentWrap: studioContentWrap };
}

function buildModuleShell(ws) {
  let entry = moduleShells.get(ws.id);
  if (!entry) {
    const statusPill = h("span", { class: "pill pill-muted" }, ws.online ? "ONLINE" : "OFFLINE");
    const frame = h("iframe", {
      class: "studio-desk-frame",
      src: ws.ui_path || `/x/${id(ws.id)}/desk`,
      title: `${ws.title || ws.name} Desk`,
      sandbox: "allow-scripts allow-forms allow-same-origin",
    });
    const head = h("div", { class: "panel-head studio-ws-head" },
      h("span", { class: "panel-title" },
        h("span", { "aria-hidden": "true" }, ws.icon || "🧩"),
        h("span", null, ws.title || ws.name),
        statusPill),
      h("div", { class: "panel-head-actions studio-ws-actions" },
        h("button", { class: "btn btn-sm", onclick: () => { frame.src = `${ws.ui_path || `/x/${id(ws.id)}/desk`}?t=${Date.now()}`; } }, "↻ Reload"),
        h("button", { class: "btn btn-sm", title: "Return to Catbot board", onclick: () => switchMode("catbot") }, "✕ Back to Catbot")));
    const body = h("div", { class: "panel-body studio-ws-body" }, frame);
    const contentWrap = h("div", { class: "studio-ws-inner" }, head, body);
    const doorWrap = makeDoors(ws.name || ws.id);
    const shell = h("section", { class: "panel studio-workspace", "aria-label": `${ws.title || ws.name} Workspace` }, contentWrap, doorWrap);
    entry = { shell, doorWrap, contentWrap, statusPill, frame };
    moduleShells.set(ws.id, entry);
  }
  entry.statusPill.textContent = ws.online ? "ONLINE" : "OFFLINE";
  entry.statusPill.className = `pill ${ws.online ? "pill-ok" : "pill-muted"}`;
  return entry;
}

function syncWorkspaceSlots() {
  const list = activeWorkspaces();
  const byId = new Map(list.map((w) => [w.id, w]));
  const studioWs = byId.get("studio");
  const studioOnline = Boolean(studioWs?.online || state.studioHealth?.online);

  if (studioStatusPill) {
    studioStatusPill.textContent = studioOnline ? "ONLINE" : "OFFLINE";
    studioStatusPill.className = `pill ${studioOnline ? "pill-ok" : "pill-muted"}`;
  }

  if (switchEl) {
    const staticIds = new Set();
    for (const btn of switchEl.querySelectorAll("[data-module-slot]")) {
      const mid = btn.dataset.moduleSlot;
      staticIds.add(mid);
      const ws = byId.get(mid);
      const visible = Boolean(ws);
      btn.hidden = !visible;
      btn.disabled = !visible;
      const dot = btn.querySelector(".mode-dot");
      if (dot) dot.classList.toggle("online", mid === "studio" ? studioOnline : Boolean(ws?.online));
    }

    // Also render dynamic mode buttons for any extra installed modules beyond built-in slots.
    for (const btn of [...switchEl.querySelectorAll("[data-dynamic-module]")]) {
      if (!byId.has(btn.dataset.dynamicModule)) btn.remove();
    }
    for (const ws of list) {
      if (staticIds.has(ws.id)) continue;
      let btn = switchEl.querySelector(`[data-dynamic-module="${ws.id}"]`);
      if (!btn) {
        btn = h("button", {
          type: "button",
          class: "mode-btn",
          role: "tab",
          "aria-selected": "false",
          data: { mode: ws.id, dynamicModule: ws.id },
        }, h("span", { class: "mode-dot", "aria-hidden": "true" }), ws.name || ws.id);
        switchEl.appendChild(btn);
      }
      const dot = btn.querySelector(".mode-dot");
      if (dot) dot.classList.toggle("online", Boolean(ws.online));
    }
  }

  // Update open generic module status pill or close if module was disabled/removed.
  for (const [mid, entry] of moduleShells.entries()) {
    const ws = byId.get(mid);
    if (ws) {
      entry.statusPill.textContent = ws.online ? "ONLINE" : "OFFLINE";
      entry.statusPill.className = `pill ${ws.online ? "pill-ok" : "pill-muted"}`;
    }
  }
  if (activeMode !== "catbot" && !byId.has(activeMode) && !switching) {
    switchMode("catbot");
  }
  syncButtons();
}

function drawSub() {
  if (!studioShell || !subBody) return;
  syncWorkspaceSlots();
  if (botPicker) {
    const sortedBots = [...state.bots].sort((a, b) => {
      if (a.bot_id === STUDIO_PRODUCER_ID) return -1;
      if (b.bot_id === STUDIO_PRODUCER_ID) return 1;
      return 0;
    });
    const botList = sortedBots.map((b) => [
      b.bot_id,
      b.bot_id === STUDIO_PRODUCER_ID
        ? `🎬 ${b.name || "Studio ProducerBot"} (@${b.bot_id})`
        : `${b.name || b.bot_id} (@${b.bot_id})`,
    ]);
    const sig = JSON.stringify([botList, state.activeBot]);
    if (botPicker.__sig !== sig) {
      botPicker.__sig = sig;
      fill(botPicker, options(botList, state.activeBot));
    }
  }
  if (pendingProducerSelect && activeMode === "studio") {
    const hasProducer = state.bots.some((b) => b.bot_id === STUDIO_PRODUCER_ID);
    if (hasProducer) {
      pendingProducerSelect = false;
      if (state.activeBot !== STUDIO_PRODUCER_ID) {
        document.dispatchEvent(new CustomEvent("catbot:open-bot", { detail: STUDIO_PRODUCER_ID }));
      }
    }
  }
  for (const b of studioShell.querySelectorAll("[data-stab]")) {
    b.classList.toggle("active", b.dataset.stab === subTab);
  }
  if (subTab === "desk") {
    if (!deskFrame) {
      deskFrame = h("iframe", {
        class: "studio-desk-frame",
        src: "/x/studio/desk",
        title: "Catbot Studio V2 Engine Desk",
        sandbox: "allow-scripts allow-forms allow-same-origin",
      });
    }
    if (subBody.firstChild !== deskFrame || subBody.childNodes.length !== 1) {
      fill(subBody, deskFrame);
    }
    return;
  }

  const s = state.studioHealth || {};
  const checkpoints = s.studio?.checkpoints || [];
  const critic = s.studio?.critic_model || "qwen3-vl:4b-instruct";
  const renders = state.assets.filter((a) => String(a.producer_id || "").toLowerCase().includes("studio")).slice(0, 24);
  const briefEl = h("textarea", {
    class: "filter-input studio-brief",
    rows: "3",
    placeholder: "Describe the concept art, scene, lighting, or ComfyUI workflow brief…",
    value: brief,
    oninput: (e) => { brief = e.target.value; },
  });
  const styleEl = h("input", {
    class: "filter-input grow",
    placeholder: "Style direction (e.g. painterly concept art, dramatic lighting)",
    value: style,
    oninput: (e) => { style = e.target.value; },
  });
  const roundsEl = h("select", { value: String(rounds), onchange: (e) => { rounds = Number(e.target.value) || 1; } },
    options([["1", "1 round"], ["2", "2 rounds (critic)"], ["3", "3 rounds (critic)"], ["5", "5 rounds (auto)"]], String(rounds)));

  const produce = async (e) => {
    e.preventDefault();
    if (!brief.trim()) return toast("Enter a concept art brief first.", "error");
    const r = await attempt(() => post("/rpc/v1/studio/produce", {
      title: brief.trim().slice(0, 48),
      prompt_goal: brief.trim(),
      style_notes: style.trim(),
      max_iterations: rounds,
    }), { button: e.submitter, failed: "Studio V2 produce failed", done: "Studio V2 finished rendering." });
    if (r) load("assets", "studio");
  };

  fill(subBody,
    h("div", { class: "studio-blinds-grid" },
      h("form", { class: "card studio-blind-controls", onsubmit: produce },
        h("div", { class: "card-row" },
          h("strong", null, "ComfyUI + Local VLM Pipeline"),
          h("span", { class: `pill ${s.online ? "pill-ok" : "pill-muted"}` }, s.online ? `${checkpoints.length} ckpt` : "offline")),
        h("div", { class: "mono one-line", title: checkpoints.join(", ") }, checkpoints.length ? `Checkpoints: ${checkpoints.slice(0, 3).join(", ")}` : "Checkpoints: start ComfyUI on :8188"),
        h("div", { class: "mono one-line" }, `Critic: ${critic}`),
        briefEl,
        h("div", { class: "card-row" }, styleEl, roundsEl, h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "▶ Produce"))),
      h("div", { class: "studio-gallery-pane" },
        h("div", { class: "card-row" },
          h("strong", null, `Studio V2 Renders (${renders.length})`),
          h("button", { class: "btn btn-sm", onclick: () => load("assets", "studio") }, "↻ Refresh")),
        renders.length
          ? h("div", { class: "studio-gallery-grid" }, renders.map((a) =>
            h("button", { class: "studio-thumb-card", title: a.filename, onclick: () => openAsset(a.asset_id, a.filename, a.mime_type) },
              h("img", { class: "studio-thumb-img", src: `/rpc/v1/assets/${id(a.asset_id)}/blob`, alt: a.filename, loading: "lazy" }),
              h("span", { class: "studio-thumb-cap one-line" }, a.filename))))
          : h("div", { class: "card" },
            h("strong", null, "No Studio V2 renders yet"),
            h("div", { class: "mono" }, "Enter a concept brief on the left—or ask your bot in the left chat to produce one. General chat artifacts stay in the Artifacts tab on the Catbot board.")))));
}

function syncButtons() {
  if (!switchEl) return;
  for (const btn of switchEl.querySelectorAll(".mode-btn")) {
    const on = btn.dataset.mode === activeMode;
    btn.classList.toggle("active", on);
    btn.setAttribute("aria-selected", String(on));
  }
}

export function switchMode(next) {
  if (switching || next === activeMode) return;
  if (next === "catbot") {
    if (!activeShell || REDUCED()) {
      activeMode = "catbot";
      activeShell = null;
      activeDoorWrap = null;
      activeContentWrap = null;
      syncButtons();
      setExpansionWorkspace(null, { animate: false });
      return;
    }
    switching = true;
    const shell = activeShell;
    const doorWrap = activeDoorWrap;
    const contentWrap = activeContentWrap;
    doorWrap.classList.remove("doors-parked");
    requestAnimationFrame(() => {
      doorWrap.classList.add("doors-closing");
      doorWrap.classList.remove("doors-open");
      contentWrap.classList.remove("revealed");
      setTimeout(() => {
        activeMode = "catbot";
        activeShell = null;
        activeDoorWrap = null;
        activeContentWrap = null;
        syncButtons();
        setExpansionWorkspace(null, { animate: true });
        doorWrap.classList.remove("doors-closing");
        shell.classList.remove("chamber-in");
        setTimeout(() => { switching = false; }, 350);
      }, 290);
    });
    return;
  }

  // Guard: hidden/uninstalled modules are completely inert and do nothing.
  // If workspaces haven't finished their initial fetch yet (e.g. ?view= opening a Studio view
  // in a new window), queue the requested mode so it opens as soon as workspaces arrive.
  const ws = findWorkspace(next);
  if (!ws) {
    if (!(state.workspaces || []).length) pendingInitialMode = next;
    return;
  }

  const target = next === "studio" ? buildStudioShell() : buildModuleShell(ws);
  const { shell, doorWrap, contentWrap } = target;
  switching = true;
  activeMode = next;
  activeShell = shell;
  activeDoorWrap = doorWrap;
  activeContentWrap = contentWrap;
  syncButtons();
  if (next === "studio") {
    // Default the left Bot Chat to Studio ProducerBot while keeping full freedom to switch bots.
    if (state.bots.some((b) => b.bot_id === STUDIO_PRODUCER_ID)) {
      pendingProducerSelect = false;
      if (state.activeBot !== STUDIO_PRODUCER_ID) {
        document.dispatchEvent(new CustomEvent("catbot:open-bot", { detail: STUDIO_PRODUCER_ID }));
      }
    } else {
      pendingProducerSelect = true;
    }
    drawSub();
  }

  doorWrap.classList.remove("doors-open", "doors-closing", "doors-parked");
  contentWrap.classList.remove("revealed");
  shell.classList.remove("chamber-in");
  setExpansionWorkspace(shell, { animate: !REDUCED() });

  if (REDUCED()) {
    shell.classList.add("chamber-in");
    doorWrap.classList.add("doors-open", "doors-parked");
    contentWrap.classList.add("revealed");
    switching = false;
    if (next === "studio") load("studio", "assets");
    return;
  }
  requestAnimationFrame(() => requestAnimationFrame(() => {
    shell.classList.add("chamber-in");
    setTimeout(() => {
      doorWrap.classList.add("doors-open");
      contentWrap.classList.add("revealed");
      setTimeout(() => {
        doorWrap.classList.add("doors-parked");
        switching = false;
        if (next === "studio") load("studio", "assets");
      }, 520);
    }, 210);
  }));
}

export const getActiveMode = () => activeMode;

let pendingInitialMode = new URLSearchParams(location.search).get("mode") || "";

export function startStudioMode(el) {
  switchEl = el;
  if (switchEl) {
    switchEl.addEventListener("click", (e) => {
      const btn = e.target.closest?.(".mode-btn");
      if (!btn || btn.hidden || btn.disabled) return;
      if (btn.dataset.mode) switchMode(btn.dataset.mode);
    });
  }
  document.addEventListener("catbot:switch-mode", (e) => switchMode(e.detail || "catbot"));
  document.addEventListener("catbot:expansion-closed", () => {
    activeMode = "catbot";
    activeShell = null;
    activeDoorWrap = null;
    activeContentWrap = null;
    syncButtons();
  });
  watch(["workspaces", "studioHealth"], () => {
    syncWorkspaceSlots();
    if (pendingInitialMode && pendingInitialMode !== "catbot" && findWorkspace(pendingInitialMode)) {
      const go = pendingInitialMode;
      pendingInitialMode = "";
      switchMode(go);
    }
  });
  syncWorkspaceSlots();
}
