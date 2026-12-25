// Triggers: work a bot starts when something happens, inside Catbot or by a call from another app.
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, post, patch, del, id } from "../api.js";
import { attempt, openDialog, confirmDialog, showLoaded } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { copyText } from "../chat/markdown.js";
import { botTag, botSelect, toggle, lead, card, row, small, form } from "./parts.js";

const KINDS = [["event", "Something happens in Catbot"], ["webhook", "Another app calls its web address"], ["email", "An email arrives"], ["app", "Something happens in a connected app"]];
const EVENTS = [["turn.finished", "A bot finishes a turn"], ["stage.page", "A page is published"], ["project.saved", "A project is opened"], ["handoff.changed", "A hand-off changes"], ["task.changed", "A task changes"], ["studio.produced", "Studio finishes a picture"]];
const about = (t) => ({
  webhook: () => `When its web address is called${t.key_last4 ? ` (key ${t.key_last4})` : ""}`,
  email: () => `When an email arrives${t.filter?.from ? ` from ${t.filter.from}` : ""}${t.filter?.subject ? ` about "${t.filter.subject}"` : ""}`,
  app: () => `When ${t.filter?.event || "something happens"} in ${t.filter?.app || "an app"}`,
}[t.kind]?.() || EVENTS.find(([v]) => v === t.on_event_topic)?.[1] || `When ${t.on_event_topic}`);

/** A webhook's address has its key in it, and Catbot keeps no copy: this is the one time to take it. */
function showAddress(answer) {
  const at = answer.address;
  if (!at) return;
  const full = new URL(at, location.origin).href;
  openDialog({ title: "The trigger's web address", width: 560, body: [h("p", { class: "dialog-words" }, "Copy it now. Catbot shows it only this once. Whoever has it can start the trigger."), h("pre", { class: "ask-detail" }, full), h("button", { class: "btn btn-accent self-start", onclick: async (e) => { e.target.textContent = (await copyText(full)) ? "Copied" : "Could not copy"; } }, "Copy address")] });
}

export const triggersPanel = {
  id: "triggers", group: "Automation", icon: "⚡", title: "Triggers",
  mount(body) {
    const out = h("div", { class: "stack" });
    const path = (t) => `/rpc/v1/triggers/${id(t.id)}`;
    const edit = (t) => {
      const kind = h("select", { name: "kind", disabled: Boolean(t), value: t?.kind || "event", onchange: () => face() }, KINDS.map(([v, l]) => h("option", { value: v }, l)));
      const text = (label, name, value, extra) => h("label", null, h("span", null, label), h("input", { type: "text", name, value: value || "", ...extra }));
      const more = {
        event: h("div", { class: "stack" }, h("datalist", { id: "trigger-topics" }, EVENTS.map(([v, l]) => h("option", { value: v }, l))), text("Which event", "on_event_topic", t?.on_event_topic || "turn.finished", { list: "trigger-topics" })),
        webhook: small("You get its web address when you save."),
        email: h("div", { class: "stack" }, text("From (optional)", "from", t?.filter?.from), text("Subject has (optional)", "subject", t?.filter?.subject), text("Folder", "folder", t?.filter?.folder, { placeholder: "INBOX" })),
        app: h("div", { class: "stack" }, text("App", "app", t?.filter?.app, { placeholder: "gmail" }), text("Event", "event", t?.filter?.event)),
      };
      const face = () => { for (const [k, el] of Object.entries(more)) el.hidden = k !== kind.value; };
      face();
      const bot = botSelect(t?.bot_id || state.activeBot);
      bot.name = "bot_id";
      const d = openDialog({ title: t ? "Change trigger" : "New trigger", width: 480, body: [form([
        text("Name", "name", t?.name, { required: true }), h("label", null, h("span", null, "It starts when"), kind), Object.values(more),
        text("Only when its words include (optional)", "payload_contains", t?.payload_contains),
        h("label", null, h("span", null, "Bot"), bot),
        h("label", null, h("span", null, "What it does"), h("textarea", { name: "prompt", rows: "4", class: "filter-input", required: true, value: t?.prompt ?? t?.prompt_template ?? "" })),
        h("label", null, h("span", null, "Rest between runs (seconds)"), h("input", { type: "number", min: "0", name: "cooldown_seconds", value: t?.cooldown_seconds ?? 60 })),
      ], "Save", async (v) => {
        const pick = (...keys) => Object.fromEntries(keys.filter((k) => v[k]).map((k) => [k, v[k]]));
        const trigger = { kind: kind.value, name: v.name, bot_id: v.bot_id, prompt: v.prompt, payload_contains: v.payload_contains, cooldown_seconds: Number(v.cooldown_seconds) || 0,
          ...(kind.value === "event" ? { on_event_topic: v.on_event_topic } : {}), ...(kind.value === "email" ? { filter: pick("from", "subject", "folder") } : {}), ...(kind.value === "app" ? { filter: pick("app", "event") } : {}) };
        const answer = t ? await patch(path(t), trigger) : await post("/rpc/v1/triggers", trigger);
        d.close();
        draw();
        showAddress(answer);
      }, { cancel: () => d.close() })] });
    };
    const item = (t) => {
      return card(row(h("strong", null, t.name), toggle("On", t.enabled !== false, async (enabled) => { await patch(path(t), { enabled }); })),
        row(botTag(t.bot_id), small(about(t))),
        t.payload_contains ? small(`Only with "${t.payload_contains}"`) : null, h("div", { class: "plain" }, t.prompt ?? t.prompt_template),
        t.problem ? h("div", { class: "problem" }, t.problem) : null,
        row(small(t.last_fired_at ? `Last ran ${shortWhen(t.last_fired_at)}${t.fire_count ? ` · ${t.fire_count} times` : ""}` : "Has not run yet"), h("span", { class: "chat-banner-row" }, t.thread_id ? h("button", { class: "btn btn-sm", data: { openThread: t.thread_id, botId: t.bot_id } }, "Open chat") : null,
          h("button", { class: "btn btn-sm", onclick: (e) => attempt(() => post(`${path(t)}/run`), { button: e.currentTarget, failed: "Did not start", done: `${t.name} runs now.` }) }, "Run now"),
          t.kind === "webhook" ? h("button", { class: "btn btn-sm", onclick: async () => { if (await confirmDialog("Make a new web address?", "The old address stops working at once.", "Make it")) { const r = await attempt(() => post(`${path(t)}/address`), { failed: "No new address" }); if (r) { draw(); showAddress(r); } } } }, "New address") : null,
          h("button", { class: "btn btn-sm", onclick: () => edit(t) }, "Change"), h("button", { class: "btn btn-sm btn-danger", onclick: async () => { if (await confirmDialog("Delete this trigger?", `"${t.name}" stops, and its web address no longer works.`, "Delete") && await attempt(() => del(path(t)), { failed: "Not deleted" })) draw(); } }, "Delete"))));
    };
    const draw = () => showLoaded(out, "Triggers", async () => { const { triggers = [] } = await get("/rpc/v1/triggers"); return triggers.length ? triggers.map(item) : small("No triggers yet."); });
    fill(body, row(lead("A bot starts work when something happens."), h("button", { class: "btn btn-sm btn-accent", onclick: () => edit(null) }, "+ Trigger")), out);
    draw();
  },
};
