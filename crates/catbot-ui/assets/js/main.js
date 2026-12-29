// Puts the page together. The bricks do not know each other: they meet here, in the store, and
// through the `data-open-...` marks on buttons that this file listens for.
import { startTheme } from "./theme.js";
import { startTooltips } from "./tooltips.js";
import { state, set, watch, load, loadAll } from "./store.js";
import { connect, on } from "./events.js";
import { get, whenSignedOut } from "./api.js";
import { fill } from "./dom.js";
import { dialogOpen, toast, closeMenu, openMenu } from "./dialogs.js";
import { startMascots } from "./mascot_life.js";
import { registerWidget, startBoard, refreshHead, show, presets } from "./board.js";
import { botsWidget } from "./bots.js";
import { chiefWidget } from "./chief.js";
import { projectsWidget, openNewProject } from "./projects.js";
import { gpusWidget } from "./gpus.js";
import { inboxWidget, waiting } from "./inbox.js";
import { stageWidget, generationsWidget, appsWidget, auditWidget, stageLog, openPage, runStudio, halt } from "./stage.js";
import { pdfsWidget, openPdfInFence } from "./pdfs.js";
import { startDock, skydiveWidget, modelsWidget, remoteWidget } from "./dock.js";
import { modulesWidget } from "./modules.js";
import { startStudioMode } from "./studio_mode.js";
import { startMobile } from "./mobile.js";
import { startAsks } from "./asks.js";
import { startTurns } from "./turns.js";
import { openAsset } from "./assets_view.js";
import { askPairing } from "./pairing.js";
import { createBotChat } from "./chat/bot_chat.js";
import { createTeamChat } from "./chat/team_chat.js";
import { registerPanels, openPanel, closePanels, teamWidget, autoWidget } from "./panels/window.js";
import { enginesPanel } from "./panels/engines.js";
import { expansionsPanel } from "./panels/expansions.js";
import { usagePanel } from "./panels/usage.js";
import { localModelsPanel } from "./panels/local_models.js";
import { teamMapPanel } from "./panels/teammap.js";
import { tasksPanel } from "./panels/tasks.js";
import { handoffsPanel } from "./panels/handoffs.js";
import { chiefPanel } from "./panels/chief_settings.js";
import { schedulesPanel, laterPanel } from "./panels/schedules.js";
import { burstsPanel } from "./panels/bursts.js";
import { triggersPanel } from "./panels/triggers.js";
import { appsPanel } from "./panels/apps.js";
import { emailPanel } from "./panels/email.js";
import { skillsPanel } from "./panels/skills.js";
import { secretsPanel, computersPanel, picturesPanel, comfyPanel, blenderPanel } from "./panels/connections.js";
import { notesPanel } from "./panels/notes.js";
import { pagesPanel, voicePanel, looksPanel, devicesPanel, auditPanel, v1Panel, syncV1 } from "./panels/system.js";
import { sandboxPanel } from "./panels/sandbox.js";
import { recoveryPanel } from "./panels/recovery.js";
import { maybeStartFirstRunTour } from "./tour.js";

const $ = (id) => document.getElementById(id);

startTheme();
startTooltips();

// Play the GPU-accelerated Digital Borders opening sequence once on fresh app launch.
if (!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) {
  document.body.classList.add("app-booting");
  setTimeout(() => {
    document.body.classList.remove("app-booting");
    $("boot-stage")?.remove();
  }, 760);
} else {
  $("boot-stage")?.remove();
}
registerPanels(enginesPanel, usagePanel, localModelsPanel, teamMapPanel, tasksPanel, handoffsPanel, burstsPanel, chiefPanel, schedulesPanel, laterPanel, triggersPanel,
  appsPanel, emailPanel, skillsPanel, secretsPanel, computersPanel, picturesPanel, comfyPanel, blenderPanel, expansionsPanel, pagesPanel, notesPanel,
  voicePanel, looksPanel, sandboxPanel, recoveryPanel, devicesPanel, auditPanel, v1Panel);

// ---- The chat box holds a bot's chat or a team's.
const botChat = createBotChat({ runStudio });
const teamChat = createTeamChat();
const chatWidget = {
  id: "chat", icon: "◈", short: "Chat",
  title: () => (state.chatMode === "team" ? "Team Chat" : "Bot Chat"),
  badge: () => (state.chatMode === "team" ? `#${(state.activeChannelId ? state.channels.find((c) => c.id === state.activeChannelId) : state.teams.find((t) => t.team_id === state.activeTeamId))?.name || ""}` : state.activeBot ? `@${state.activeBot}` : ""),
  mount(body) {
    fill(body, botChat.root, teamChat.root);
    const draw = () => { botChat.root.hidden = state.chatMode === "team"; teamChat.root.hidden = state.chatMode !== "team"; };
    watch("chatMode", draw);
    draw();
  },
};

