// What a turn changed in the bot's folder, and taking it back or putting it back.
import { h } from "../dom.js";
import { get, post, id } from "../api.js";
import { openDialog, showLoaded, attempt, confirmDialog, toast } from "../dialogs.js";
import { shortWhen } from "../words.js";

const fileLine = (f) => (typeof f === "string" ? f : `${String(f.how || "changed").padEnd(8)} ${f.path}${f.added != null ? `  +${f.added} −${f.removed || 0}` : ""}`);

export function openChanges(threadId) {
  const path = `/rpc/v1/threads/${id(threadId)}/checkpoints`;
  const body = h("div", { class: "dialog-body" });
  const draw = () => showLoaded(body, "Undo", async () => {
    const { checkpoints = [] } = await get(path);
    if (!checkpoints.length) return h("div", { class: "mono" }, "No turn in this chat changed a file yet.");
    const turn = async (c, what, button) => {
      const undo = what === "undo";
      if (undo && !(await confirmDialog("Undo what this turn changed?", `Its files in ${c.workspace_dir} go back to how they were before it. Files that changed again since stay as they are.`, "Undo"))) return;
      const r = await attempt(() => post(`${path}/${id(c.id)}/${what}`), { button, failed: undo ? "Could not undo" : "Could not put it back" });
      if (!r) return;
      toast(r.kept?.length ? `Done. Left alone, because they changed again since: ${r.kept.join(", ")}` : undo ? "The files are as they were before that turn." : "The turn's changes are back.");
      draw();
    };
    return [...checkpoints].sort((a, b) => b.id - a.id).map((c) => {
      const patch = h("pre", { class: "ask-detail", tabindex: "0" });
      return h("div", { class: "card" },
        h("div", { class: "card-row" }, h("strong", null, shortWhen(c.created_at)), c.undone ? h("span", { class: "pill pill-muted" }, "undone") : null,
          c.undone ? h("button", { class: "btn btn-sm", onclick: (e) => turn(c, "redo", e.currentTarget) }, "↷ Put it back") : h("button", { class: "btn btn-sm btn-danger", onclick: (e) => turn(c, "undo", e.currentTarget) }, "↶ Undo this")),
        h("div", { class: "mono" }, c.workspace_dir),
        c.files?.length ? h("pre", { class: "ask-detail" }, c.files.map(fileLine).join("\n")) : null,
        h("details", { ontoggle: async (e) => {
          if (!e.target.open || patch.textContent) return;
          try { patch.textContent = (await get(`${path}/${id(c.id)}/patch`)).patch || "(nothing in words: a picture or another binary file)"; } catch (x) { patch.textContent = x.message; }
        } }, h("summary", null, "Every change"), patch));
    });
  });
  openDialog({ title: "What the turns changed", width: 560, body: [body] });
  draw();
}
