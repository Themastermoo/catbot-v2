// Individual Stage cards: Artifacts, Generations, Apps & Games (closed simulator frame), and
// Audit Log — each its own moveable, resizeable Fences card toggled from the top bar.
import { h, fill, reconcile } from "./dom.js";
import { state, set, watch, load, botOr } from "./store.js";
import { get, post, assetUrl, id } from "./api.js";
import { on } from "./events.js";
import { botMark } from "./mascots.js";
import { attempt, toast } from "./dialogs.js";
import { bytes, shortWhen } from "./words.js";
import { isPdfAsset } from "./pdfs.js";

const log = [];
let consoleBox = null;
let query = "";
let genQuery = "";
let auditQuery = "";
let page = null; // the page now running
let frame = null;
let runs = 0;
let appsBox = null;
let runnerBox = null;

export function stageLog(level, words) {
  log.push([level, String(words).slice(0, 2000)]);
  if (log.length > 60) log.shift();
  if (!consoleBox) return;
  fill(consoleBox, log.map(([l, w]) => h("div", { class: `console-line ${l === "err" || l === "error" ? "err" : ""}` }, `[${l}] ${w}`)));
  consoleBox.scrollTop = consoleBox.scrollHeight;
}

// A page in Apps & Games may write to its console, and only that page.
window.addEventListener("message", (ev) => {
  if (frame && ev.source === frame.contentWindow && ev.data?.catbotStageConsole) {
    stageLog(ev.data.level === "err" || ev.data.level === "error" ? "err" : "log", ev.data.msg ?? "");
  }
});

export const isGeneration = (a) => {
  const src = String(a.producer_id || "").toLowerCase();
  return (a.kind === "image" || String(a.mime_type || "").startsWith("image/"))
    && (src.includes("studio") || src.includes("picture") || src.includes("comfy") || src.includes("blender") || src.includes("gen"));
};

const picture = (a) => {
  const img = h("img", { class: "studio-img", alt: a.filename, loading: "lazy" });
  assetUrl(a.asset_id).then((url) => { img.src = url; }).catch(() => img.remove());
  return h("button", { class: "picture-button", title: `Open ${a.filename}`, "aria-label": `Open ${a.filename}`, data: { openAsset: a.asset_id, assetName: a.filename, assetMime: a.mime_type } }, img);
};

const assetCard = (a) => h("div", { class: "card" },
  h("div", { class: "card-row" },
    h("strong", { class: "one-line", title: a.filename }, a.filename),
    h("span", { class: "chat-banner-row nowrap" },
      h("span", { class: "pill pill-muted" }, a.producer_id || "file"),
      h("span", { class: "mono" }, bytes(a.size_bytes)))),
  a.kind === "image" && a.mime_type !== "image/svg+xml"
    ? picture(a)
    : h("button", { class: "btn btn-sm self-start", data: { openAsset: a.asset_id, assetName: a.filename, assetMime: a.mime_type } }, `↗ Open ${a.kind || "file"}`));

export async function runStudio(goal, style, rounds) {
  document.dispatchEvent(new CustomEvent("catbot:switch-mode", { detail: "studio" }));
  try {
    await post("/rpc/v1/studio/produce", { title: goal.slice(0, 48), prompt_goal: goal, style_notes: style, max_iterations: rounds });
    await load("assets");
    toast("Studio V2 finished rendering.");
  } catch (e) {
    toast(`Studio V2: ${e.message}`, "error");
  }
}

function drawAppsList() {
  if (!appsBox) return;
  fill(appsBox, state.pages.length
    ? h("div", { class: "stage-apps-list" }, state.pages.map((p) =>
      h("button", { class: `stage-app-card ${page?.slug === p.slug ? "active" : ""}`, title: `Open ${p.title}`, data: { openStagePage: p.slug, catFollow: true } },
        botMark(botOr(p.bot_id), 24),
        h("span", { class: "stage-app-meta" },
          h("span", { class: "stage-app-title" }, p.title),
          h("span", { class: "mono" }, `@${p.bot_id} · /pages/${p.slug}`)))))
    : h("div", { class: "card" },
      h("strong", null, "No games or apps yet"),
      h("div", { class: "mono" }, "Ask a bot to build one, for example: \"Build a puzzle game and publish it.\" It appears here to play.")));
}

