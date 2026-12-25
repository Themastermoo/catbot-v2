// The clock beside Send: words written now, sent at a chosen time; and what still waits.
import { h, fill } from "../dom.js";
import { get, post, del, id } from "../api.js";
import { openMenu, openDialog, attempt, toast } from "../dialogs.js";
import { shortWhen, toLocalInput } from "../words.js";
import { toolButton } from "./composer.js";

/** In an hour; tonight at 8 while that is ahead; tomorrow at 9. */
export function quickTimes(now = new Date()) {
  const at = (days, hour) => { const d = new Date(now); d.setDate(d.getDate() + days); d.setHours(hour, 0, 0, 0); return d; };
  const list = [["In an hour", new Date(now.getTime() + 3.6e6)]];
  if (at(0, 20) > now) list.push(["Tonight at 8", at(0, 20)]);
  list.push(["Tomorrow at 9", at(1, 9)]);
  return list;
}

/** `target()` answers `{ bot_id, thread_id }`; `take()` the words in the box; `clear()` empties it. */
export function createLater({ target, take, clear }) {
  const line = h("div", { class: "later-line", hidden: true });
  let items = [];

  const schedule = async (when) => {
    const text = take().trim();
    if (!text) return void toast("Write the message first, then choose when to send it.");
    if (!(when > new Date())) return void toast("Choose a time that is still ahead.", "error");
    const done = await attempt(() => post("/rpc/v1/scheduled-messages", { ...target(), text, at: when.toISOString() }), { failed: "Not scheduled" });
    if (done) { clear(); toast(`This message goes out ${shortWhen(when)}.`); refresh(); }
  };
  const own = () => {
    const input = h("input", { type: "datetime-local", value: toLocalInput(new Date(Date.now() + 3.6e6)), "aria-label": "When" });
    const d = openDialog({ title: "Send later", body: [h("label", null, h("span", null, "When (this computer's clock)"), input)], actions: [h("button", { class: "btn btn-accent", onclick: () => { d.close(); schedule(new Date(input.value)); } }, "Schedule")] });
  };
  const button = toolButton(["M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18", "M12 7v5l3 2"], "Send later", () =>
    openMenu(button, [...quickTimes().map(([label, when]) => ({ label: `${label} (${shortWhen(when)})`, run: () => schedule(when) })), { label: "Choose a time…", run: own }]));

  const show = () => openDialog({
    title: "Messages that wait", width: 520,
    body: items.map((m) => h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, shortWhen(m.at)), h("button", { class: "btn btn-sm btn-danger", onclick: async (e) => { const card = e.currentTarget.closest(".card"); if (await attempt(() => del(`/rpc/v1/scheduled-messages/${id(m.id)}`), { button: e.currentTarget })) { card.remove(); refresh(); } } }, "Cancel it")), h("div", { class: "plain" }, m.text))),
  });

  async function refresh() {
    const { thread_id } = target();
    try {
      const r = await get("/rpc/v1/scheduled-messages");
      items = (r.messages || r.scheduled_messages || r.items || []).filter((m) => m.thread_id === thread_id && (!m.state || m.state === "waiting" || m.state === "failed"));
    } catch (e) {
      items = [];
      button.hidden = e.missing;
    }
    line.hidden = !items.length;
    fill(line, items.length ? h("button", { class: "btn btn-sm", onclick: show }, `🕑 Scheduled · ${items.length}`) : null);
  }
  return { button, line, refresh };
}
