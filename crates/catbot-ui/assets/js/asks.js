// Questions to the person: what would run, in full, and the answers. The same card shows in the
// chat it came from and in the Inbox. Nothing here answers for the person.
import { h, fill, reconcile } from "./dom.js";
import { state, set, watch, botOr } from "./store.js";
import { get, post, id } from "./api.js";
import { on } from "./events.js";
import { botMark } from "./mascots.js";

const KINDS = {
  "shell.run": "run a command", "shell.exec": "run a command", "team.change": "change the team", "computer.help": "have your help on its computer", "skills.batch_install": "add skills", "studio.render": "draw with Studio", "fs.write": "change a file", "fs.delete": "delete a file", "fs.read": "read a file", "web.fetch": "fetch a web page",
  "email.send": "send an email", "page.publish": "publish a page", "os.script": "run a script on this computer", "os.launch": "open something on this computer",
};
// Some kinds carry what they are about after a ":", and "!" when no rule may answer them; a step
// can need several, joined by " + ".
const known = (kind) => {
  const plain = kind.replace(/!$/, "");
  if (KINDS[plain]) return KINDS[plain];
  if (/^command\b/.test(plain)) return "run a command";
  if (plain.startsWith("email.send:")) return KINDS["email.send"];
  if (plain.startsWith("picture.make")) return "make a picture";
  if (plain.startsWith("app.call:")) return `use ${plain.slice(9).replace(/^composio:/, "").replace(/[._:]+/g, " ")}`;
  if (plain.startsWith("blender.")) return `work in Blender (${plain.slice(8).replace(/_/g, " ")})`;
  return "";
};
export const kindWords = (kind) => [...new Set(String(kind || "").split(" + ").map(known))].filter(Boolean).join(" and ") || String(kind || "").replace(/^mcp[.:_]+/, "").replace(/[._:]+/g, " ") || "take a step";

// Answered cards go away and the next one moves up. A second click of a double click must not land
// on it, so buttons rest for a moment after the list changes.
const REST = 450;
let restUntil = 0;
const answering = new Map(); // ask_id -> problem words, "" while on its way

// A bot waits for its answer, so no question may be missed: the list is read when the feed opens,
// after a gap, and now and then while a bot works, for one lost on the way.
const LOOK_AGAIN = 10000;
let reading = null; // what opened and closed while the list was on its way
async function refresh() {
  if (reading) return;
  const news = (reading = { opened: [], closed: new Set() });
  try {
    const { asks = [] } = await get("/rpc/v1/asks");
    const ids = new Set(asks.map((a) => a.ask_id));
    const now = [...asks, ...news.opened.filter((a) => !ids.has(a.ask_id))].filter((a) => !news.closed.has(a.ask_id));
    if (now.map((a) => a.ask_id).join() === state.asks.map((a) => a.ask_id).join()) return;
    restUntil = performance.now() + REST;
    set({ asks: now });
  } catch (e) {
    if (!e.missing) console.warn(`Questions: ${e.message}`);
  } finally {
    reading = null;
  }
}

export function startAsks() {
  on("ask.opened", ({ ask }) => {
    if (ask) reading?.opened.push(ask);
    if (!ask || state.asks.some((a) => a.ask_id === ask.ask_id)) return;
    restUntil = performance.now() + REST;
    set({ asks: [...state.asks, ask] });
  });
  on("ask.closed", ({ ask_id }) => close(ask_id));
  on("back", refresh);
  on("joined", refresh);
  refresh();
  setInterval(() => { if (state.turns.length) refresh(); }, LOOK_AGAIN);
}

function close(askId) {
  answering.delete(askId);
  reading?.closed.add(askId);
  if (!state.asks.some((a) => a.ask_id === askId)) return;
  restUntil = performance.now() + REST;
  set({ asks: state.asks.filter((a) => a.ask_id !== askId) });
}

