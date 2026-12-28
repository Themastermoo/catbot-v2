// The words of one chat: saved messages, the turn now running, and what can be done with each.
import { h, fill, reconcile, icon } from "../dom.js";
import { state, botById, botOr, watch } from "../store.js";
import { get, post, id } from "../api.js";
import { onWords, runningIn, stopTurn, steerTurn, turnById } from "../turns.js";
import { botMark } from "../mascots.js";
import { attempt, openMenu, toast } from "../dialogs.js";
import { clock, dayLabel, elapsed, tokens, bytes } from "../words.js";
import { showMarkdown, copyText, assetPicture } from "./markdown.js";
import { showSteps, savedSteps } from "./steps.js";

const REACTIONS = ["👍", "❤️", "😂", "🎉", "👀", "🤔", "👎"];
const V1_TOOL_LINE = /^(Bash|Read|Write|Edit|MultiEdit|Grep|Glob|LS|WebFetch|WebSearch|NotebookEdit|TodoWrite|Agent|Task|Skill|AskUserQuestion|ToolSearch|mcp__[A-Za-z0-9_]+)\s+(.+)$/s;

/** Parses a V1-imported tool-step bubble so it can fold into a single collapsible steps bar. */
function parseImportedStep(m) {
  if (m.role !== "assistant" || m.slot_id !== "v1-import" || m.attachments?.length || m.tool_trace?.length) return null;
  const text = (m.content || "").trim();
  if (!text || text.includes("\n\n")) return null;
  const hit = V1_TOOL_LINE.exec(text);
  if (!hit) return null;
  return { tool: hit[1], summary: hit[2].trim(), ok: true, output_preview: "" };
}

/** Collapses runs of V1-imported tool bubbles into the reply's `tool_trace` (or one folded steps row). */
function foldImportedSteps(list) {
  const out = [];
  let buf = [];
  let firstStepMsg = null;
  const flushStandalone = () => {
    if (!buf.length) return;
    out.push({
      ...firstStepMsg,
      key: `steps-${firstStepMsg.id}`,
      content: "",
      tool_trace: buf,
      stepsOnly: true,
    });
    buf = [];
    firstStepMsg = null;
  };
  for (const m of list) {
    const step = parseImportedStep(m);
    if (step) {
      if (!firstStepMsg) firstStepMsg = m;
      buf.push(step);
      continue;
    }
    if (buf.length && m.role === "assistant" && m.sender === firstStepMsg.sender) {
      out.push({ ...m, tool_trace: [...buf, ...(m.tool_trace || [])] });
      buf = [];
      firstStepMsg = null;
      continue;
    }
    flushStandalone();
    out.push(m);
  }
  flushStandalone();
  return out;
}

export function fileChip(file) {
  const assetId = file.asset_id;
  if ((file.mime || "").startsWith("image/") && file.mime !== "image/svg+xml") return assetPicture(assetId, file.name);
  return h("button", { class: "file-chip", data: { openAsset: assetId, assetName: file.name || "File", assetMime: file.mime || "" } }, icon("M14 3H6v18h12V7zM14 3v4h4", 13), h("span", null, file.name || "File"), h("span", { class: "mono" }, bytes(file.bytes)));
}

