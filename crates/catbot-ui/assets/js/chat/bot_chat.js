// The chat with one bot: its heading, its chats, the words, the questions and the message box.
import { h, fill, options, soon } from "../dom.js";
import { state, set, watch, botOr, engineById, load } from "../store.js";
import { get, post, id } from "../api.js";
import { on } from "../events.js";
import { onFinished, runningIn, stopTurn, expect } from "../turns.js";
import { botMark } from "../mascots.js";
import { mountAsks } from "../asks.js";
import { attempt, openMenu, toast } from "../dialogs.js";
import { speak, stopSpeaking, autoSpeak, setAutoSpeak } from "../voice.js";
import { saveBot, APPROVALS } from "../bot_store.js";
import { openModelMenu } from "../panels/model_menu.js";
import { chooseDrawer } from "../panels/connections.js";
import { showBotSettings } from "../panels/bot_settings.js";
import { createMessages } from "./messages.js";
import { createComposer } from "./composer.js";
import { createThreadList } from "./threads.js";
import { createLater } from "./later.js";
import { createGauge, openContext } from "./context.js";
import { openChanges } from "./changes.js";

const LAST = "catbot_v2_last_chat";
let last = {};
try { last = JSON.parse(localStorage.getItem(LAST)) || {}; } catch { /* none */ }

const COMMANDS = [
  ["/context", "How full this chat is"], ["/compact", "Shorten this chat for the AI"], ["/image", "Draw a picture of what follows"],
  ["/studio", "Concept art with Studio V2"], ["/delegate", "Give work to another bot: /delegate @bot what to do"], ["/new", "Start a new chat"], ["/stop", "Stop the bot"],
];

