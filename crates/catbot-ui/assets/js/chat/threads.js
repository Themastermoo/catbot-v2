// A bot's chats: find, open, rename, file away, make Main, delete. Opens over the messages.
import { h, reconcile, fill, options } from "../dom.js";
import { state, watch, botName } from "../store.js";
import { get, patch, del, id } from "../api.js";
import { openMenu, promptDialog, confirmDialog, attempt } from "../dialogs.js";
import { shortWhen } from "../words.js";

export function createThreadList({ open, reload, create }) {
  let query = "";
  let found = null; // answers of a search in the words
  let everyBot = false;
  let run = 0;
  let timer = 0;
  const box = h("div", { class: "thread-drawer", hidden: true, role: "dialog", "aria-label": "Chats" });
  const input = h("input", { type: "search", class: "filter-input", placeholder: "Search chats and their words…", "aria-label": "Search chats", oninput: () => { query = input.value.trim(); clearTimeout(timer); timer = setTimeout(search, 250); draw(); } });
  const list = h("div", { class: "thread-list" });
  const all = h("select", { "aria-label": "Where to search", onchange: () => { everyBot = all.value === "all"; draw(); } }, options([["bot", "This bot"], ["all", "All bots"]], "bot"));
  box.append(h("div", { class: "card-row" }, input, all, h("button", { class: "btn btn-sm", onclick: () => { hide(); create(); } }, "+ New"), h("button", { class: "icon-btn", "aria-label": "Close the chats", onclick: () => hide() }, "✕")), list);
  box.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.stopPropagation(); hide(); } });

  async function search() {
    const mine = ++run;
    if (query.length < 2) { found = null; return draw(); }
    try {
      const r = await get(`/rpc/v1/chats/search?q=${id(query)}`);
      if (mine === run) found = r.results || r.hits || r.items || [];
    } catch { if (mine === run) found = null; }
    draw();
  }

  const change = (t, body) => attempt(async () => { await patch(`/rpc/v1/threads/${id(t.thread_id)}`, body); await reload(); }, { failed: "Could not change this chat" });
  const folders = () => [...new Set(state.threads.map((t) => t.folder).filter(Boolean))].sort();
  const menu = (t) => (e) => {
    e.stopPropagation();
    const at = e.currentTarget;
    openMenu(at, [
      { label: "Rename…", run: async () => { const title = await promptDialog("Rename chat", t.title); if (title) change(t, { title }); } },
      { label: t.main ? "This is the Main chat" : "Make it the Main chat", disabled: t.main, run: () => change(t, { main: true }) },
      { label: "Put in a folder…", run: () => openMenu(at, [
        ...folders().map((f) => ({ label: f, checked: t.folder === f, run: () => change(t, { folder: f }) })),
        { label: "New folder…", run: async () => { const f = await promptDialog("New folder", "", { yes: "Put it there" }); if (f) change(t, { folder: f }); } },
        ...(t.folder ? [{ label: "Out of its folder", run: () => change(t, { folder: "" }) }] : []),
      ]) },
      { label: t.archived ? "Back from the archive" : "Archive", run: () => change(t, { archived: !t.archived }) },
      null,
      { label: "Delete…", danger: true, run: async () => {
        if (await confirmDialog("Delete this chat?", `"${t.title}" and all its messages go away for good. Archive keeps them.`, "Delete")) attempt(async () => { await del(`/rpc/v1/threads/${id(t.thread_id)}`); await reload(true); }, { failed: "Could not delete this chat" });
      } },
    ]);
  };

  const row = (t) => h("div", { class: `thread-row ${t.thread_id === state.activeThreadId ? "active" : ""}` },
    h("button", { class: "thread-open", "aria-current": t.thread_id === state.activeThreadId ? "true" : null, onclick: () => { hide(); open(t.bot_id, t.thread_id); } },
      h("span", { class: "thread-title" }, t.main ? h("span", { class: "chief-star", title: "Main chat" }, "★ ") : null, t.title || "Chat"),
      h("span", { class: "mono" }, t.draft ? `Draft: ${t.draft.slice(0, 40)}` : shortWhen(t.updated_at))),
    state.turns.some((x) => x.thread_id === t.thread_id) ? h("span", { class: "pill pill-ok" }, "working") : null,
    state.asks.some((x) => x.thread_id === t.thread_id) ? h("span", { class: "pill pill-warn" }, "asks") : null,
    h("button", { class: "icon-btn", "aria-label": `More for ${t.title}`, "aria-haspopup": "menu", onclick: menu(t) }, "⋯"));

  function draw() {
    if (box.hidden) return;
    const q = query.toLowerCase();
    const mine = state.threads.filter((t) => !q || (t.title || "").toLowerCase().includes(q));
    const order = (a, b) => Number(b.main) - Number(a.main) || String(b.updated_at).localeCompare(String(a.updated_at));
    const groups = [
      ["", mine.filter((t) => !t.archived && !t.folder)],
      ...folders().map((f) => [`📁 ${f}`, mine.filter((t) => !t.archived && t.folder === f)]),
      ["Archive", mine.filter((t) => t.archived)],
    ].filter(([, l]) => l.length);
    const items = [];
    for (const [name, l] of everyBot ? [] : groups) {
      if (name === "Archive" && !q) { items.push({ archive: l.sort(order) }); continue; }
      if (name) items.push({ head: name });
      items.push(...l.sort(order));
    }
    const hits = (found || []).filter((r) => everyBot || r.bot_id === state.activeBot);
    if (hits.length) items.push({ head: "In the words" }, ...hits.map((hit, n) => ({ hit, n })));
    reconcile(list, items, (i) => (i.head ? `h-${i.head}` : i.archive ? "archive" : i.hit ? `s-${i.n}` : i.thread_id),
      (i) => JSON.stringify([i, i.thread_id === state.activeThreadId, state.turns.some((x) => x.thread_id === i.thread_id), state.asks.some((x) => x.thread_id === i.thread_id)]),
      (i, old) => {
        if (i.head) return h("div", { class: "thread-head" }, i.head);
        if (i.archive) return h("details", { open: old?.open }, h("summary", { class: "thread-head" }, `Archive (${i.archive.length})`), i.archive.map(row));
        if (i.hit) return h("button", { class: "thread-hit", onclick: () => { hide(); open(i.hit.bot_id, i.hit.thread_id); } }, h("strong", null, `${botName(i.hit.bot_id)} · ${i.hit.title || "Chat"}`), h("span", { class: "mono" }, i.hit.snippet || i.hit.text || ""));
        return row(i);
      });
    if (!items.length) fill(list, h("div", { class: "mono" }, q ? `Nothing matches "${query}".` : "No chats yet."));
  }
  watch(["threads", "activeThreadId", "turns", "asks", "bots"], draw);

  let before = null;
  const hide = () => { box.hidden = true; before?.focus({ preventScroll: true }); };
  return {
    box,
    toggle() {
      if (!box.hidden) return hide();
      before = document.activeElement;
      box.hidden = false;
      draw();
      input.focus();
    },
  };
}
