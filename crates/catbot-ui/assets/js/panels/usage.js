// What the AIs used: plan windows (including Claude 5h/7d), personal spend limits, and token counts.
import { h, fill } from "../dom.js";
import { get, put, hasDeviceKey } from "../api.js";
import { botName, engineById } from "../store.js";
import { showLoaded, toast } from "../dialogs.js";
import { tokens } from "../words.js";
import { limitRows } from "./model_menu.js";
import { card, small, row, pill, form } from "./parts.js";

const table = (title, name, rows) => h("div", { class: "md-table" }, h("table", null,
  h("thead", null, h("tr", null, [title, "Turns", "In", "Out"].map((t, i) => h("th", { scope: "col", style: i ? "text-align:right" : null }, t)))),
  h("tbody", null, rows.map((r) => h("tr", null, [name(r), r.turns ?? "", tokens(r.prompt_tokens ?? r.input_tokens), tokens(r.completion_tokens ?? r.output_tokens)].map((c, i) => h("td", { style: i ? "text-align:right" : null }, String(c))))))));

const numOrNull = (v) => { const n = Number(v); return Number.isFinite(n) && n > 0 ? n : null; };

export const usagePanel = {
  id: "usage", group: "AIs", icon: "📊", title: "Usage and limits",
  mount(body) {
    const out = h("div", { class: "stack" });
    const days = h("select", { "aria-label": "Period", value: "7", onchange: () => draw() }, [["1", "Today"], ["7", "7 days"], ["30", "30 days"]].map(([v, l]) => h("option", { value: v }, l)));
    const draw = () => showLoaded(out, "Usage", async () => {
      const u = await get(`/rpc/v1/usage?days=${days.value}`);
      const plans = Map.groupBy ? Map.groupBy(u.limits || [], (l) => l.engine) : (u.limits || []).reduce((m, l) => m.set(l.engine, [...(m.get(l.engine) || []), l]), new Map());
      const sp = u.spend;
      const lim = sp?.limits || {};
      return [
        [...plans].map(([engine, list]) => card(h("strong", null, engineById(engine)?.name || engine), limitRows(list))),
        plans.size ? null : small("No plan windows recorded yet."),
        sp ? card(
          row(h("strong", null, "Personal spend & limits"), pill(`Today ~$${sp.today_usd.toFixed(2)} · 30d ~$${sp.month_usd.toFixed(2)}`, sp.warnings?.length ? "warn" : "ok")),
          ...(sp.warnings || []).map((w) => h("div", { class: "notice-line" }, w)),
          !hasDeviceKey() ? form([
            h("div", { class: "card-row wrap" },
              h("label", { class: "grow" }, h("span", null, "Daily USD cap"), h("input", { type: "number", step: "0.5", min: "0", name: "daily_usd", value: lim.daily_usd ?? "", placeholder: "No limit" })),
              h("label", { class: "grow" }, h("span", null, "30-day USD cap"), h("input", { type: "number", step: "1", min: "0", name: "monthly_usd", value: lim.monthly_usd ?? "", placeholder: "No limit" }))),
            h("div", { class: "card-row wrap" },
              h("label", { class: "grow" }, h("span", null, "Claude 5h token cap"), h("input", { type: "number", step: "100000", min: "0", name: "claude_5h_token_cap", value: lim.claude_5h_token_cap ?? "", placeholder: "1500000" })),
              h("label", { class: "grow" }, h("span", null, "Claude 7d token cap"), h("input", { type: "number", step: "500000", min: "0", name: "claude_7d_token_cap", value: lim.claude_7d_token_cap ?? "", placeholder: "12000000" }))),
          ], "Save limits", async (v) => {
            await put("/rpc/v1/usage/limits", {
              daily_usd: numOrNull(v.daily_usd),
              monthly_usd: numOrNull(v.monthly_usd),
              daily_tokens: lim.daily_tokens ?? null,
              monthly_tokens: lim.monthly_tokens ?? null,
              claude_5h_token_cap: numOrNull(v.claude_5h_token_cap),
              claude_7d_token_cap: numOrNull(v.claude_7d_token_cap),
            });
            toast("Spend & plan window limits saved.");
            draw();
          }) : small("Spend limits are edited on the home computer.")) : null,
        (u.bots || []).length ? table("Bot", (r) => botName(r.bot_id || r.id), u.bots) : small("No turns in this period."),
        (u.engines || []).length ? table("AI", (r) => r.name || engineById(r.engine || r.id)?.name || r.engine || r.id, u.engines) : null,
      ];
    });
    fill(body, h("div", { class: "card-row" }, small("Plan windows, estimated API spend, and token counts (included in Chief's daily brief)."), days), out);
    draw();
  },
};
