// What the AIs used: the plans' limits first, then tokens for each bot and AI.
import { h, fill } from "../dom.js";
import { get } from "../api.js";
import { botName, engineById } from "../store.js";
import { showLoaded } from "../dialogs.js";
import { tokens } from "../words.js";
import { limitRows } from "./model_menu.js";
import { card, small } from "./parts.js";

const table = (title, name, rows) => h("div", { class: "md-table" }, h("table", null,
  h("thead", null, h("tr", null, [title, "Turns", "In", "Out"].map((t, i) => h("th", { scope: "col", style: i ? "text-align:right" : null }, t)))),
  h("tbody", null, rows.map((r) => h("tr", null, [name(r), r.turns ?? "", tokens(r.prompt_tokens ?? r.input_tokens), tokens(r.completion_tokens ?? r.output_tokens)].map((c, i) => h("td", { style: i ? "text-align:right" : null }, String(c))))))));

export const usagePanel = {
  id: "usage", group: "AIs", icon: "📊", title: "Usage and limits",
  mount(body) {
    const out = h("div", { class: "stack" });
    const days = h("select", { "aria-label": "Period", value: "7", onchange: () => draw() }, [["1", "Today"], ["7", "7 days"], ["30", "30 days"]].map(([v, l]) => h("option", { value: v }, l)));
    const draw = () => showLoaded(out, "Usage", async () => {
      const u = await get(`/rpc/v1/usage?days=${days.value}`);
      const plans = Map.groupBy ? Map.groupBy(u.limits || [], (l) => l.engine) : (u.limits || []).reduce((m, l) => m.set(l.engine, [...(m.get(l.engine) || []), l]), new Map());
      return [
        [...plans].map(([engine, list]) => card(h("strong", null, engineById(engine)?.name || engine), limitRows(list))),
        plans.size ? null : small("No plan with a limit is signed in."),
        (u.bots || []).length ? table("Bot", (r) => botName(r.bot_id || r.id), u.bots) : small("No turns in this period."),
        (u.engines || []).length ? table("AI", (r) => r.name || engineById(r.engine || r.id)?.name || r.engine || r.id, u.engines) : null,
      ];
    });
    fill(body, h("div", { class: "card-row" }, small("Tokens, not money: a plan has no price for each turn."), days), out);
    draw();
  },
};
