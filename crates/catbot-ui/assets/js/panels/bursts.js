// Bursts (one job in many parts at once), and the review check: replies you look at before they count.
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, post, put, id } from "../api.js";
import { on } from "../events.js";
import { attempt, promptDialog, showLoaded } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { botTag, botChecks, card, lead, pill, row, small } from "./parts.js";

const STATES = { proposed: "waits for your Run", running: "running", merging: "putting it together", finished: "done", cancelled: "cancelled", interrupted: "cut off" };

export const burstsPanel = {
  id: "bursts", group: "Team", icon: "💥", title: "Bursts and reviews",
  mount(body) {
    const bursts = h("div", { class: "stack" });
    const reviews = h("div", { class: "stack" });
    const act = (path, what, failed, again) => async (e) => { await attempt(() => post(path, what), { button: e.currentTarget, failed }); again(); };
    const drawBursts = () => showLoaded(bursts, "Burst mode", async () => {
      const { bursts: list = [] } = await get("/rpc/v1/bursts");
      return list.length ? list.map((b) => {
        const does = (what, label, look = "") => h("button", { class: `btn btn-sm ${look}`, onclick: act(`/rpc/v1/bursts/${id(b.id)}/${what}`, {}, "That did not work", drawBursts) }, label);
        return card(row(botTag(b.bot_id), pill(STATES[b.state] || b.state, b.state === "proposed" ? "warn" : b.state === "finished" ? "ok" : "muted")), h("div", { class: "plain" }, b.task), b.note ? small(b.note) : null,
          h("details", { open: b.state === "proposed" }, h("summary", null, `${(b.parts || []).length} parts`), (b.parts || []).map((p) => h("div", { class: "tool-line card-row" }, h("span", { class: "plain" }, p.item || p.title || p.text || ""), p.state ? pill(p.state) : null))),
          row(small(shortWhen(b.created_at)), h("span", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", data: { openThread: b.thread_id, botId: b.bot_id } }, "Open chat"),
            b.state === "proposed" ? does("run", "Run", "btn-accent") : null, b.state === "interrupted" || b.state === "finished" && (b.parts || []).some((p) => p.state === "failed") ? does("retry", "Try again") : null, /proposed|running|merging/.test(b.state) ? does("cancel", "Cancel", "btn-danger") : null)));
      }) : small("No bursts yet. Ask a bot to do the same thing for many items.");
    });
    const drawReviews = () => showLoaded(reviews, "The review check", async () => {
      const { bots = [], reviews: list = [] } = await get("/rpc/v1/reviews");
      const say = (r, body) => act(`/rpc/v1/reviews/${id(r.id)}/answer`, body, "Your answer did not arrive", drawReviews);
      return [
        card(botChecks(bots, async (now) => { for (const b of state.bots) if (now.includes(b.bot_id) !== bots.includes(b.bot_id)) await put(`/rpc/v1/reviews/bots/${id(b.bot_id)}`, { on: now.includes(b.bot_id) }); bots.splice(0, bots.length, ...now); }, { title: "Bots whose finished work you look at" })),
        list.map((r) => card(row(botTag(r.bot_id), small(shortWhen(r.at))), h("div", { class: "plain" }, r.excerpt), h("span", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", data: { openThread: r.thread_id, botId: r.bot_id } }, "Open chat"), h("button", { class: "btn btn-sm btn-accent", onclick: say(r, { good: true }) }, "Good"),
          h("button", { class: "btn btn-sm", onclick: async (e) => { const button = e.currentTarget; const note = await promptDialog("What should change?", "", { label: "Tell the bot", yes: "Send" }); if (note) say(r, { good: false, note })({ currentTarget: button }); } }, "Not yet...")))),
      ];
    });
    fill(body, lead("A burst does one job for many items at the same time. You see the list first."), bursts, h("h4", { class: "panel-head-line" }, "Review check"), reviews);
    drawBursts();
    drawReviews();
    const stops = [on("burst.changed", drawBursts), on("review.changed", drawReviews)];
    return () => stops.forEach((s) => s());
  },
};
