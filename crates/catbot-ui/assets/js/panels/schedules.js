// Schedules: work a bot does at set times, in a chat of the schedule's own.
import { h, fill, options } from "../dom.js";
import { state } from "../store.js";
import { get, post, patch, del, id } from "../api.js";
import { on } from "../events.js";
import { attempt, openDialog, confirmDialog, showLoaded } from "../dialogs.js";
import { shortWhen, toLocalInput } from "../words.js";
import { botTag, botSelect, toggle, lead, card, row, small } from "./parts.js";
import { dayPicker, DAYS } from "./chief_settings.js";

const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
const time = (t) => { const [hh, mm] = String(t || "09:00").split(":"); return new Date(2000, 0, 1, hh, mm).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }); };
const every = (n) => (n % 1440 === 0 ? `${n / 1440} day${n === 1440 ? "" : "s"}` : n % 60 === 0 ? `${n / 60} hour${n === 60 ? "" : "s"}` : `${n} minutes`);

export function whenWords(w) {
  if (!w) return "";
  const days = (l) => (l?.length && l.length < 7 ? ` on ${l.map((d) => DAYS[d - 1]).join(", ")}` : "");
  if (w.kind === "once") return `Once, ${shortWhen(w.at)}`;
  if (w.kind === "every") return `Every ${every(w.minutes ?? w.every_minutes ?? 0)}${days(w.days)}${w.from && w.to ? `, ${time(w.from)} to ${time(w.to)}` : ""}`;
  if (w.kind === "daily") return `Every day at ${time(w.time)}`;
  if (w.kind === "weekly") return `${(w.days || []).map((d) => DAYS[d - 1]).join(", ")} at ${time(w.time)}`;
  return `Cron: ${w.expr || w.cron || ""}`;
}

function whenForm(w = { kind: "daily", time: "09:00" }) {
  const box = h("div", { class: "stack" });
  const now = { at: w.at || toLocalInput(new Date(Date.now() + 3.6e6)), minutes: w.minutes || 60, days: w.days || [1, 2, 3, 4, 5], from: w.from || "", to: w.to || "", time: w.time || "09:00", expr: w.expr || "0 9 * * 1-5" };
  const kind = h("select", { "aria-label": "How often", onchange: () => draw() }, options([["once", "Once"], ["every", "Every so often"], ["daily", "Every day"], ["weekly", "On some days"], ["cron", "Cron line"]], w.kind));
  const input = (type, key, extra = {}) => h("input", { type, value: now[key], ...extra, oninput: (e) => { now[key] = e.target.value; } });
  const draw = () => fill(box, kind, {
    once: () => h("label", null, h("span", null, "When"), input("datetime-local", "at", { required: true })),
    every: () => {
      const unit = now.minutes % 1440 === 0 ? 1440 : now.minutes % 60 === 0 ? 60 : 1;
      const n = h("input", { type: "number", min: "1", value: now.minutes / unit, "aria-label": "Every how many", oninput: () => put() });
      const u = h("select", { "aria-label": "Unit", onchange: () => put() }, options([["1", "minutes"], ["60", "hours"], ["1440", "days"]], String(unit)));
      const put = () => { now.minutes = Math.max(1, Math.round(Number(n.value) * Number(u.value))); };
      return [row(h("span", null, "Every"), n, u), h("span", { class: "field-label" }, "On these days"), dayPicker(now.days = w.kind === "every" && !w.days ? [1, 2, 3, 4, 5, 6, 7] : now.days, (d) => { now.days = d; }), row(h("span", null, "Between (optional)"), input("time", "from"), h("span", null, "and"), input("time", "to"))];
    },
    daily: () => h("label", null, h("span", null, "At"), input("time", "time", { required: true })),
    weekly: () => [h("label", null, h("span", null, "At"), input("time", "time", { required: true })), dayPicker(now.days, (d) => { now.days = d; })],
    cron: () => h("label", null, h("span", null, "Cron line (minute hour day month weekday)"), input("text", "expr", { required: true })),
  }[kind.value]());
  draw();
  return {
    box,
    value: () => ({
      once: { kind: "once", at: now.at }, daily: { kind: "daily", time: now.time }, weekly: { kind: "weekly", time: now.time, days: now.days }, cron: { kind: "cron", expr: now.expr.trim() },
      every: { kind: "every", minutes: now.minutes, ...(now.days.length < 7 ? { days: now.days } : {}), ...(now.from && now.to ? { from: now.from, to: now.to } : {}) },
    }[kind.value]),
  };
}

