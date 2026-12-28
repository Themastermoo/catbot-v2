// Updates with rollback, scrubbed crash reports, and Guided Tour launcher.
import { h, fill } from "../dom.js";
import { get, post, del, id, hasDeviceKey } from "../api.js";
import { attempt, confirmDialog, showLoaded, toast } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { startTour } from "../tour.js";
import { lead, card, row, small, pill } from "./parts.js";

export const recoveryPanel = {
  id: "recovery",
  group: "Catbot",
  icon: "🛟",
  title: "Updates & Recovery",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body,
      lead("Take pre-upgrade snapshots, roll back safely (today's database is always preserved aside), inspect scrubbed crash reports, or replay the guided tour."),
      card(
        row(
          h("strong", null, "Guided Tour"),
          h("button", { class: "btn btn-sm btn-accent", onclick: () => startTour(true) }, "▶ Replay Tour")),
        small("Walk through the Fences workspace, Teams, Projects, Studio switch, and Remote Door.")),
      out);

    if (hasDeviceKey()) {
      fill(out, card(small("Snapshots, rollback, and crash reports are managed on the home computer.")));
      return;
    }

    const reload = () => showLoaded(out, "Updates & Recovery", async () => {
      const [upd, cr] = await Promise.all([get("/rpc/v1/updates"), get("/rpc/v1/crashes")]);
      const snaps = upd.snapshots || [];
      const crashes = cr.crashes || [];
      return [
        card(
          row(
            h("strong", null, `Catbot V2 v${upd.version} (${upd.os}/${upd.arch})`),
            pill(upd.settled ? `Settled ${shortWhen(upd.settled.settled_at)}` : "Starting", "ok")),
          h("div", { class: "card-row wrap" },
            h("button", {
              class: "btn btn-sm btn-accent",
              onclick: (e) => attempt(async () => {
                await post("/rpc/v1/updates/snapshot", { note: "Manual snapshot from Settings" });
                toast("Saved rollback snapshot.");
                reload();
              }, { button: e.currentTarget, failed: "Could not create snapshot" }),
            }, "📸 Save Rollback Snapshot")),
          snaps.length
            ? h("div", { class: "stack" }, ...snaps.map((s) => h("div", { class: "card-row" },
              h("div", { class: "grow" },
                h("strong", null, `${s.id} (v${s.version})`),
                small(`${s.note || "Snapshot"} · ${shortWhen(s.created_at)} · bin=${s.has_binary ? "yes" : "no"} · db=${s.has_db ? "yes" : "no"}`)),
              h("button", {
                class: "btn btn-sm",
                onclick: async (e) => {
                  if (!await confirmDialog(`Roll back to ${s.id}?`, "Restores the saved binary. Today's chats stay untouched unless you choose DB rollback via scripts/go-back.sh.", "Restore binary")) return;
                  const r = await attempt(() => post("/rpc/v1/updates/rollback", { snapshot_id: s.id, restore_db: false }), { button: e.currentTarget, failed: "Rollback failed" });
                  if (r?.ok) toast("Snapshot restored. Quit Catbot V2 from the tray and relaunch.");
                },
              }, "↺ Restore"))))
            : small("No rollback snapshots yet. Click Save Rollback Snapshot before testing major upgrades.")),
        card(
          row(
            h("strong", null, `Crash Reports (${crashes.length})`),
            crashes.length ? h("button", {
              class: "btn btn-sm btn-danger",
              onclick: (e) => attempt(async () => { await del("/rpc/v1/crashes"); reload(); }, { button: e.currentTarget, failed: "Could not clear" }),
            }, "Clear all") : null),
          crashes.length
            ? h("div", { class: "stack" }, ...crashes.map((c) => h("div", { class: "card" },
              row(h("strong", null, `${c.id} · v${c.version}`), small(shortWhen(c.occurred_at))),
              small(c.location || ""),
              h("pre", { class: "mono" }, c.message || ""),
              h("div", { class: "card-row" },
                h("button", {
                  class: "btn btn-sm",
                  onclick: () => navigator.clipboard?.writeText(JSON.stringify(c, null, 2)).then(() => toast("Copied scrubbed crash report.")),
                }, "📋 Copy"),
                h("button", {
                  class: "btn btn-sm",
                  onclick: (e) => attempt(async () => { await del(`/rpc/v1/crashes/${id(c.id)}`); reload(); }, { button: e.currentTarget, failed: "Could not dismiss" }),
                }, "Dismiss")))))
            : small("No crash reports recorded.")),
      ];
    });
    reload();
  },
};