export function createBotChat({ runStudio }) {
  // ---- Heading
  const avatar = h("span");
  const name = h("strong", { class: "chat-name" });
  const team = h("span", { class: "pill pill-muted" });
  const model = h("button", { class: "pill pill-button", "aria-haspopup": "menu", title: "This bot's AI and model", onclick: () => openModelMenu(model, state.activeBot) });
  const approval = h("button", { class: "pill pill-button pill-muted", "aria-haspopup": "menu", title: "When this bot asks you first", onclick: () => openMenu(approval, APPROVALS.map(([mode, label, hint]) => ({ label: h("span", null, label, h("small", null, hint)), checked: (botOr(state.activeBot).approval_mode || "default") === mode, run: () => attempt(() => saveBot(state.activeBot, { approval_mode: mode }), { failed: "Not changed" }) }))) });
  const botSelect = h("select", { id: "bot-select", "aria-label": "Bot", onchange: () => showBot(botSelect.value) });
  const threadSelect = h("select", { id: "thread-select", class: "thread-select", "aria-label": "Chat", title: "Switch to another chat", onchange: () => openThread(state.activeBot, threadSelect.value) });
  const banner = h("div", { class: "chat-bot-banner", data: { catFollow: true } }, avatar,
    h("div", { class: "chat-banner-main" },
      h("div", { class: "chat-banner-row" }, name, team, model, approval),
      h("div", { class: "chat-banner-row" }, botSelect, threadSelect, h("button", { class: "btn btn-sm", title: "Edit this bot's AI, approval level, folders, team, picture and instructions", onclick: () => showBotSettings(state.activeBot) }, "✎ Edit Bot & AI"))));

  const threads = createThreadList({ open: openThread, reload: reloadThreads, create: () => newThread() });
  const voice = h("button", { class: "btn btn-sm", title: "Read each reply aloud", onclick: () => { setAutoSpeak(!autoSpeak); voiceFace(); } });
  const voiceFace = () => { voice.textContent = autoSpeak ? "🔊 Auto" : "🔇 Voice"; voice.classList.toggle("btn-accent", autoSpeak); voice.setAttribute("aria-pressed", String(autoSpeak)); };
  voiceFace();
  const gauge = createGauge({ threadId: () => state.activeThreadId, onCompacted: () => gauge.refresh() });
  const toolbar = h("div", { class: "card-row chat-toolbar" },
    h("div", { class: "chat-banner-row" },
      h("button", { class: "btn btn-sm", title: "All chats with this bot", onclick: threads.toggle }, "☰ Chats"), voice,
      h("button", { class: "btn btn-sm btn-danger", title: "Stop the voice", "aria-label": "Stop the voice", onclick: stopSpeaking }, "■"),
      h("button", { class: "btn btn-sm", title: "Start a new chat", onclick: () => newThread() }, "+ Thread"),
      h("button", { class: "btn btn-sm", title: "What the turns changed, and undo", onclick: () => state.activeThreadId && openChanges(state.activeThreadId) }, "↶ Undo")),
    gauge.button);

  // ---- Not signed in, no key, not installed
  const warn = h("div", { hidden: true });

  // ---- Words, questions, box
  const stream = h("div", { id: "chat-stream", class: "chat-stream" });
  const messages = createMessages(stream, {
    openThread, speak: (words) => speak(words), giveBack: (words) => composer.giveBack(words), send: (words) => sendTurn(words, []),
    sendAgain: (words, files) => sendTurn(words, files),
    goOn: async () => { expect(await post(`/rpc/v1/threads/${id(state.activeThreadId)}/continue`), state.activeBot); },
  });
  const asks = h("div", { class: "asks" });
  const drawAsks = mountAsks(asks, (a) => a.thread_id === state.activeThreadId || (!a.thread_id && a.bot_id === state.activeBot), "chat");
  const later = createLater({ target: () => ({ bot_id: state.activeBot, thread_id: state.activeThreadId }), take: () => composer.text, clear: () => composer.clear() });
  const root = h("div", { class: "chat-view" });
  const composer = createComposer({
    label: "Message", send: submit, dropZone: root, extras: [later.button],
    stop: () => { const turn = runningIn(state.activeThreadId); if (turn) attempt(() => stopTurn(turn.turn_id), { failed: "Could not stop it" }); },
    sources: (kind) => (kind === "/" ? COMMANDS.map(([insert, hint]) => ({ insert, label: "", hint })) : state.bots.map((b) => ({ insert: `@${b.bot_id}`, label: b.name, hint: b.title || b.name, icon: () => botMark(b, 20) }))),
  });
  fill(root, banner, toolbar, warn, threads.box, stream, asks, later.line, composer.form);

  // ---- Which chat
  let opening = 0;
  async function showBot(botId, threadId) {
    if (!botId) return;
    const mine = ++opening;
    const same = botId === state.activeBot;
    localStorage.setItem("catbot_v2_bot", botId);
    set({ chatMode: "bot", activeBot: botId, ...(same ? {} : { threads: [], activeThreadId: null }) });
    try {
      const { threads: list = [] } = await get(`/rpc/v1/bots/${id(botId)}/threads`);
      if (mine !== opening) return;
      const has = (t) => list.some((x) => x.thread_id === t) && t;
      const first = list.filter((t) => !t.archived);
      show(list, threadId || (same && has(state.activeThreadId)) || has(last[botId]) || (first.find((t) => t.main) || first[0] || list[0])?.thread_id || null);
    } catch (e) {
      if (mine === opening) toast(`The chats did not load: ${e.message}`, "error", { label: "Try again", run: () => showBot(botId, threadId) });
    }
  }
  function show(list, threadId) {
    set({ threads: list, activeThreadId: threadId });
    if (threadId) { last[state.activeBot] = threadId; localStorage.setItem(LAST, JSON.stringify(last)); }
    composer.open(threadId, list.find((t) => t.thread_id === threadId)?.draft);
    messages.open(threadId);
    drawAsks();
    drawHead();
    gauge.refresh();
    later.refresh();
  }
  function openThread(botId, threadId) {
    if (botId === state.activeBot && state.threads.some((t) => t.thread_id === threadId)) { opening++; set({ chatMode: "bot" }); show(state.threads, threadId); } else showBot(botId, threadId);
  }
  async function reloadThreads(maybeGone) {
    const botId = state.activeBot;
    if (!botId) return;
    const { threads: list = [] } = await get(`/rpc/v1/bots/${id(botId)}/threads`);
    if (botId !== state.activeBot) return;
    if (maybeGone && !list.some((t) => t.thread_id === state.activeThreadId)) showBot(botId); else set({ threads: list });
  }
  const newThread = () => attempt(async () => {
    const { thread } = await post(`/rpc/v1/bots/${id(state.activeBot)}/threads`, { title: "New chat" });
    set({ threads: [thread, ...state.threads] });
    openThread(state.activeBot, thread.thread_id);
    composer.focus();
  }, { failed: "Could not start a chat" });

  // ---- Sending
  async function submit(text, files) {
    const [, command, rest = ""] = /^(\/[a-z]+)(?:\s+([\s\S]*))?$/i.exec(text) || [];
    const what = command?.toLowerCase();
    if (what === "/context" || what === "/compact") return void openContext(state.activeThreadId, gauge.refresh, what === "/compact");
    if (what === "/new") return void newThread();
    if (what === "/stop") { const turn = runningIn(state.activeThreadId); if (turn) await stopTurn(turn.turn_id); return; }
    if (what === "/image" && rest) {
      const at = { bot_id: state.activeBot, thread_id: state.activeThreadId };
      const drawer = await chooseDrawer();
      if (drawer === null) throw new Error("nobody was chosen to draw it");
      await post("/rpc/v1/pictures", { ...at, prompt: rest, ...(drawer ? { drawer } : {}) });
      toast("The picture is on its way. It comes to this chat and the Stage.");
      return;
    }
    if (what === "/studio" && rest) return runStudio(rest, "cinematic concept art, rich lighting", 1);
    if (what === "/delegate" && rest) {
      const m = /^@([\w.-]+)\s+([\s\S]+)$/.exec(rest);
      const to = m ? state.bots.find((b) => b.bot_id.toLowerCase() === m[1].toLowerCase()) : null;
      if (!to) throw new Error("name the bot first, like /delegate @palette draw a cat");
      await post("/rpc/v1/team/dispatch", { kind: "delegate", task_id: crypto.randomUUID(), from_bot: state.activeBot, to_bot: to.bot_id, goal: m[2], context_slice: { source: "chat", thread_id: state.activeThreadId }, max_steps: null });
      toast(`${to.name} has the work.`);
      return load("handoffs", "inbox");
    }
    await sendTurn(text, files);
  }
  async function sendTurn(text, files) {
    const botId = state.activeBot;
    const threadId = state.activeThreadId;
    const line = messages.addPending(text, files);
    try {
      const answer = await post("/rpc/v1/turns", { bot_id: botId, thread_id: threadId, text, attachments: files.map((f) => f.asset_id) });
      line.saved(answer.message, answer.turn_id);
      expect(answer, botId);
      if (!threadId && answer.thread_id && state.activeBot === botId) showBot(botId, answer.thread_id);
    } catch (e) {
      line.remove();
      throw e.missing ? new Error("this copy of Catbot cannot start a turn yet") : e;
    }
  }

  // ---- What changes the heading
  function drawHead() {
    const bot = botOr(state.activeBot);
    const engine = engineById(bot.engine_id || "ollama");
    const ready = !engine || engine.ready;
    const mood = state.asks.some((a) => a.thread_id === state.activeThreadId) ? "waiting" : runningIn(state.activeThreadId) ? "working" : "idle";
    const sig = JSON.stringify([bot, mood, state.justRepliedBot === bot.bot_id]);
    if (avatar.__sig !== sig) { avatar.__sig = sig; fill(avatar, botMark(bot, 36, mood, state.justRepliedBot === bot.bot_id)); }
    name.textContent = bot.name || bot.bot_id;
    const inTeam = state.teams.find((t) => t.team_id === bot.team_id);
    team.hidden = !inTeam;
    team.textContent = inTeam ? `#${inTeam.name}` : "";
    model.textContent = `${engine?.name || bot.engine_id || "ollama"}${bot.model ? ` · ${bot.model}` : ""}${bot.effort ? ` (${bot.effort})` : ""}`;
    model.classList.toggle("pill-ok", ready);
    approval.textContent = APPROVALS.find(([mode]) => mode === (bot.approval_mode || "default"))?.[1] || bot.approval_mode;
    const sameList = JSON.stringify([state.bots.map((b) => [b.bot_id, b.name]), state.activeBot]);
    if (botSelect.__sig !== sameList) { botSelect.__sig = sameList; fill(botSelect, options(state.bots.map((b) => [b.bot_id, `@${b.bot_id} — ${b.name}`]), state.activeBot)); }
    const shown = state.threads.filter((t) => !t.archived || t.thread_id === state.activeThreadId);
    const sameThreads = JSON.stringify([shown.map((t) => [t.thread_id, t.title, t.main]), state.activeThreadId]);
    if (threadSelect.__sig !== sameThreads) { threadSelect.__sig = sameThreads; fill(threadSelect, options(shown.map((t) => [t.thread_id, `${t.main ? "★ " : ""}${t.title || "Chat"}`]), state.activeThreadId)); }
    warn.hidden = ready;
    const note = ready ? "" : `${engine.name}: ${engine.status_note}`;
    if (warn.__sig !== note) { warn.__sig = note; fill(warn, ready ? null : h("div", { class: "approval-bar" }, h("div", null, h("strong", null, `${engine.name} is not ready: `), engine.status_note), h("button", { class: "btn btn-sm btn-accent", data: { openSettings: "ais", focusEngine: engine.id } }, engine.group === "api" ? "Set key" : engine.installed ? "Sign in" : "Install"))); }
    composer.setBusy(Boolean(runningIn(state.activeThreadId)));
    composer.setPlaceholder(runningIn(state.activeThreadId) ? `${bot.name} is working. A message waits its turn.` : `Message @${bot.bot_id}, or type / for commands`);
  }
  watch(["bots", "teams", "engines", "threads", "activeThreadId", "activeBot", "turns", "asks", "justRepliedBot"], drawHead);

  onFinished((e) => {
    if (e.thread_id !== state.activeThreadId) return;
    messages.finished(e);
    gauge.refresh();
    if (autoSpeak && e.ok && e.message?.content && state.chatMode === "bot") speak(e.message.content, e.bot_id);
  });
  // It comes for every change, a kept draft too, so several make one look.
  const lookAgain = soon(() => {
    reloadThreads(true).catch(() => {});
    messages.reload();
  }, 250);
  on("thread.changed", (e) => { if (e.bot_id === state.activeBot) lookAgain(); });
  on("thread.compacted", (e) => { if (e.thread_id === state.activeThreadId) gauge.refresh(); });
  on("joined", () => messages.reload());
  on("back", () => { messages.reload(); reloadThreads(true).catch(() => {}); });

  return { root, showBot, openThread, focus: composer.focus };
}