function runPage() {
  if (!runnerBox) return;
  if (!page) { frame = null; consoleBox = null; return fill(runnerBox); }
  // A closed frame: scripts run, but with no address of Catbot's own and no way to its data.
  frame = h("iframe", { class: "sim-frame", title: page.title, sandbox: "allow-scripts", src: `/pages/${id(page.slug)}?v=${++runs}` });
  consoleBox = h("div", { class: "console-box", role: "log", "aria-label": "The page's console" });
  fill(runnerBox,
    h("div", { class: "card-row" },
      h("strong", { class: "one-line" }, `▶ ${page.title} `, page.bot_id ? h("span", { class: "mono" }, `by @${page.bot_id}`) : null),
      h("span", { class: "chat-banner-row nowrap" },
        h("button", { class: "btn btn-sm", onclick: runPage }, "↻ Restart"),
        h("a", { class: "btn btn-sm", href: `/pages/${id(page.slug)}`, target: "_blank", rel: "noopener" }, "↗ Pop Out"),
        h("button", { class: "btn btn-sm", "aria-label": "Close this page", onclick: () => { page = null; runPage(); drawAppsList(); } }, "✕"))),
    frame, consoleBox);
  stageLog("log", `${page.title} started in a closed frame.`);
  drawAppsList();
}

export function openPage(slug) {
  page = state.pages.find((p) => p.slug === slug) || { slug, title: slug, bot_id: "" };
  document.dispatchEvent(new CustomEvent("catbot:show-box", { detail: "apps" }));
  runPage();
}

export async function halt(reason) {
  try { await post("/rpc/v1/drive/halt", { reason }); } catch (e) { toast(`The Kill Switch did not answer: ${e.message}`, "error"); }
  load("drive");
}

/** Live Skydive viewport section embedded inside the Local Skydive card. */
export function mountSkydiveViewport(container) {
  let shot = null;
  const draw = () => {
    const t = state.driveTargets || {};
    const screens = t.kde_wayland_live?.displays || [];
    fill(container,
      h("div", { class: "card" },
        h("div", { class: "card-row" },
          h("strong", null, "Live Skydive Viewport"),
          h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => { shot = (await get("/rpc/v1/drive/frame")).frame; draw(); }, { button: e.currentTarget, failed: "No picture" }) }, "📷 Capture Frame")),
        screens.length ? screens.map((d) => h("div", { class: "mono" }, `Display #${d.display_id}: ${d.logical_width}×${d.logical_height} @ (${d.offset_x},${d.offset_y}) scale ${d.scale_factor}x`)) : h("div", { class: "mono" }, "No screens found."),
        h("div", { class: "mono" }, t.docker_sandbox ? `Docker: ${t.docker_sandbox.docker_available ? "available" : "not available"} · container ${t.docker_sandbox.container_state}` : "Docker is not here."),
        /^data:image\/(png|jpeg|webp);base64,/.test(shot?.data_url || "")
          ? [h("img", { class: "studio-img", src: shot.data_url, alt: "The driven screen" }), h("div", { class: "mono" }, `Frame #${shot.seq} · ${shot.width || "?"}×${shot.height || "?"}`)]
          : h("div", { class: "mono" }, "Press Capture Frame to preview the driven screen.")));
  };
  watch(["drive", "driveTargets"], draw);
  draw();
}

