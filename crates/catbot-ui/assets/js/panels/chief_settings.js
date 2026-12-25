// The Chief of Staff's options: the watch over the team, and the daily brief.
import { h, fill } from "../dom.js";
import { state, watch, load } from "../store.js";
import { get, put, post, id } from "../api.js";
import { attempt, showLoaded } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { toggle, lead, card } from "./parts.js";

export const DAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/** Day buttons, Monday (1) to Sunday (7). `save(days)` hears each change. */
export function dayPicker(days, save) {
  const now = new Set(days);
  return h("div", { class: "chat-banner-row", role: "group", "aria-label": "Days" }, DAYS.map((d, i) => {
    const b = h("button", { class: `btn btn-sm ${now.has(i + 1) ? "btn-accent" : ""}`, "aria-pressed": String(now.has(i + 1)), onclick: () => {
      if (!now.delete(i + 1)) now.add(i + 1);
      b.classList.toggle("btn-accent", now.has(i + 1));
      b.setAttribute("aria-pressed", String(now.has(i + 1)));
      save([...now].sort());
    } }, d);
    return b;
  }));
}

/** What the Chief changed in the team, each to take back. */
async function changesCard(draw) {
  let changes = [];
  try { ({ changes = [] } = await get("/rpc/v1/chief/changes")); } catch { return null; }
  return changes.length ? card(h("strong", null, "What the Chief changed"), changes.slice(0, 20).map((c) => h("div", { class: "tool-line" }, h("div", { class: "card-row" }, h("span", null, `${c.title} · ${shortWhen(c.at)}`), c.undone ? h("span", { class: "pill pill-muted" }, "undone") : h("button", { class: "btn btn-sm", onclick: async (e) => { if (await attempt(() => post(`/rpc/v1/chief/changes/${id(c.id)}/undo`), { button: e.currentTarget, failed: "Not undone" })) { load("bots", "teams"); draw(); } } }, "Undo")), h("div", { class: "mono plain" }, (c.lines || []).join("\n"))))) : null;
}

export const chiefPanel = {
  id: "chief", group: "Team", icon: "★", title: "Chief of Staff",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body, lead("The Chief looks after the team, and writes to you when something needs you. Choose who it is in its box on the board."), out);
    const draw = () => showLoaded(out, "The Chief's settings", async () => {
      let s = await get("/rpc/v1/chief/settings");
      s = s.settings || s;
      const save = async (change) => { const r = await put("/rpc/v1/chief/settings", { ...s, ...change }); s = r.settings || r; };
      const brief = s.brief || {};
      const quietly = (change) => attempt(() => save(change), { failed: "Not changed" });
      return [
        state.chiefBotId ? null : h("div", { class: "approval-bar" }, "No Chief of Staff is chosen yet, so nothing below runs."),
        card(toggle("Wake the Chief when something goes wrong", s.watch !== false, (on) => save({ watch: on }))),
        card(toggle("Send me a daily brief", Boolean(brief.enabled ?? brief.on), (on) => save({ brief: { ...s.brief, ...("on" in brief ? { on } : { enabled: on }) } })),
          h("label", { class: "card-row" }, h("span", null, "At (this computer's time)"), h("input", { type: "time", value: brief.time || "08:00", onchange: (e) => quietly({ brief: { ...s.brief, time: e.target.value } }) })),
          dayPicker(brief.days || [1, 2, 3, 4, 5], (days) => quietly({ brief: { ...s.brief, days } })),
          h("button", { class: "btn btn-sm self-start", onclick: (e) => attempt(() => post("/rpc/v1/chief/brief"), { button: e.currentTarget, failed: "No brief", done: "The Chief is writing it." }) }, "Send a brief now")),
        await changesCard(draw),
      ];
    });
    draw();
    return watch("chiefBotId", draw);
  },
};