/** `{ openThread(botId, threadId), speak(text), giveBack(text) }` come from the chat box. */
export function createMessages(stream, actions) {
  let threadId = null;
  let messages = [];
  let loading = 0;
  let problem = null; // why the last turn ended badly, until the next one starts
  const list = h("div", { class: "msg-list" });
  const live = h("div", { class: "msg msg-bot live", hidden: true });
  const note = h("div", { class: "msg-note", role: "status" });
  const down = h("button", { class: "btn btn-sm to-end", hidden: true, onclick: () => toEnd(true) }, "↓ New words");
  const scroll = h("div", { class: "chat-scroll", tabindex: "0", role: "log", "aria-label": "Messages" }, list, live, note);
  stream.append(scroll, down);

  // ---- Scrolling: stay at the end while the person is there; else leave them where they read.
  let follow = true;
  scroll.addEventListener("scroll", () => {
    follow = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 48;
    if (follow) down.hidden = true;
  }, { passive: true });
  const toEnd = (force) => {
    if (force) follow = true;
    if (follow) { scroll.scrollTop = scroll.scrollHeight; down.hidden = true; } else down.hidden = false;
  };
  new ResizeObserver(() => { if (follow) scroll.scrollTop = scroll.scrollHeight; }).observe(scroll);
  // A picture that arrives late makes the page longer.
  scroll.addEventListener("load", () => { if (follow) toEnd(); }, true);

  // ---- Rows
  /** A line nobody said: a hand-off, a picture that is done. No AI reads it. */
  function noteRow(m) {
    const words = h("span", { class: "md", dir: "auto" });
    showMarkdown(words, m.content || "");
    const chat = m.detail?.thread_id && m.detail?.bot_id && m.detail.thread_id !== threadId ? m.detail : null;
    return h("div", { class: "msg-line", data: { messageId: m.id } }, words,
      chat ? h("button", { class: "btn btn-sm", onclick: () => actions.openThread(chat.bot_id, chat.thread_id) }, "Open that chat") : null,
      m.attachments?.length ? h("div", { class: "msg-files" }, m.attachments.map(fileChip)) : null);
  }

  function row(m) {
    if (m.role === "note") return noteRow(m);
    if (m.stepsOnly) {
      const steps = h("div");
      showSteps(steps, savedSteps(m.tool_trace));
      return h("div", { class: "msg-line", data: { messageId: m.id } }, steps);
    }
    const mine = m.role === "user";
    const senderId = String(m.sender || "").replace(/^@/, "");
    const bot = mine ? null : botById(senderId) || botOr(state.activeBot);
    const waiting = mine && m.turn_id && turnById(m.turn_id)?.state === "queued";
    const words = m.content || "";
    const body = h("div", { class: mine ? "msg-words plain" : "msg-words md", dir: "auto" });
    if (mine) body.textContent = words; else showMarkdown(body, words);
    const steps = h("div");
    showSteps(steps, savedSteps(m.tool_trace));
    const usage = m.usage && (m.usage.prompt_tokens || m.usage.completion_tokens) ? `${tokens(m.usage.prompt_tokens)} in / ${tokens(m.usage.completion_tokens)} out` : "";
    const el = h("div", { class: `msg ${mine ? "msg-user" : "msg-bot"} ${m.pending ? "pending" : ""} ${m.failed ? "failed" : ""}`, data: { messageId: m.id, catFollow: !mine } },
      h("div", { class: "msg-meta" },
        bot ? botMark(bot, 22) : null,
        h("strong", null, mine ? (m.sender === "Catbot" ? "Catbot" : "You") : bot?.name || m.sender || "Bot"),
        m.slot_id ? h("span", { class: "mono" }, m.slot_id) : null,
        usage ? h("span", { class: "mono", title: "Tokens this turn used" }, usage) : null,
        h("span", { class: "mono msg-time" }, clock(m.created_at)),
        m.pending ? null : tools(m, words)),
      steps, m.notices?.length ? h("div", null, m.notices.map((n) => h("div", { class: "notice-line" }, n))) : null, body,
      m.attachments?.length ? h("div", { class: "msg-files" }, m.attachments.map(fileChip)) : null,
      mine ? null : pageButtons(m),
      m.reactions?.length ? h("div", { class: "reactions" }, m.reactions.map((r) => h("button", { class: "reaction", "aria-label": `Take back ${r}`, onclick: () => react(m, r) }, r))) : null,
      waiting ? heldLine(m) : null);
    return el;
  }

  function tools(m, words) {
    const menu = (e) => {
      const button = e.currentTarget;
      openMenu(button, [
        { label: "Copy", run: async () => toast((await copyText(words)) ? "Copied." : "Could not copy.") },
        { label: "Branch a new chat from here", run: () => branch(m) },
        { label: "React…", run: () => openMenu(button, REACTIONS.map((r) => ({ label: r, checked: m.reactions?.includes(r), run: () => react(m, r) }))) },
      ]);
    };
    return h("span", { class: "msg-tools" },
      m.role === "user" ? null : h("button", { class: "icon-btn", title: "Read aloud", "aria-label": "Read aloud", onclick: () => actions.speak(words) }, "🔊"),
      h("button", { class: "icon-btn", title: "More", "aria-label": "More for this message", "aria-haspopup": "menu", onclick: menu }, "⋯"));
  }

  /** Published pages the reply speaks of, to open on the Stage. */
  function pageButtons(m) {
    const said = `${m.content || ""} ${(m.tool_trace || []).map((t) => t.output_preview || "").join(" ")}`;
    const pages = state.pages.filter((p) => said.includes(`/pages/${p.slug}`) || said.includes(`"${p.slug}"`));
    return pages.length ? h("div", { class: "msg-pages" }, pages.map((p) => h("button", { class: "btn btn-sm btn-accent", data: { openStagePage: p.slug } }, `▶ Open "${p.title}" in Stage`))) : null;
  }

  // A message sent while the bot works waits for its turn to end; or it goes into the turn now.
  function heldLine(m) {
    const takeBack = async (then) => {
      await stopTurn(m.turn_id);
      messages = messages.filter((x) => x.turn_id !== m.turn_id);
      draw();
      return then?.();
    };
    return h("div", { class: "held" }, h("span", { class: "mono" }, "Waits until the bot is done"),
      runningIn(threadId) && !m.attachments?.length ? h("button", { class: "btn btn-sm", title: "Put these words into the turn that runs now", onclick: (e) => attempt(() => takeBack(() => {
        const now = runningIn(threadId);
        if (!now) return actions.send(m.content);
        return steerTurn(now.turn_id, m.content).then((r) => { toast(r.steered ? "The bot has your words." : "This AI cannot be steered, so your words wait."); reload(); });
      }), { button: e.currentTarget, failed: "Could not steer" }) }, "Steer now") : null,
      h("button", { class: "btn btn-sm", onclick: (e) => attempt(() => takeBack(() => { actions.giveBack(m.content); reload(); }), { button: e.currentTarget, failed: "Could not take it back" }) }, "Take back"));
  }

  const react = (m, emoji) => attempt(async () => {
    const r = await post(`/rpc/v1/messages/${id(m.id)}/react`, { emoji });
    // A reload may have put a newer copy of this message in the list since its row was made.
    const now = messages.find((x) => x.id === m.id);
    if (now) now.reactions = r.message?.reactions || r.reactions || [];
    draw();
  }, { failed: "Could not react" });

  const branch = (m) => attempt(async () => {
    const { thread } = await post(`/rpc/v1/threads/${id(threadId)}/branch`, { message_id: m.id });
    actions.openThread(thread.bot_id, thread.thread_id);
  }, { failed: "Could not branch" });

  // ---- Drawing
  function draw() {
    let day = "";
    const items = [];
    for (const m of foldImportedSteps(messages)) {
      const label = dayLabel(m.created_at);
      if (label && label !== day) items.push({ day: label });
      day = label || day;
      items.push(m);
    }
    const names = (m) => (m.role === "user" ? "" : JSON.stringify([botById(String(m.sender || "").replace(/^@/, "")) || botOr(state.activeBot)].map((b) => [b.name, b.color, b.mark, b.picture])));
    reconcile(list, items, (m) => (m.day ? `day-${m.day}` : m.key || `m-${m.id}`),
      (m) => (m.day ? m.day : [m.id, m.pending, m.failed, m.content?.length, m.reactions, m.attachments?.length, m.tool_trace?.length, m.notices?.length, m.turn_id && turnById(m.turn_id)?.state === "queued", names(m), m.role === "user" ? 0 : state.pages.length].join("|")),
      (m) => (m.day ? h("div", { class: "day-line", role: "separator" }, m.day) : row(m)));
    drawNote();
  }

  function drawNote() {
    const last = messages.at(-1);
    const busy = runningIn(threadId);
    if (busy) problem = null;
    if (problem) {
      const said = messages.findLast((m) => m.role === "user");
      fill(note, h("div", { class: "problem", role: "alert" }, problem, " ", last?.stopped_early || said ? h("button", { class: "btn btn-sm", onclick: (ev) => attempt(() => (last?.stopped_early ? actions.goOn() : actions.sendAgain(said.content, said.attachments || [])), { button: ev.currentTarget, failed: "Could not try again" }) }, "Try again") : null));
    } else if (!messages.length && !busy) {
      fill(note, loading ? "Loading…" : h("div", { class: "mono empty-chat" }, `This chat with ${botOr(state.activeBot).name} is empty. Write a message. Type / for commands and @ to name a bot.`));
    } else if (last?.stopped_early && !busy) {
      fill(note, h("div", { class: "held" }, h("span", { class: "mono" }, "This turn stopped before it was done."), h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(() => actions.goOn(), { button: e.currentTarget, failed: "Could not continue" }) }, "Continue")));
    } else fill(note);
  }

  // ---- The turn now running: made once, then only its words change.
  let shown = null;
  const parts = {};
  let timer = 0;
  let due = 0;
  function drawLive() {
    due = 0;
    const turn = runningIn(threadId);
    if (!turn) {
      shown = null;
      clearInterval(timer);
      timer = 0;
      live.hidden = true;
      fill(live);
      return;
    }
    if (shown !== turn.turn_id) {
      shown = turn.turn_id;
      const bot = botOr(turn.bot_id);
      Object.assign(parts, { status: h("span", { class: "live-status" }), think: h("details", { class: "thinking", hidden: true }, h("summary", null, "Thinking"), h("div", { class: "plain" })), steps: h("div"), notices: h("div"), words: h("div", { class: "msg-words md", dir: "auto" }) });
      fill(live, h("div", { class: "msg-meta" }, botMark(bot, 22, "working"), h("strong", null, bot.name), parts.status), parts.think, parts.steps, parts.notices, parts.words);
      live.hidden = false;
      if (!timer) timer = setInterval(tick, 1000);
    }
    parts.think.hidden = !turn.thinking;
    if (parts.think.lastChild.textContent.length !== turn.thinking.length) parts.think.lastChild.textContent = turn.thinking;
    showSteps(parts.steps, turn.tools, true);
    fill(parts.notices, turn.notices.map((n) => h("div", { class: "notice-line" }, n)));
    showMarkdown(parts.words, turn.text);
    tick();
    toEnd();
  }
  function tick() {
    const turn = runningIn(threadId);
    if (!turn) return;
    const asks = state.asks.some((a) => a.turn_id === turn.turn_id);
    parts.status.textContent = `${asks ? "Waits for your answer" : turn.tools.some((t) => t.state === "running") ? "Working" : turn.text ? "Writing" : "Thinking"} · ${elapsed(Date.now() - new Date(turn.started_at))}`;
  }
  onWords((turn) => { if (turn.thread_id === threadId && !due) due = setTimeout(drawLive, 40); });
  watch(["turns", "asks"], () => { drawLive(); draw(); });
  watch(["bots", "pages"], draw);

  // ---- Loading
  async function reload() {
    const want = threadId;
    if (!want) return;
    const run = ++loading;
    try {
      const { messages: got = [] } = await get(`/rpc/v1/threads/${id(want)}/messages`);
      if (want !== threadId || run !== loading) return;
      // Words still on their way to the server stay.
      const pending = messages.filter((m) => m.pending && !got.some((g) => g.turn_id && g.turn_id === m.turn_id));
      loading = 0;
      messages = [...got, ...pending];
      draw();
      toEnd();
    } catch (e) {
      if (want !== threadId) return;
      loading = 0;
      fill(note, h("div", { class: "problem", role: "alert" }, `This chat did not load: ${e.message} `, h("button", { class: "btn btn-sm", onclick: reload }, "Try again")));
    }
  }

  return {
    /** Shows another chat. */
    open(next) {
      if (next === threadId) return;
      threadId = next;
      messages = [];
      problem = null;
      shown = null;
      follow = true;
      fill(live);
      draw();
      drawLive();
      reload();
    },
    reload,
    get threadId() { return threadId; },
    /** Shows words at once. Answers a handle to settle them with. */
    addPending(content, attachments) {
      const m = { key: `p-${crypto.randomUUID?.() || Math.random()}`, id: "new", role: "user", sender: "You", content, attachments, reactions: [], created_at: new Date().toISOString(), pending: true };
      messages.push(m);
      draw();
      toEnd(true);
      return {
        saved(message, turnId) {
          Object.assign(m, message || {}, { pending: false, turn_id: message?.turn_id || turnId });
          // A reload may have brought the saved copy already.
          messages = messages.filter((x) => x === m || x.id !== m.id);
          draw();
        },
        remove() { messages = messages.filter((x) => x !== m); draw(); },
      };
    },
    finished(e) {
      if (e.thread_id !== threadId) return;
      problem = e.error || null;
      if (e.message && !messages.some((m) => m.id === e.message.id)) messages.push(e.message);
      draw();
      drawLive();
      if (!e.message) reload();
      toEnd();
    },
  };
}