// Keeps id "stage" so existing layouts and shortcuts map cleanly to the Artifacts card.
export const stageWidget = {
  id: "stage", icon: "🖼", short: "Artifacts",
  title: () => "Artifacts",
  badge: () => String(state.assets.filter((a) => !isPdfAsset(a)).length),
  mount(body) {
    const list = h("div", { class: "stack" });
    const draw = () => {
      const q = query.trim().toLowerCase();
      const shown = state.assets.filter((a) => !isPdfAsset(a) && (!q || `${a.filename} ${a.producer_id} ${a.kind}`.toLowerCase().includes(q))).slice(0, 60);
      if (!shown.length) return fill(list, h("div", { class: "mono" }, q ? `No artifacts match "${query}".` : "No artifacts yet. Files and pictures from your bots appear here (PDFs live in the PDFs box)."));
      reconcile(list, shown, (a) => a.asset_id, () => "", assetCard);
    };
    fill(body,
      h("input", { class: "filter-input", type: "search", placeholder: "Filter artifacts by filename or source…", "aria-label": "Filter artifacts", oninput: (e) => { query = e.target.value; draw(); } }),
      list);
    watch("assets", draw);
    on("picture.changed", (e) => { if ((e.picture || e).state !== "drawing") load("assets"); });
    on("studio.produced", () => load("assets"));
    on("drive.hud", (hud) => set({ drive: { ...state.drive, hud } }));
    draw();
  },
};

export const generationsWidget = {
  id: "generations", icon: "✨", short: "Generations",
  title: () => "Generations",
  badge: () => String(state.assets.filter(isGeneration).length),
  mount(body) {
    const list = h("div", { class: "stack" });
    const draw = () => {
      const q = genQuery.trim().toLowerCase();
      const shown = state.assets.filter((a) => isGeneration(a) && (!q || `${a.filename} ${a.producer_id}`.toLowerCase().includes(q))).slice(0, 60);
      if (!shown.length) {
        return fill(list, h("div", { class: "card" },
          h("strong", null, q ? `No generations match "${genQuery}"` : "No generated media yet"),
          h("div", { class: "mono" }, "Images and renders from /image, ComfyUI, Blender, or Studio V2 appear here.")));
      }
      reconcile(list, shown, (a) => a.asset_id, () => "", assetCard);
    };
    fill(body,
      h("input", { class: "filter-input", type: "search", placeholder: "Filter generations by filename or engine…", "aria-label": "Filter generations", oninput: (e) => { genQuery = e.target.value; draw(); } }),
      list);
    watch("assets", draw);
    draw();
  },
};

export const appsWidget = {
  id: "apps", icon: "🎮", short: "Apps",
  title: () => "Apps & Games",
  badge: () => String(state.pages.length),
  mount(body) {
    appsBox = h("div", { class: "stage-apps" });
    runnerBox = h("div", { class: "stage-runner stack" });
    fill(body, appsBox, runnerBox);
    watch(["pages", "bots"], drawAppsList);
    on("stage.page", () => load("pages"));
    drawAppsList();
  },
};

export const auditWidget = {
  id: "audit", icon: "🧾", short: "Audit",
  title: () => "Audit Log",
  badge: () => String(state.audit.length || ""),
  mount(body) {
    const list = h("div", { class: "stack" });
    const draw = () => {
      const q = auditQuery.trim().toLowerCase();
      const shown = state.audit.filter((a) => !q || `${a.bot_id} ${a.action_kind} ${a.summary} ${a.decision}`.toLowerCase().includes(q));
      if (!shown.length) return fill(list, h("div", { class: "mono" }, q ? "Nothing matches." : "The audit log is empty."));
      reconcile(list, shown, (a) => a.id, () => "", (a) =>
        h("div", { class: "card" },
          h("div", { class: "card-row" }, h("strong", null, `${a.bot_id} · ${a.action_kind}`), h("span", { class: "pill pill-muted" }, a.decision)),
          h("div", { class: "mono" }, a.summary),
          h("div", { class: "mono" }, shortWhen(a.recorded_at))));
    };
    fill(body,
      h("input", { class: "filter-input", type: "search", placeholder: "Filter audit log…", "aria-label": "Filter audit log", oninput: (e) => { auditQuery = e.target.value; draw(); } }),
      list);
    watch("audit", draw);
    draw();
  },
};
