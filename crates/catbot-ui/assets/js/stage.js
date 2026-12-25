// The Stage: files bots made, Studio renders, their games and apps in a closed frame, the driven
// screen, and the audit log.
import { h, fill, reconcile } from "./dom.js";
import { state, set, watch, load, botOr } from "./store.js";
import { get, post, assetUrl, id } from "./api.js";
import { on } from "./events.js";
import { botMark } from "./mascots.js";
import { attempt, toast } from "./dialogs.js";
import { bytes, shortWhen } from "./words.js";

const log = [];
let consoleBox = null;
let tab = "artifacts";
let query = "";
let page = null; // the page now running
let frame = null;
let studio = { busy: false, result: null };
let shot = null;
const bodies = {};
let tabs = null;

export function stageLog(level, words) {
  log.push([level, String(words).slice(0, 2000)]);
  if (log.length > 60) log.shift();
  if (!consoleBox) return;
  fill(consoleBox, log.map(([l, w]) => h("div", { class: `console-line ${l === "err" || l === "error" ? "err" : ""}` }, `[${l}] ${w}`)));
  consoleBox.scrollTop = consoleBox.scrollHeight;
}
// A page on the Stage may write to its console, and only the one on the Stage.
window.addEventListener("message", (ev) => {
  if (frame && ev.source === frame.contentWindow && ev.data?.catbotStageConsole) stageLog(ev.data.level === "err" || ev.data.level === "error" ? "err" : "log", ev.data.msg ?? "");
});

const TABS = {
  artifacts: () => `Artifacts (${state.assets.length})`,
  studio: () => `Studio V2 (${state.studioHealth.online ? "ONLINE" : "OFFLINE"})`,
  simulator: () => `Apps & Games (${state.pages.length})`,
  skydive: () => "Skydive View",
  audit: () => "Audit",
};
export function showTab(next) {
  tab = next;
  drawTabs();
  draw[tab]();
}
function drawTabs() {
  fill(tabs, Object.entries(TABS).map(([key, words]) => h("button", { class: `btn btn-sm ${key === tab ? "active" : ""}`, role: "tab", "aria-selected": String(key === tab), onclick: () => showTab(key) }, words())));
  for (const [key, el] of Object.entries(bodies)) el.hidden = key !== tab;
}

const picture = (a) => {
  const img = h("img", { class: "studio-img", alt: a.filename, loading: "lazy" });
  assetUrl(a.asset_id).then((url) => { img.src = url; }).catch(() => img.remove());
  return h("button", { class: "picture-button", title: `Open ${a.filename}`, "aria-label": `Open ${a.filename}`, data: { openAsset: a.asset_id, assetName: a.filename, assetMime: a.mime_type } }, img);
};
const assetCard = (a) => h("div", { class: "card" },
  h("div", { class: "card-row" }, h("strong", { class: "one-line", title: a.filename }, a.filename), h("span", { class: "chat-banner-row nowrap" }, h("span", { class: "pill pill-muted" }, a.producer_id || "file"), h("span", { class: "mono" }, bytes(a.size_bytes)))),
  a.kind === "image" && a.mime_type !== "image/svg+xml" ? picture(a) : h("button", { class: "btn btn-sm self-start", data: { openAsset: a.asset_id, assetName: a.filename, assetMime: a.mime_type } }, `↗ Open ${a.kind || "file"}`));

const ofStudio = (a) => String(a.producer_id || "").toLowerCase().includes("studio");

export async function runStudio(goal, style, rounds) {
  studio = { busy: true, result: null };
  document.dispatchEvent(new CustomEvent("catbot:show-box", { detail: "stage" }));
  showTab("studio");
  try {
    studio.result = await post("/rpc/v1/studio/produce", { title: goal.slice(0, 48), prompt_goal: goal, style_notes: style, max_iterations: rounds });
    await load("assets");
  } catch (e) {
    toast(`Studio V2: ${e.message}`, "error");
  } finally {
    studio.busy = false;
    draw.studio();
  }
}

export function openPage(slug) {
  page = state.pages.find((p) => p.slug === slug) || { slug, title: slug, bot_id: "" };
  document.dispatchEvent(new CustomEvent("catbot:show-box", { detail: "stage" }));
  showTab("simulator");
  runPage();
}

