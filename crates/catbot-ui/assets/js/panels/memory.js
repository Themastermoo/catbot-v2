// The memory viewer: search the notes, read one, and follow its [[links]].
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, post, id } from "../api.js";
import { attempt, showLoaded, notReady } from "../dialogs.js";
import { showMarkdown } from "../chat/markdown.js";
import { botSelect, lead, row, small } from "./parts.js";

export const memoryPanel = {
  id: "memory", group: "Memory", icon: "🧠", title: "Memory",
  mount(body, { bank, path } = {}) {
    let past = [];
    let botId = state.activeBot;
    const find = h("input", { type: "search", class: "filter-input grow", placeholder: "Search your notes...", "aria-label": "Search your notes" });
    const list = h("div", { class: "stack" });
    const note = h("div", { class: "note", hidden: true });

    /** `[[People/Ada#Work]]` in a note: the note by that path, else by that name anywhere. */
    const follow = async (target, inBank) => {
      const want = target.split("#")[0].trim();
      if (!want) return;
      const file = /\.md$/i.test(want) ? want : `${want}.md`;
      try { return await open(inBank, file); } catch (e) { if (e.missing) return fill(note, notReady("Reading notes")); }
      const name = want.split("/").pop();
      try {
        const { hits = [] } = await get(`/rpc/v1/memory/search?bot_id=${id(botId)}&q=${id(name)}&limit=20`);
        const same = (s) => String(s || "").split("/").pop().replace(/\.md$/i, "").toLowerCase() === name.replace(/\.md$/i, "").toLowerCase();
        const hit = hits.find((x) => same(x.rel_path)) || hits.find((x) => same(x.title));
        if (hit) return await open(hit.bank_id, hit.rel_path);
      } catch { /* said below */ }
      const line = note.querySelector(".note-problem");
      if (line) line.textContent = `There is no note called "${want}".`;
    };
    async function open(inBank, notePath, back) {
      const n = await get(`/rpc/v1/memory/note?bank=${id(inBank)}&path=${id(notePath)}`);
      const at = { bank: n.bank || n.bank_id || inBank, path: n.path || n.rel_path || notePath };
      if (!back && note.__at) past.push(note.__at);
      note.__at = at;
      const words = h("div", { class: "md" });
      // The part between the dashes at the top is for programs.
      const text = String(n.text ?? n.content ?? n.body ?? "").replace(/^---\n[\s\S]{0,20000}?\n---\n/, "");
      showMarkdown(words, text, { notes: (t) => follow(t, at.bank) });
      note.hidden = false;
      list.hidden = true;
      fill(note, row(h("span", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", onclick: () => { const to = past.pop(); if (to) open(to.bank, to.path, true); else { note.hidden = true; note.__at = null; list.hidden = false; } } }, "← Back"), small(`${at.bank} / ${at.path}`))), h("div", { class: "note-problem problem", role: "alert" }), words,
        n.backlinks?.length ? h("div", null, small("Notes that point here:"), n.backlinks.map((b) => h("button", { class: "md-note", onclick: () => follow(typeof b === "string" ? b : b.path || b.rel_path, at.bank) }, typeof b === "string" ? b : b.title || b.path || b.rel_path))) : null);
      body.scrollTop = 0;
    }
    const search = () => {
      note.hidden = true;
      note.__at = null;
      past = [];
      list.hidden = false;
      const q = find.value.trim();
      if (!q) return fill(list, small("Type a word to search."));
      showLoaded(list, "Memory search", async () => {
        const { hits = [] } = await get(`/rpc/v1/memory/search?bot_id=${id(botId)}&q=${id(q)}&limit=40`);
        return hits.length ? hits.map((x) => h("button", { class: "thread-hit", onclick: () => attempt(() => open(x.bank_id, x.rel_path), { failed: "The note did not open" }) }, h("strong", null, x.title || x.rel_path), h("span", { class: "mono" }, `${x.bank_id} / ${x.rel_path}`), h("span", { class: "plain" }, x.snippet || x.summary))) : small(`Nothing about "${q}".`);
      });
    };
    fill(body, row(lead("The notes your bots read. You see here what the chosen bot may see."), h("button", { class: "btn btn-sm", title: "Reads the vaults again", onclick: (e) => attempt(() => post("/rpc/v1/memory/reindex"), { button: e.currentTarget, failed: "Not read", done: "Catbot reads the vaults again." }) }, "↻ Read the vaults again")),
      h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); search(); } }, find, botSelect(botId, (v) => { botId = v; if (find.value.trim()) search(); }), h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "Search")), list, note);
    if (path) attempt(() => open(bank || "codex", path), { failed: "The note did not open" });
  },
};
