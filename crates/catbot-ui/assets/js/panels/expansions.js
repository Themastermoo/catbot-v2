// Expansion Manager Settings panel: install/register, start, stop, restart, and open out-of-process studios.
import { h, fill } from "../dom.js";
import { get, post, del, id } from "../api.js";
import { attempt, confirmDialog, showLoaded, toast } from "../dialogs.js";
import { lead, card, row, small, pill, form } from "./parts.js";

export const expansionsPanel = {
  id: "expansions",
  group: "Tools",
  icon: "🧩",
  title: "Expansions",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body,
      lead("Install and manage out-of-process expansions (Studio V2, 3D Modeling Studio, CAD Studio, Music Studio). Every expansion stays isolated on 127.0.0.1 with its own server-side key."),
      out);

    const reload = () => showLoaded(out, "Expansions", async () => {
      const res = await get("/rpc/v1/expansions/managed");
      const list = res.expansions || [];
      return [
        ...list.map((ex) => card(
          row(
            h("strong", null, `${ex.icon || "🧩"} ${ex.name}`),
            pill(ex.online ? "ONLINE" : ex.managed_running ? "STARTING" : "OFFLINE", ex.online ? "ok" : "muted")),
          ex.description ? small(ex.description) : null,
          small(`${ex.endpoint} · /x/${ex.id}/${ex.ui_path || "desk"}${ex.command ? ` · cmd: ${ex.command}` : ""}`),
          h("div", { class: "card-row wrap" },
            h("a", { class: "btn btn-sm btn-accent", href: `/x/${id(ex.id)}/${ex.ui_path || "desk"}`, target: "_blank", rel: "noopener" }, "↗ Open UI"),
            !ex.builtin && ex.command ? h("button", {
              class: "btn btn-sm",
              onclick: (e) => attempt(async () => { await post(`/rpc/v1/expansions/managed/${id(ex.id)}/start`); toast(`Started ${ex.name}.`); reload(); }, { button: e.currentTarget, failed: "Could not start" }),
            }, "▶ Start") : null,
            !ex.builtin && ex.managed_running ? h("button", {
              class: "btn btn-sm",
              onclick: (e) => attempt(async () => { await post(`/rpc/v1/expansions/managed/${id(ex.id)}/stop`); toast(`Stopped ${ex.name}.`); reload(); }, { button: e.currentTarget, failed: "Could not stop" }),
            }, "■ Stop") : null,
            !ex.builtin ? h("button", {
              class: "btn btn-sm btn-danger",
              onclick: async (e) => {
                if (!await confirmDialog(`Remove "${ex.name}"?`, "Stops its managed process and unregisters its /x/ route.", "Remove")) return;
                await attempt(async () => { await del(`/rpc/v1/expansions/managed/${id(ex.id)}`); reload(); }, { button: e.currentTarget, failed: "Could not remove" });
              },
            }, "Uninstall") : null))),
        card(
          h("strong", null, "Install / Register New Expansion"),
          form([
            h("label", null, h("span", null, "ID (lowercase, e.g. cad-studio)"), h("input", { type: "text", name: "id", required: true, placeholder: "cad-studio" })),
            h("label", null, h("span", null, "Display name"), h("input", { type: "text", name: "name", required: true, placeholder: "CAD Studio" })),
            h("label", null, h("span", null, "Loopback URL"), h("input", { type: "url", name: "endpoint", required: true, placeholder: "http://127.0.0.1:8801" })),
            h("label", null, h("span", null, "UI entry path"), h("input", { type: "text", name: "ui_path", value: "desk" })),
            h("label", null, h("span", null, "Launch command (optional)"), h("input", { type: "text", name: "command", placeholder: "/path/to/expansion-bin" })),
            h("label", null, h("span", null, "Working directory (optional)"), h("input", { type: "text", name: "working_dir", placeholder: "/home/user/Projects/..." })),
            h("label", null, h("span", null, "Description (optional)"), h("input", { type: "text", name: "description", placeholder: "Parametric 3D CAD workspace" })),
          ], "Register Expansion", async (v) => {
            await post("/rpc/v1/expansions/managed", {
              id: v.id.trim().toLowerCase(),
              name: v.name.trim(),
              endpoint: v.endpoint.trim(),
              ui_path: v.ui_path.trim() || "desk",
              command: v.command.trim(),
              working_dir: v.working_dir.trim(),
              description: v.description.trim(),
            });
            reload();
          }, { done: "Expansion registered." })),
      ];
    });
    reload();
  },
};