export const schedulesPanel = {
  id: "schedules", group: "Automation", icon: "⏰", title: "Schedules",
  mount(body) {
    const out = h("div", { class: "stack" });
    const path = (s, more = "") => `/rpc/v1/schedules/${id(s.id)}${more}`;
    const edit = (s) => {
      const name = h("input", { type: "text", required: true, value: s?.name || "", placeholder: "e.g. Morning check" });
      const bot = botSelect(s?.bot_id || state.activeBot);
      const prompt = h("textarea", { rows: "4", class: "filter-input", required: true, value: s?.prompt || "" });
      const tz = h("input", { type: "text", value: s?.time_zone || zone, required: true });
      const when = whenForm(s?.when);
      const d = openDialog({ title: s ? "Change schedule" : "New schedule", width: 480, body: [h("form", { onsubmit: async (e) => {
        e.preventDefault();
        const v = { name: name.value.trim(), bot_id: bot.value, prompt: prompt.value.trim(), when: when.value(), time_zone: tz.value.trim(), enabled: s?.enabled ?? true };
        if (await attempt(() => (s ? patch(path(s), v) : post("/rpc/v1/schedules", v)), { button: e.submitter, failed: "Not saved" })) { d.close(); draw(); }
      } }, h("label", null, h("span", null, "Name"), name), h("label", null, h("span", null, "Bot"), bot), h("label", null, h("span", null, "What it does"), prompt), h("span", { class: "field-label" }, "When"), when.box, h("label", null, h("span", null, "Time zone"), tz),
      h("div", { class: "modal-actions" }, h("button", { class: "btn", onclick: () => d.close() }, "Cancel"), h("button", { class: "btn btn-accent", type: "submit" }, "Save")))] });
    };
    const item = (s) => card(
      row(h("strong", null, s.name), toggle("On", s.enabled !== false, async (enabled) => { await patch(path(s), { enabled }); draw(); })),
      row(botTag(s.bot_id), small(whenWords(s.when))),
      h("div", { class: "plain" }, s.prompt),
      s.problem ? h("div", { class: "problem" }, s.problem) : null,
      row(small(s.enabled !== false && (s.next_at || s.next_run_at) ? `Next: ${shortWhen(s.next_at || s.next_run_at)}` : "Not running"), h("span", { class: "chat-banner-row" },
        s.thread_id ? h("button", { class: "btn btn-sm", data: { openThread: s.thread_id, botId: s.bot_id } }, "Open chat") : null,
        h("button", { class: "btn btn-sm", onclick: (e) => attempt(() => post(path(s, "/run")), { button: e.currentTarget, failed: "Did not start", done: `${s.name} runs now.` }) }, "Run now"),
        h("button", { class: "btn btn-sm", onclick: () => edit(s) }, "Change"),
        h("button", { class: "btn btn-sm btn-danger", onclick: async () => { if (await confirmDialog("Delete this schedule?", `"${s.name}" stops. Its chat stays.`, "Delete") && await attempt(() => del(path(s)), { failed: "Not deleted" })) draw(); } }, "Delete"))));
    let run = 0;
    const draw = async () => {
      const mine = ++run;
      const work = async () => { const { schedules = [] } = await get("/rpc/v1/schedules"); return [row(lead("A bot does this work at its times, in a chat of its own. You can also ask a bot to set one up."), h("button", { class: "btn btn-sm btn-accent", onclick: () => edit(null) }, "+ Schedule")), schedules.length ? schedules.map(item) : small("No schedules yet.")]; };
      if (!out.childElementCount) return showLoaded(out, "Schedules", work);
      try { const made = await work(); if (mine === run) fill(out, made); } catch { /* keeps what it shows */ }
    };
    fill(body, out);
    draw();
    return on("schedule.changed", draw);
  },
};

export const laterPanel = {
  id: "later", group: "Automation", icon: "🕑", title: "Scheduled messages",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body, lead("Messages you wrote to go out later. Make one with the clock beside Send in a chat."), out);
    const draw = () => showLoaded(out, "Scheduled messages", async () => {
      const r = await get("/rpc/v1/scheduled-messages");
      const list = (r.messages || r.scheduled_messages || []).filter((m) => m.state !== "sent");
      return list.length ? list.map((m) => card(row(h("strong", null, shortWhen(m.at)), m.bot_id ? botTag(m.bot_id) : small("team chat")), h("div", { class: "plain" }, m.text), m.error ? h("div", { class: "problem" }, m.error) : null, h("button", { class: "btn btn-sm btn-danger self-start", onclick: async (e) => { if (await attempt(() => del(`/rpc/v1/scheduled-messages/${id(m.id)}`), { button: e.currentTarget })) draw(); } }, "Cancel it"))) : small("No message waits.");
    });
    draw();
  },
};