for (const w of [chiefWidget, botsWidget, projectsWidget, gpusWidget, inboxWidget, chatWidget, stageWidget, generationsWidget, appsWidget, pdfsWidget, auditWidget, skydiveWidget, modelsWidget, modulesWidget, remoteWidget, teamWidget, autoWidget]) registerWidget(w);
startBoard($("workspace-grid"));
startDock($("app-dockbar"));
startStudioMode($("mode-switch"));
startMobile();
watch(["bots", "teams"], () => refreshHead("bots"));
watch(["chatMode", "activeBot", "activeTeamId", "activeChannelId", "teams", "channels"], () => refreshHead("chat"));
watch("projectEntries", () => refreshHead("projects"));
watch("assets", () => { refreshHead("stage"); refreshHead("generations"); });
watch("pdfs", () => refreshHead("pdfs"));
watch("pages", () => refreshHead("apps"));
watch("audit", () => refreshHead("audit"));
watch("gpus", () => refreshHead("gpus"));
watch(["asks", "inbox"], () => { refreshHead("inbox"); document.title = waiting() ? `(${waiting()}) Catbot V2` : "Catbot V2"; });
watch("slots", () => refreshHead("models"));
watch("modules", () => refreshHead("modules"));
watch("devices", () => refreshHead("remote"));
watch("drive", () => { refreshHead("skydive"); document.body.classList.toggle("drive-active", Boolean(state.drive.hud?.active)); });

// ---- Buttons anywhere say what they open; nobody needs to know who opens it.
const showBot = (botId, threadId) => {
  closePanels();
  show("chat");
  if (threadId) botChat.openThread(botId, threadId); else botChat.showBot(botId);
  if (matchMedia("(pointer: fine)").matches) botChat.focus();
};
const showTeam = (teamId) => { closePanels(); show("chat"); teamChat.open(teamId); };
const showOldChat = (channelId) => { closePanels(); show("chat"); teamChat.openOld(channelId); };
document.addEventListener("click", (e) => {
  const el = e.target.closest?.("[data-select-bot],[data-open-team-chat],[data-open-old-chat],[data-open-thread],[data-open-stage-page],[data-open-asset],[data-open-settings]");
  if (!el) return;
  const d = el.dataset;
  if (d.selectBot) showBot(d.selectBot);
  else if (d.openTeamChat) showTeam(d.openTeamChat);
  else if (d.openOldChat) showOldChat(d.openOldChat);
  else if (d.openThread) showBot(d.botId || state.activeBot, d.openThread);
  else if (d.openStagePage) { closePanels(); openPage(d.openStagePage); } else if (d.openAsset) {
    const mime = String(d.assetMime || "").toLowerCase();
    const nm = String(d.assetName || "").toLowerCase();
    if (mime === "application/pdf" || nm.endsWith(".pdf")) openPdfInFence(d.openAsset);
    else openAsset(d.openAsset, d.assetName, d.assetMime);
  }
  else if (d.openSettings) openPanel(d.openSettings, { focusEngine: d.focusEngine });
});
document.addEventListener("catbot:open-bot", (e) => (typeof e.detail === "string" ? showBot(e.detail) : showBot(e.detail?.bot_id, e.detail?.thread_id)));
document.addEventListener("catbot:open-team", (e) => showTeam(e.detail));
document.addEventListener("catbot:open-old-chat", (e) => showOldChat(e.detail));
document.addEventListener("catbot:show-box", (e) => show(e.detail));
document.addEventListener("catbot:open-asset", (e) => openAsset(e.detail.assetId, e.detail.name, e.detail.mime));

if ($("btn-open-engines")) $("btn-open-engines").onclick = () => openPanel("ais");
$("btn-import-v1").onclick = (e) => syncV1(e.currentTarget);
$("btn-new-project").onclick = openNewProject;
$("btn-layout-menu").onclick = (e) => openMenu(e.currentTarget, [
  { label: "⚖ Equal columns", run: presets.equal },
  { label: "💬 Wide Chat", run: presets.chat },
  { label: "🎨 Wide Stage", run: presets.stage },
  null,
  { label: "↺ Reset board layout", run: presets.reset },
]);

