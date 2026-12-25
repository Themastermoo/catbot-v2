// The Inbox box: questions that wait for you, news, things to fix, and hand-offs that run.
import { h, fill, reconcile } from "./dom.js";
import { state, set, watch, load, missing, botOr, botName } from "./store.js";
import { post, del, id } from "./api.js";
import { on } from "./events.js";
import { mountAsks } from "./asks.js";
import { botMark } from "./mascots.js";
import { attempt } from "./dialogs.js";
import { shortWhen } from "./words.js";
import { handoffRow, isRunning } from "./panels/handoffs.js";

const KINDS = { news: "News", needs_fixing: "Needs fixing", review: "To review", question: "Question" };
// Questions have their own cards, straight from the desk that keeps them.
const news = () => state.inbox.filter((i) => i.kind !== "question");
export const waiting = () => state.asks.length + news().filter((i) => !i.read).length;

const read = (item) => { if (!item.read) { item.read = true; set({ inbox: [...state.inbox] }); post(`/rpc/v1/inbox/${id(item.id)}/read`).catch(() => {}); } };

const row = (item) => h("div", { class: `card inbox-item ${item.read ? "read" : ""}` },
  h("div", { class: "card-row" }, h("span", { class: "inbox-title" }, item.bot_id ? botMark(botOr(item.bot_id), 20) : null, h("strong", null, item.title)), h("span", { class: `pill ${item.kind === "needs_fixing" ? "pill-warn" : "pill-muted"}` }, KINDS[item.kind] || item.kind)),
  item.body ? h("div", { class: "inbox-body plain", dir: "auto" }, item.body) : null,
  h("div", { class: "card-row" }, h("span", { class: "mono" }, `${item.bot_id ? `${botName(item.bot_id)} · ` : ""}${shortWhen(item.at)}`),
    h("span", { class: "chat-banner-row" },
      item.thread_id || item.bot_id ? h("button", { class: "btn btn-sm", data: { ...(item.thread_id ? { openThread: item.thread_id } : { selectBot: item.bot_id }), botId: item.bot_id }, onclick: () => read(item) }, "Open chat") : null,
      item.read ? null : h("button", { class: "btn btn-sm", onclick: () => read(item) }, "Mark read"),
      item.read && item.kind !== "review" ? h("button", { class: "btn btn-sm", onclick: (e) => attempt(async () => { await del(`/rpc/v1/inbox/${id(item.id)}`); await load("inbox"); }, { button: e.currentTarget, failed: "Still there" }) }, "Take off") : null)));

export const inboxWidget = {
  id: "inbox", icon: "📥", short: "Inbox",
  title: () => "Team Inbox & Branches",
  badge: () => String(waiting()),
  mount(body) {
    const asks = h("div", { class: "asks" });
    const running = h("div", { class: "stack" });
    const list = h("div", { class: "stack" });
    const bar = h("div", { class: "card-row" });
    fill(body, bar, asks, running, list);
    mountAsks(asks, () => true, "inbox");
    const draw = () => {
      const going = state.handoffs.filter(isRunning);
      reconcile(running, going, (x) => x.id, (x) => JSON.stringify(x), handoffRow);
      const items = [...news()].sort((a, b) => Number(a.read) - Number(b.read) || String(b.at).localeCompare(String(a.at))).slice(0, 40);
      reconcile(list, items, (i) => i.id, (i) => JSON.stringify([i, botName(i.bot_id)]), row);
      const unread = items.some((i) => !i.read);
      fill(bar, h("span", { class: "mono" }, missing.has("inbox") ? "The Inbox is not ready in this copy of Catbot yet." : waiting() || going.length ? `${state.asks.length} to answer · ${news().filter((i) => !i.read).length} new` : "Nothing waits for you."),
        unread ? h("button", { class: "btn btn-sm", onclick: (e) => attempt(async () => { await post("/rpc/v1/inbox/read-all"); await load("inbox"); }, { button: e.currentTarget }) }, "Mark all read") : null);
    };
    watch(["inbox", "handoffs", "asks", "bots"], draw);
    on("inbox.changed", () => load("inbox"));
    on("back", () => load("inbox", "handoffs"));
    draw();
  },
};