let runs = 0;
function runPage() {
  const runner = bodies.simulator.querySelector(".stage-runner");
  if (!page) { frame = null; consoleBox = null; return fill(runner); }
  // A closed frame: scripts run, but with no address of Catbot's own and no way to its data.
  frame = h("iframe", { class: "sim-frame", title: page.title, sandbox: "allow-scripts", src: `/pages/${id(page.slug)}?v=${++runs}` });
  consoleBox = h("div", { class: "console-box", role: "log", "aria-label": "The page's console" });
  fill(runner,
    h("div", { class: "card-row" }, h("strong", { class: "one-line" }, `▶ ${page.title} `, page.bot_id ? h("span", { class: "mono" }, `by @${page.bot_id}`) : null),
      h("span", { class: "chat-banner-row nowrap" }, h("button", { class: "btn btn-sm", onclick: runPage }, "↻ Restart"), h("a", { class: "btn btn-sm", href: `/pages/${id(page.slug)}`, target: "_blank", rel: "noopener" }, "↗ Pop Out"), h("button", { class: "btn btn-sm", "aria-label": "Close this page", onclick: () => { page = null; runPage(); draw.simulator(); } }, "✕"))),
    frame, consoleBox);
  stageLog("log", `${page.title} started in a closed frame.`);
  draw.simulator();
}

const draw = {
  artifacts() {
    const box = bodies.artifacts.querySelector(".stack");
    const q = query.trim().toLowerCase();
    const list = state.assets.filter((a) => !q || `${a.filename} ${a.producer_id} ${a.kind}`.toLowerCase().includes(q)).slice(0, 60);
    if (!list.length) return fill(box, h("div", { class: "mono" }, q ? `No artifacts match "${query}".` : "No artifacts yet. Pictures, documents and renders that your bots make appear here."));
    reconcile(box, list, (a) => a.asset_id, () => "", assetCard);
  },
  studio() {
    const box = bodies.studio;
    const now = state.studioHealth;
    const keep = box.querySelector("form");
    const goal = keep?.elements.goal.value || "";
    const focused = document.activeElement?.name;
    const form = h("form", { class: "stack", onsubmit: (e) => { e.preventDefault(); const f = e.target.elements; if (f.goal.value.trim()) runStudio(f.goal.value.trim(), f.style.value.trim(), Number(f.rounds.value)); } },
      h("input", { name: "goal", class: "filter-input", value: goal, required: true, "aria-label": "What to draw", placeholder: "Concept art brief (e.g. bioluminescent cybernetic cat workshop)..." }),
      h("div", { class: "card-row" },
        h("input", { name: "style", class: "filter-input grow", "aria-label": "Style", value: keep?.elements.style.value || "painterly concept art, dramatic volumetric lighting" }),
        h("select", { name: "rounds", "aria-label": "Rounds", value: keep?.elements.rounds.value || "1" }, [1, 2, 3].map((n) => h("option", { value: n }, `${n} round${n > 1 ? "s" : ""}`))),
        h("button", { class: "btn btn-sm btn-accent", type: "submit", disabled: studio.busy }, studio.busy ? "Rendering..." : "▶ Produce")));
    const mine = state.assets.filter((a) => a.kind === "image" && ofStudio(a)).slice(0, 6);
    fill(box,
      h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, "Catbot Studio V2 (ComfyUI + Local VLM)"), h("span", { class: `pill ${now.online ? "pill-ok" : "pill-muted"}` }, now.online ? "ONLINE" : "OFFLINE")),
        h("div", { class: "mono" }, now.online ? `Checkpoints: ${(now.studio?.checkpoints || []).join(", ") || "none"} · Critic: ${now.studio?.critic_model || "none"}` : "Studio V2 is not running."), form),
      (studio.result?.outcome?.verdicts || []).map((v) => h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, `Round ${v.iteration} · Critic: ${v.score}/100`), h("span", { class: `pill ${v.passed ? "pill-ok" : "pill-muted"}` }, v.passed ? "PASSED" : "AGAIN")), v.issues?.length ? h("div", { class: "mono" }, `Issues: ${v.issues.join("; ")}`) : null, v.prompt_delta ? h("div", { class: "mono" }, `Next: ${v.prompt_delta}`) : null)),
      mine.length ? mine.map(assetCard) : h("div", { class: "mono" }, "No Studio V2 renders yet."));
    if (focused && form.elements[focused]) form.elements[focused].focus();
  },
  simulator() {
    const box = bodies.simulator.querySelector(".stage-apps");
    fill(box, state.pages.length
      ? h("div", { class: "stage-apps-list" }, state.pages.map((p) => h("button", { class: `stage-app-card ${page?.slug === p.slug ? "active" : ""}`, title: `Open ${p.title}`, data: { openStagePage: p.slug, catFollow: true } }, botMark(botOr(p.bot_id), 24), h("span", { class: "stage-app-meta" }, h("span", { class: "stage-app-title" }, p.title), h("span", { class: "mono" }, `@${p.bot_id} · /pages/${p.slug}`)))))
      : h("div", { class: "card" }, h("strong", null, "No games or apps yet"), h("div", { class: "mono" }, "Ask a bot to build one, for example: \"Build a puzzle game and publish it.\" It appears here to play.")));
  },
  skydive() {
    const hud = state.drive.hud || {};
    const t = state.driveTargets || {};
    const screens = t.kde_wayland_live?.displays || [];
    fill(bodies.skydive,
      h("div", { class: "card" },
        h("div", { class: "card-row" }, h("strong", null, "Live Skydive Viewport"), h("span", { class: `pill ${hud.active ? "pill-ok" : "pill-muted"}` }, hud.active ? "HUD ON" : "SAFE")),
        screens.length ? screens.map((d) => h("div", { class: "mono" }, `Display #${d.display_id}: ${d.logical_width}×${d.logical_height} @ (${d.offset_x},${d.offset_y}) scale ${d.scale_factor}x`)) : h("div", { class: "mono" }, "No screens found."),
        h("div", { class: "mono" }, t.docker_sandbox ? `Docker: ${t.docker_sandbox.docker_available ? "available" : "not available"} · container ${t.docker_sandbox.container_state}` : "Docker is not here."),
        h("div", { class: "card-row" },
          h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => { shot = (await get("/rpc/v1/drive/frame")).frame; draw.skydive(); }, { button: e.currentTarget, failed: "No picture" }) }, "📷 Capture Frame"),
          h("button", { class: "btn btn-sm btn-danger", onclick: () => halt("Stage Kill Switch") }, "■ Kill Switch (Esc×2)"))),
      h("div", { class: "card" }, /^data:image\/(png|jpeg|webp);base64,/.test(shot?.data_url || "")
        ? [h("img", { class: "studio-img", src: shot.data_url, alt: "The driven screen" }), h("div", { class: "mono" }, `Frame #${shot.seq} · ${shot.width || "?"}×${shot.height || "?"}`)]
        : h("div", { class: "mono" }, "Start a Local Skydive session, then press Capture Frame to see the screen. The Kill Switch and the blocked apps always hold.")));
  },
  audit() {
    reconcile(bodies.audit, state.audit, (a) => a.id, () => "", (a) => h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, `${a.bot_id} · ${a.action_kind}`), h("span", { class: "pill pill-muted" }, a.decision)), h("div", { class: "mono" }, a.summary), h("div", { class: "mono" }, shortWhen(a.recorded_at))));
    if (!state.audit.length) fill(bodies.audit, h("div", { class: "mono" }, "The audit log is empty."));
  },
};

