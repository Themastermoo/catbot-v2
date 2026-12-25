// The task board: to do, doing, done. Drag a card, or use its menu.
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, post, patch, del, id } from "../api.js";
import { on } from "../events.js";
import { attempt, openDialog, openMenu, showLoaded } from "../dialogs.js";
import { showMarkdown } from "../chat/markdown.js";
import { botTag, botSelect, form, pill, lead } from "./parts.js";

const STATES = { waiting: "waits for another task", ready: "starts when its bot is free", working: "working", asking: "asks you something", paused: "paused", failed: "failed", cancelled: "cancelled" };
const COLUMNS = [["todo", "To do"], ["doing", "Doing"], ["done", "Done"]];

export const tasksPanel = {
  id: "tasks", group: "Team", icon: "🗂", title: "Task board",
  mount(body) {
    let tasks = [];
    const board = h("div", { class: "task-board" });
    const out = h("div");
    const change = async (t, c) => { if (await attempt(() => patch(`/rpc/v1/tasks/${id(t.id)}`, c), { failed: "Task not changed" })) refresh(); };
    const projects = () => state.projectEntries.filter((p) => p.project).map((p) => p.project);
    const edit = (t) => {
      const d = openDialog({ title: t ? "Change task" : "New task", body: [form([
        h("label", null, h("span", null, "Task"), h("input", { type: "text", name: "title", required: true, value: t?.title || "" })),
        h("label", null, h("span", null, "Notes"), h("textarea", { name: "notes", rows: "4", class: "filter-input", value: t?.notes || "" })),
        h("label", null, h("span", null, "Bot"), Object.assign(botSelect(t?.bot_id, null, "(nobody yet)"), { name: "bot_id" })),
        h("label", null, h("span", null, "Project"), h("select", { name: "project_id", value: t?.project_id || "" }, h("option", { value: "" }, "(none)"), projects().map((p) => h("option", { value: p.project_id }, p.name)))),
        h("label", null, h("span", null, "Starts after (optional)"), h("select", { name: "after", value: t?.after?.[0] || "" }, h("option", { value: "" }, "(at once)"), tasks.filter((x) => x !== t && x.status !== "done").map((x) => h("option", { value: x.id }, x.title)))),
      ], "Save", async (v) => {
        const task = { ...v, after: v.after ? [v.after, ...(t?.after || []).slice(1).filter((a) => a !== v.after)] : [], bot_id: v.bot_id || null, project_id: v.project_id || null };
        if (t) await patch(`/rpc/v1/tasks/${id(t.id)}`, task); else await post("/rpc/v1/tasks", { ...task, status: "todo" });
        d.close();
        refresh();
      }, { cancel: () => d.close() })] });
    };
    const result = (t) => { const box = h("div", { class: "md" }); showMarkdown(box, t.result); return h("details", { open: t.state === "asking" }, h("summary", null, t.state === "asking" ? "Its question" : "What came of it"), box); };
    const card = (t) => h("div", { class: "card task", draggable: "true", ondragstart: (e) => e.dataTransfer.setData("text/x-catbot-task", String(t.id)) },
      h("div", { class: "card-row" }, h("strong", null, t.title), h("button", { class: "icon-btn", "aria-label": `More for ${t.title}`, "aria-haspopup": "menu", onclick: (e) => openMenu(e.currentTarget, [
        { label: "Change…", run: () => edit(t) },
        ...(t.state === "working" || t.state === "ready" ? [{ label: "Pause", run: () => change(t, { state: "paused" }) }] : []), ...(t.state === "paused" || t.state === "failed" ? [{ label: t.state === "failed" ? "Try again" : "Go on", run: () => change(t, { status: "todo" }) }] : []), ...COLUMNS.filter(([s]) => s !== t.status).map(([s, l]) => ({ label: `Move to ${l}`, run: () => change(t, { status: s }) })), null,
        { label: "Delete", danger: true, run: async () => { if (await attempt(() => del(`/rpc/v1/tasks/${id(t.id)}`), { failed: "Task not deleted" })) refresh(); } },
      ]) }, "⋯")),
      t.notes ? h("div", { class: "plain" }, t.notes) : null, t.after?.length ? h("div", { class: "mono" }, `After: ${t.after.map((a) => tasks.find((x) => x.id === a)?.title || "a task that is gone").join(", ")}`) : null, t.result ? result(t) : null,
      h("div", { class: "chat-banner-row" }, t.bot_id ? botTag(t.bot_id) : null, STATES[t.state] && (t.bot_id || t.state !== "ready") ? pill(STATES[t.state], t.state === "asking" || t.state === "failed" ? "warn" : t.state === "working" ? "ok" : "muted") : null, t.thread_id ? h("button", { class: "btn btn-sm", data: { openThread: t.thread_id, botId: t.bot_id } }, "Open chat") : null));
    const draw = () => fill(board, COLUMNS.map(([status, label]) => {
      const mine = tasks.filter((t) => (t.status || "todo") === status);
      const col = h("section", { class: "task-col", "aria-label": label }, h("h4", { class: "panel-head-line" }, `${label} (${mine.length})`), mine.length ? mine.map(card) : h("div", { class: "mono" }, "Empty"));
      const ours = (e) => e.dataTransfer.types.includes("text/x-catbot-task");
      col.addEventListener("dragover", (e) => { if (ours(e)) { e.preventDefault(); col.classList.add("drop-here"); } });
      col.addEventListener("dragleave", () => col.classList.remove("drop-here"));
      col.addEventListener("drop", (e) => { if (!ours(e)) return; e.preventDefault(); col.classList.remove("drop-here"); const t = tasks.find((x) => String(x.id) === e.dataTransfer.getData("text/x-catbot-task")); if (t && t.status !== status) change(t, { status }); });
      return col;
    }));
    const refresh = () => get("/rpc/v1/tasks").then((r) => { tasks = r.tasks || []; draw(); }).catch(() => {});
    fill(body, out);
    showLoaded(out, "The task board", async () => { tasks = (await get("/rpc/v1/tasks")).tasks || []; draw(); return [h("div", { class: "card-row" }, lead("A task with a bot starts by itself, when its bot is free. One without a bot is yours."), h("button", { class: "btn btn-sm btn-accent", onclick: () => edit(null) }, "+ Task")), board]; });
    return on("task.changed", refresh);
  },
};