// ---- Frameless desktop window controls (active only inside catbot-app Wry shell)
if (window.__CATBOT_DESKTOP_FRAMELESS__ && window.ipc?.postMessage) {
  const sendWin = (msg) => { try { window.ipc.postMessage(msg); } catch { /* ignore */ } };
  document.body.classList.add("desktop-frameless");
  const dragBar = document.querySelector(".chrome-primary");
  if (dragBar) {
    dragBar.addEventListener("pointerdown", (e) => {
      if (e.button !== 0 || e.detail >= 2) return;
      if (e.target.closest("button,a,input,select,textarea,.mode-switch")) return;
      sendWin("win:drag");
    });
    dragBar.addEventListener("dblclick", (e) => {
      if (e.target.closest("button,a,input,select,textarea,.mode-switch")) return;
      sendWin("win:maximize");
    });
  }
  if ($("btn-win-min")) $("btn-win-min").onclick = () => sendWin("win:minimize");
  if ($("btn-win-max")) $("btn-win-max").onclick = () => sendWin("win:maximize");
  if ($("btn-win-close")) $("btn-win-close").onclick = () => sendWin("win:close");
  for (const edge of document.querySelectorAll(".win-edge[data-resize]")) {
    edge.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      sendWin(`win:resize:${edge.dataset.resize}`);
    });
  }
}

// ---- Esc twice stops a driven desktop. It listens first, so nothing on the page can swallow it.
let lastEsc = -Infinity; // Not 0: the clock starts at 0 when the page opens.
window.addEventListener("keydown", (e) => {
  if (e.key !== "Escape" || e.repeat) return;
  if (e.timeStamp - lastEsc < 450) halt("Double-Esc Kill Switch");
  lastEsc = e.timeStamp;
}, true);
// Alt+1 to Alt+7 goes to a box; Ctrl+, opens the settings.
document.addEventListener("keydown", (e) => {
  if (e.ctrlKey && e.key === ",") { e.preventDefault(); return openPanel("ais"); }
  if (!e.altKey || e.ctrlKey || e.metaKey || dialogOpen()) return;
  const box = ["chief", "bots", "projects", "gpus", "inbox", "chat", "stage"][Number(e.key) - 1];
  if (!box) return;
  e.preventDefault();
  show(box);
  if (box === "chat") botChat.focus(); else document.querySelector(`.widget-box[data-widget="${box}"] .panel-body :is(input,button,select,[tabindex="0"])`)?.focus();
});

// ---- The feed
const feedPill = $("sse-pill");
on("feed", (now) => {
  feedPill.textContent = now === "live" ? "SSE live" : "Reconnecting…";
  feedPill.className = `pill ${now === "live" ? "pill-ok" : "pill-warn"}`;
});
watch("health", () => {
  if (!state.health) return;
  $("health-pill").textContent = `v${state.health.version} · ${state.health.bricks} bricks · ${state.health.sqlRevisions} SQL blocks`;
  $("health-pill").className = "pill pill-ok";
});
// Catbot may have been updated while this page was open: its files then belong together no more.
const mine = document.querySelector('meta[name="catbot-ui"]').content;
on("back", async () => {
  loadAll();
  try { if ((await get("/assets/version.json")).version !== mine) toast("Catbot was updated.", "error", { label: "Load the new page", run: () => location.reload() }); } catch { /* an older app */ }
});
on("chat.tool", (e) => stageLog("log", `[tool] ${e.bot_id} -> ${e.tool}: ${e.preview || ""}`));
on("assets.changed", () => load("assets", "pdfs"));
on("expansions.changed", () => load("modules", "workspaces", "localModels"));

startAsks();
whenSignedOut(askPairing);
if (new URLSearchParams(location.search).get("pair")) askPairing();
startMascots();
addEventListener("resize", closeMenu);

// Suppress WebKitGTK's default browser context menu (Back/Forward/Reload/Inspect Element) on
// non-editable background surfaces while keeping Copy/Paste in inputs & text selections and
// letting Catbot's own custom right-click menus handle their targets.
document.addEventListener("contextmenu", (e) => {
  if (e.defaultPrevented) return;
  const t = e.target;
  const editable = t?.closest?.("input, textarea, [contenteditable='true'], [contenteditable='']");
  const hasSelection = Boolean(window.getSelection?.()?.toString().trim());
  if (!editable && !hasSelection) e.preventDefault();
});

await load("bots");
if (!dialogOpen()) maybeStartFirstRunTour(state.bots.length);
get("/rpc/v1/crashes").then((r) => {
  if (r?.crashes?.length) toast(`${r.crashes.length} crash report${r.crashes.length === 1 ? "" : "s"} found from an earlier run.`, "error", { label: "Inspect", run: () => openPanel("recovery") });
}).catch(() => {});
const first = state.bots.find((b) => b.bot_id === state.activeBot) || state.bots[0];
connect();
startTurns();
if (first) { set({ activeBot: first.bot_id }); botChat.showBot(first.bot_id); }
loadAll();