export async function halt(reason) {
  try { await post("/rpc/v1/drive/halt", { reason }); } catch (e) { toast(`The Kill Switch did not answer: ${e.message}`, "error"); }
  load("drive");
}

export const stageWidget = {
  id: "stage", icon: "◧", short: "Stage",
  title: () => "Artifact & Simulator Stage",
  mount(body) {
    tabs = h("div", { class: "stage-tabs", role: "tablist", "aria-label": "Stage" });
    for (const key of Object.keys(TABS)) bodies[key] = h("div", { class: "stage-body stack", role: "tabpanel" });
    fill(bodies.artifacts, h("input", { class: "filter-input", type: "search", placeholder: "Filter artifacts by filename or source...", "aria-label": "Filter artifacts", oninput: (e) => { query = e.target.value; draw.artifacts(); } }), h("div", { class: "stack" }));
    fill(bodies.simulator, h("div", { class: "stage-apps" }), h("div", { class: "stage-runner stack" }));
    fill(body, tabs, Object.values(bodies));
    const redraw = (key) => () => { drawTabs(); if (tab === key) draw[key](); };
    watch("assets", redraw("artifacts"));
    watch(["studioHealth", "assets"], redraw("studio"));
    watch(["pages", "bots"], redraw("simulator"));
    watch(["drive", "driveTargets"], redraw("skydive"));
    watch("audit", redraw("audit"));
    on("stage.page", () => load("pages"));
    on("picture.changed", (e) => { if ((e.picture || e).state !== "drawing") load("assets"); });
    on("studio.produced", () => load("assets"));
    on("drive.hud", (hud) => set({ drive: { ...state.drive, hud } }));
    showTab(tab);
  },
};
