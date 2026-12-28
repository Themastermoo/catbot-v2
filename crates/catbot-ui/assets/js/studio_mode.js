// The Catbot | Studio Switch: opens from the center behind two digital sliding doors, leaving a
// single live Bot Chat panel on the left while Studio V2 expands across the center and right.
import { h, fill, options } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post, id } from "./api.js";
import { attempt, toast } from "./dialogs.js";
import { openAsset } from "./assets_view.js";
import { setExpansionWorkspace } from "./board.js";

const REDUCED = () => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

let activeMode = "catbot"; // "catbot" | "studio"
let switching = false;
let switchEl = null;
let studioDot = null;
let subTab = "blinds"; // "blinds" | "desk"
let studioShell = null;
let doorWrap = null;
let contentWrap = null;
let statusPill = null;
let subBody = null;
let botPicker = null;
let brief = "";
let style = "painterly concept art, dramatic volumetric lighting";
let rounds = 1;
let deskFrame = null;

function makeDoors() {
  return h("div", { class: "digital-doors", "aria-hidden": "true" },
    h("div", { class: "door-leaf door-left" },
      h("div", { class: "door-emblem door-emblem-left" }, "CATBOT")),
    h("div", { class: "door-seam" }),
    h("div", { class: "door-leaf door-right" },
      h("div", { class: "door-emblem door-emblem-right" }, "STUDIO V2")));
}

function buildStudioShell() {
  if (studioShell) return studioShell;
  statusPill = h("span", { class: "pill pill-muted" }, "CHECKING…");
  botPicker = h("select", {
    class: "studio-bot-picker",
    "aria-label": "Directing bot",
    title: "Switch which bot is in the left chat panel",
    onchange: (e) => {
      if (e.target.value) document.dispatchEvent(new CustomEvent("catbot:open-bot", { detail: e.target.value }));
    },
  });
  const tabBlinds = h("button", { class: "btn btn-sm active", data: { stab: "blinds" }, onclick: () => { subTab = "blinds"; drawSub(); } }, "🎨 Blinds & Gallery");
  const tabDesk = h("button", { class: "btn btn-sm", data: { stab: "desk" }, onclick: () => { subTab = "desk"; drawSub(); } }, "🖥 Live Engine Desk");
  const closeBtn = h("button", { class: "btn btn-sm", title: "Close Studio doors and return to Catbot board", onclick: () => switchMode("catbot") }, "✕ Back to Catbot");

  const head = h("div", { class: "panel-head studio-ws-head" },
    h("span", { class: "panel-title" },
      h("span", { "aria-hidden": "true" }, "🎨"),
      h("span", null, "Catbot Studio V2"),
      statusPill),
    h("div", { class: "panel-head-actions studio-ws-actions" },
      h("span", { class: "mono studio-ws-label" }, "Chat:"),
      botPicker,
      tabBlinds,
      tabDesk,
      closeBtn));

  subBody = h("div", { class: "panel-body studio-ws-body" });
  contentWrap = h("div", { class: "studio-ws-inner" }, head, subBody);
  doorWrap = makeDoors();
  studioShell = h("section", { class: "panel studio-workspace", "aria-label": "Catbot Studio V2 Workspace" }, contentWrap, doorWrap);

  watch(["studioHealth", "assets", "bots", "activeBot"], () => {
    syncDot();
    if (activeMode === "studio" && !switching) drawSub();
  });
  return studioShell;
}

function syncDot() {
  const online = Boolean(state.studioHealth?.online);
  if (studioDot) studioDot.classList.toggle("online", online);
  if (statusPill) {
    statusPill.textContent = online ? "ONLINE" : "OFFLINE";
    statusPill.className = `pill ${online ? "pill-ok" : "pill-muted"}`;
  }
}

function drawSub() {
  if (!studioShell || !subBody) return;
  syncDot();
  if (botPicker) {
    const botList = state.bots.map((b) => [b.bot_id, `${b.name || b.bot_id} (@${b.bot_id})`]);
    const sig = JSON.stringify([botList, state.activeBot]);
    if (botPicker.__sig !== sig) {
      botPicker.__sig = sig;
      fill(botPicker, options(botList, state.activeBot));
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
    fill(subBody,
      h("div", { class: "card-row" },
        h("span", { class: "mono" }, "Served live from out-of-process AGPL-3.0 studio-engine via /x/studio/desk"),
        h("button", { class: "btn btn-sm", onclick: () => { deskFrame.src = `/x/studio/desk?t=${Date.now()}`; } }, "↻ Reload Desk")),
      deskFrame);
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
    if (r) load("assets", "studioHealth");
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
          h("button", { class: "btn btn-sm", onclick: () => load("assets", "studioHealth") }, "↻ Refresh")),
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
  const shell = buildStudioShell();
  if (next === "studio") {
    switching = true;
    activeMode = "studio";
    syncButtons();
    drawSub();

    doorWrap.classList.remove("doors-open", "doors-closing", "doors-parked");
    contentWrap.classList.remove("revealed");
    shell.classList.remove("chamber-in");
    setExpansionWorkspace(shell, { animate: !REDUCED() });

    if (REDUCED()) {
      shell.classList.add("chamber-in");
      doorWrap.classList.add("doors-open", "doors-parked");
      contentWrap.classList.add("revealed");
      switching = false;
      load("studioHealth", "assets");
      return;
    }
    // Beat 1: Bot Chat glides mechanically left while the closed-door Studio chamber fades into place.
    // Beat 2: As Bot Chat locks onto the left rail (~210ms), the two digital doors unseal and part wide.
    requestAnimationFrame(() => requestAnimationFrame(() => {
      shell.classList.add("chamber-in");
      setTimeout(() => {
        doorWrap.classList.add("doors-open");
        contentWrap.classList.add("revealed");
        setTimeout(() => {
          doorWrap.classList.add("doors-parked");
          switching = false;
          load("studioHealth", "assets");
        }, 520);
      }, 210);
    }));
  } else {
    if (REDUCED()) {
      activeMode = "catbot";
      syncButtons();
      setExpansionWorkspace(null, { animate: false });
      return;
    }
    switching = true;
    doorWrap.classList.remove("doors-parked");
    requestAnimationFrame(() => {
      doorWrap.classList.add("doors-closing");
      doorWrap.classList.remove("doors-open");
      contentWrap.classList.remove("revealed");
      setTimeout(() => {
        activeMode = "catbot";
        syncButtons();
        setExpansionWorkspace(null, { animate: true });
        doorWrap.classList.remove("doors-closing");
        shell.classList.remove("chamber-in");
        setTimeout(() => { switching = false; }, 350);
      }, 290);
    });
  }
}

export function startStudioMode(el) {
  switchEl = el;
  studioDot = document.getElementById("studio-mode-dot");
  if (switchEl) {
    switchEl.addEventListener("click", (e) => {
      const btn = e.target.closest?.(".mode-btn");
      if (btn?.dataset.mode) switchMode(btn.dataset.mode);
    });
  }
  document.addEventListener("catbot:switch-mode", (e) => switchMode(e.detail || "studio"));
  document.addEventListener("catbot:expansion-closed", () => { activeMode = "catbot"; syncButtons(); });
  watch("studioHealth", syncDot);
  syncDot();
}
