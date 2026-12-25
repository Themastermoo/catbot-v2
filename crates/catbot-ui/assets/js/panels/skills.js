// The skills library: instructions a bot reads when a task needs them.
import { h, fill } from "../dom.js";
import { get, post, patch, del, id } from "../api.js";
import { attempt, openDialog, confirmDialog, showLoaded } from "../dialogs.js";
import { showMarkdown } from "../chat/markdown.js";
import { botChecks, toggle, lead, card, row, small, form } from "./parts.js";

export const skillsPanel = {
  id: "skills", group: "Tools", icon: "📚", title: "Skills",
  mount(body) {
    const out = h("div", { class: "stack" });
    const key = (s) => s.id || s.skill_id;
    const words = (s) => s.body ?? s.instructions ?? s.text ?? "";
    const path = (s) => `/rpc/v1/skills/${id(key(s))}`;
    // A SKILL.md: a name and a line of when to use it between dashes, then what to do.
    const front = (v) => v.replace(/\s+/g, " ").trim();
    const file = (v) => `---\nname: ${front(v.name)}\ndescription: ${JSON.stringify(front(v.description))}\n---\n\n${v.body}\n`;
    const edit = (s) => {
      const link = h("input", { type: "url", class: "filter-input grow", placeholder: "https://.../SKILL.md", "aria-label": "Link to a skill" });
      const add = async (body, button) => { if (await attempt(() => post("/rpc/v1/skills", body), { button, failed: "Skill not added" })) { d.close(); draw(); } };
      const d = openDialog({ title: s ? `Change ${s.name}` : "New skill", className: "modal-wide", body: [
        s ? null : h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); if (link.value.trim()) add({ url: link.value.trim() }, e.submitter); } }, link, h("button", { class: "btn", type: "submit" }, "Add from a link")),
        form([
          h("label", null, h("span", null, "Name (small letters and dashes)"), h("input", { type: "text", name: "name", required: true, readOnly: Boolean(s), pattern: s ? null : "[a-z0-9]+(-[a-z0-9]+)*", value: s?.name || "" })),
          h("label", null, h("span", null, "When to use it (bots always see this line)"), h("input", { type: "text", name: "description", required: true, value: s?.description || "" })),
          h("label", null, h("span", null, "What to do (Markdown)"), h("textarea", { name: "body", rows: "12", class: "filter-input", required: true, value: s ? words(s) : "" })),
        ], "Save", async (v) => { if (s) await patch(path(s), { text: file(v) }); else await post("/rpc/v1/skills", { text: file(v) }); d.close(); draw(); }, { cancel: () => d.close() })] });
    };
    const item = (s) => {
      const text = h("div", { class: "md" });
      return card(row(h("strong", null, s.name), toggle("On", s.enabled !== false, (enabled) => patch(path(s), { enabled }))), small(s.description),
        s.source ? small(`From ${s.source}`) : null, words(s) ? h("details", { ontoggle: (e) => { if (e.target.open) showMarkdown(text, words(s)); } }, h("summary", null, "What it says"), text) : null,
        botChecks(s.bot_ids, (bot_ids) => patch(path(s), { bot_ids }), { title: "Bots that have it" }),
        h("div", { class: "chat-banner-row" }, s.kind === "script" ? null : h("button", { class: "btn btn-sm", onclick: () => edit(s) }, "Change"), h("button", { class: "btn btn-sm btn-danger", onclick: async () => { if (await confirmDialog(`Delete ${s.name}?`, "The bots that have it lose it.", "Delete") && await attempt(() => del(path(s)), { failed: "Not deleted" })) draw(); } }, "Delete")));
    };
    const draw = () => showLoaded(out, "Skills", async () => { const { skills = [] } = await get("/rpc/v1/skills"); return skills.length ? skills.map(item) : small("No skills yet."); });
    fill(body, row(lead("Write down once how something is done. A bot reads it when a task needs it."), h("button", { class: "btn btn-sm btn-accent", onclick: () => edit(null) }, "+ Skill")), out);
    draw();
  },
};
