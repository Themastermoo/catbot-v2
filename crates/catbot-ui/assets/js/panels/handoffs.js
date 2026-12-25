// Work one bot gave to another: how it stands, a word into it, stopping it, and what came back.
import { h, fill, reconcile } from "../dom.js";
import { state, set, watch, load, botName, missing } from "../store.js";
import { post, id } from "../api.js";
import { on } from "../events.js";
import { attempt, promptDialog, notReady, toast } from "../dialogs.js";
import { elapsed, shortWhen } from "../words.js";
import { showMarkdown } from "../chat/markdown.js";

export const isRunning = (x) => ["running", "queued", "waiting_for_yes"].includes(x.state);
const STATES = { queued: "waits its turn", running: "working", waiting_for_yes: "waits for your answer", done: "done", failed: "failed", stopped: "stopped" };

export function handoffRow(x) {
  const path = `/rpc/v1/handoffs/${id(x.id)}`;
  const going = isRunning(x);
  const report = h("div", { class: "md" });
  if (x.report) showMarkdown(report, x.report);
  return h("div", { class: "card handoff" },
    h("div", { class: "card-row" }, h("strong", null, `${botName(x.from_bot)} → ${botName(x.to_bot)}`), h("span", { class: `pill ${going ? "pill-ok" : "pill-muted"}` }, (STATES[x.state] || x.state) + (x.state === "running" ? ` · ${elapsed(Date.now() - new Date(x.started_at || x.updated_at))}` : ""))),
    h("div", { class: "plain" }, x.goal || x.title || ""),
    x.error ? h("div", { class: "problem" }, x.error) : null,
    x.report ? h("details", null, h("summary", null, "What came back"), report) : null,
    h("div", { class: "card-row" }, h("span", { class: "mono" }, shortWhen(x.updated_at || x.started_at)),
      h("span", { class: "chat-banner-row" },
        x.thread_id ? h("button", { class: "btn btn-sm", data: { openThread: x.thread_id, botId: x.to_bot } }, "Open chat") : null,
        x.can_retry ? h("button", { class: "btn btn-sm", onclick: (e) => attempt(async () => { await post(`${path}/retry`); await load("handoffs"); }, { button: e.currentTarget, failed: "Did not start again" }) }, "Try again") : null,
        going ? h("button", { class: "btn btn-sm", onclick: async () => {
          const text = await promptDialog(`Steer ${botName(x.to_bot)}`, "", { label: "Your words", yes: "Send" });
          if (text) attempt(async () => { const r = await post(`${path}/steer`, { text }); toast(r.steered === false ? "It reads your words when this step is done." : "It has your words."); }, { failed: "Could not steer" });
        } }, "Steer") : null,
        going ? h("button", { class: "btn btn-sm btn-danger", title: "Stops only this hand-off", onclick: (e) => attempt(async () => { await post(`${path}/stop`); await load("handoffs"); }, { button: e.currentTarget, failed: "Could not stop it" }) }, "Stop") : null)));
}

on("handoff.changed", ({ handoff } = {}) => {
  if (!handoff?.id) return load("handoffs");
  set({ handoffs: [handoff, ...state.handoffs.filter((x) => x.id !== handoff.id)] });
});

export const handoffsPanel = {
  id: "handoffs", group: "Team", icon: "🤝", title: "Hand-offs",
  mount(body) {
    const list = h("div", { class: "stack" });
    fill(body, h("p", { class: "panel-lead" }, "Bots give each other work by themselves. You can too, with /delegate @bot in a chat."), list);
    const draw = () => {
      if (missing.has("handoffs")) return fill(list, notReady("Hand-offs"));
      reconcile(list, state.handoffs, (x) => x.id, (x) => JSON.stringify(x), handoffRow);
      if (!state.handoffs.length) fill(list, h("div", { class: "mono" }, "No hand-offs yet."));
    };
    load("handoffs");
    draw();
    return watch(["handoffs", "bots"], draw);
  },
};