async function answer(ask, body, card) {
  if (performance.now() < restUntil || answering.get(ask.ask_id) === "") return;
  answering.set(ask.ask_id, "");
  card.setAttribute("aria-busy", "true");
  for (const b of card.querySelectorAll("button,input")) b.disabled = true;
  try {
    await post(`/rpc/v1/asks/${id(ask.ask_id)}/answer`, body);
    close(ask.ask_id);
  } catch (e) {
    answering.delete(ask.ask_id);
    card.removeAttribute("aria-busy");
    for (const b of card.querySelectorAll("button,input")) b.disabled = false;
    fill(card.querySelector(".ask-problem"), `Your answer did not arrive: ${e.message}`);
    // Perhaps another device answered it.
    if (e.status === 404 || e.status === 409) refresh();
  }
}

function askCard(ask, where) {
  const bot = botOr(ask.bot_id);
  const choosing = ask.choices?.length > 0;
  let card = null;
  const say = (body) => () => answer(ask, body, card);
  const reason = h("input", { type: "text", class: "filter-input", placeholder: choosing ? "Or type your own answer" : "Why not? (optional)", "aria-label": choosing ? "Your own answer" : "Reason for Deny" });
  const typed = () => {
    const text = reason.value.trim();
    if (text) answer(ask, { answer: "choice", text }, card);
  };
  const deny = () => answer(ask, { answer: "deny", ...(reason.value.trim() && !choosing ? { reason: reason.value.trim() } : {}) }, card);
  const buttons = choosing
    ? [
      h("div", { class: "ask-choices" }, ask.choices.map((c) => h("button", { class: "btn btn-accent", onclick: say({ answer: "choice", text: c }) }, c))),
      h("form", { class: "ask-row", onsubmit: (e) => { e.preventDefault(); typed(); } }, reason, h("button", { class: "btn btn-sm", type: "submit" }, "Send"), h("button", { class: "btn btn-sm", title: `${bot.name} goes on by its own judgement`, onclick: deny }, "Skip")),
    ]
    : [
      h("div", { class: "ask-row" },
        h("button", { class: "btn btn-accent", data: { answer: "allow_once" }, onclick: say({ answer: "allow_once" }) }, "Allow once"),
        h("button", { class: "btn", data: { answer: "allow_turn" }, title: "Yes to this kind of step until this turn ends", onclick: say({ answer: "allow_turn" }) }, "Allow for this turn"),
        h("button", { class: "btn", data: { answer: "always" }, title: `${bot.name} will not ask again before it wants to ${kindWords(ask.action_kind)}`, onclick: say({ answer: "always" }) }, "Always allow"),
        h("button", { class: "btn btn-danger", data: { answer: "deny" }, onclick: deny }, "Deny")),
      h("form", { class: "ask-row", onsubmit: (e) => { e.preventDefault(); deny(); } }, reason),
    ];
  card = h("div", { class: "ask-card", role: "group", "aria-label": `${bot.name} asks: ${ask.summary}`, data: { ask: ask.ask_id } },
    h("div", { class: "ask-head" }, botMark(bot, 22, "waiting"),
      h("strong", null, choosing ? `${bot.name} asks` : `${bot.name} wants to ${kindWords(ask.action_kind)}`),
      where === "inbox" && ask.thread_id ? h("button", { class: "btn btn-sm", data: { openThread: ask.thread_id, botId: ask.bot_id } }, "Open chat") : null),
    ask.summary ? h("div", { class: "ask-summary", dir: "auto" }, ask.summary) : null,
    ask.detail && ask.detail !== ask.summary ? h("pre", { class: "ask-detail", tabindex: "0", "aria-label": choosing ? "More about the question" : "Everything that will run or change" }, ask.detail) : null,
    h("div", { class: "ask-problem problem", role: "alert" }),
    buttons);
  return card;
}

/** Keeps `box` showing the open questions that `wanted` picks. `where` is "chat" or "inbox". */
export function mountAsks(box, wanted, where) {
  box.setAttribute("aria-live", "polite");
  const draw = () => {
    const list = state.asks.filter(wanted);
    box.hidden = !list.length;
    reconcile(box, list, (a) => a.ask_id, (a) => JSON.stringify([a, botOr(a.bot_id).name]), (a) => askCard(a, where));
  };
  watch(["asks", "bots"], draw);
  draw();
  return draw;
}
