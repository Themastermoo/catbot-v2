// The "Modules" Fence card: independently install, toggle, start/stop, and update standalone
// companion modules (like Catbot PitCrew or Studio V2) without rebuilding or restarting Catbot V2.
import { h, fill } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post, del, id, hasDeviceKey } from "./api.js";
import { attempt, confirmDialog, toast } from "./dialogs.js";
import { shortWhen } from "./words.js";

let addOpen = false;
let busyId = null;

function onlineCount() {
  return (state.modules?.installed || []).filter((m) => m.online).length;
}

export const modulesWidget = {
  id: "modules",
  icon: "🧩",
  short: "Modules",
  title: () => "Modules",
  badge: () => {
    const installed = state.modules?.installed || [];
    if (!installed.length) return "";
    return `${onlineCount()}/${installed.length}`;
  },
  onOpen() {
    load("modules");
  },
  mount(body) {
    const draw = () => {
      const data = state.modules || { installed: [], available: [], projects_dir: "~/Projects" };
      const installed = data.installed || [];
      const available = data.available || [];
      const remote = hasDeviceKey();

      const folderInput = h("input", {
        type: "text",
        class: "filter-input grow",
        placeholder: `${data.projects_dir || "~/Projects"}/MyModule`,
        "aria-label": "Module folder path",
      });

      const addForm = addOpen
        ? h("form", {
          class: "card",
          onsubmit: (e) => {
            e.preventDefault();
            const path = folderInput.value.trim();
            if (!path) return;
            attempt(async () => {
              await post("/rpc/v1/modules/install", { path, build_if_missing: true });
              folderInput.value = "";
              addOpen = false;
              await load("modules", "workspaces", "localModels");
              toast("Module installed.");
            }, { failed: "Could not install module" });
          },
        },
        h("strong", null, "Install module from folder"),
        h("div", { class: "mono" }, "Point to any folder containing a catbot-module.json manifest."),
        h("div", { class: "card-row" },
          folderInput,
          h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "Install"),
          h("button", { class: "btn btn-sm", type: "button", onclick: () => { addOpen = false; draw(); } }, "Cancel")))
        : null;

      fill(body,
        h("div", { class: "card-row wrap" },
          h("button", {
            class: "btn btn-sm",
            onclick: (e) => attempt(() => load("modules"), { button: e.currentTarget, failed: "Could not refresh modules" }),
          }, "↻ Refresh"),
          !remote ? h("button", {
            class: "btn btn-sm btn-accent",
            onclick: () => { addOpen = !addOpen; draw(); },
          }, addOpen ? "× Close" : "+ Install Module") : null,
          h("span", { class: "mono" }, "Updates rebuild & hot-swap only that module.")),
        addForm,
        installed.length
          ? h("div", { class: "stack" }, ...installed.map((m) => {
            const isBusy = busyId === m.id;
            const statusText = isBusy
              ? "UPDATING…"
              : !m.enabled
                ? "DISABLED"
                : m.online
                  ? "ONLINE"
                  : m.managed_running
                    ? "STARTING"
                    : "OFFLINE";
            const statusCls = isBusy
              ? "pill-warn"
              : !m.enabled
                ? "pill-muted"
                : m.online
                  ? "pill-ok"
                  : "pill-warn";
            const metaParts = [
              m.git_rev ? `git:${m.git_rev}` : "",
              m.endpoint || "",
              m.last_updated ? `updated ${shortWhen(m.last_updated)}` : "",
            ].filter(Boolean);

            return h("div", { class: "card" },
              h("div", { class: "card-row" },
                h("strong", null, `${m.icon || "🧩"} ${m.name}`),
                h("span", { class: `pill ${statusCls}` }, statusText)),
              m.description ? h("div", { class: "mono" }, m.description) : null,
              metaParts.length ? h("div", { class: "mono" }, metaParts.join(" · ")) : null,
              h("div", { class: "card-row wrap" },
                m.enabled ? h("a", {
                  class: "btn btn-sm btn-accent",
                  href: `/x/${id(m.id)}/${m.ui_path || "desk"}`,
                  target: "_blank",
                  rel: "noopener",
                }, "↗ Desk") : null,
                !remote && m.build_command ? h("button", {
                  class: "btn btn-sm",
                  disabled: isBusy,
                  title: `Rebuild & hot-restart ${m.name} without restarting Catbot V2 (${m.build_command})`,
                  onclick: async (e) => {
                    busyId = m.id;
                    draw();
                    try {
                      const r = await attempt(() => post(`/rpc/v1/modules/${id(m.id)}/update`, { pull_git: true }), {
                        button: e.currentTarget,
                        failed: `Could not update ${m.name}`,
                      });
                      if (r?.ok) {
                        const rev = r.update?.git_rev ? ` (${r.update.git_rev})` : "";
                        toast(`${m.name} updated${rev}${r.online ? " & restarted live" : ""}.`);
                        await load("modules", "workspaces", "localModels");
                      }
                    } finally {
                      busyId = null;
                      draw();
                    }
                  },
                }, isBusy ? "Updating…" : "↻ Update") : null,
                !remote && !m.builtin ? h("button", {
                  class: "btn btn-sm",
                  disabled: isBusy,
                  onclick: (e) => attempt(async () => {
                    await post(`/rpc/v1/modules/${id(m.id)}/toggle`, { enabled: !m.enabled });
                    await load("modules", "workspaces", "localModels");
                    toast(`${m.name} ${m.enabled ? "disabled" : "enabled"}.`);
                  }, { button: e.currentTarget, failed: "Could not toggle module" }),
                }, m.enabled ? "Disable" : "Enable") : null,
                !remote && m.enabled && !m.builtin && m.command ? (m.online
                  ? h("button", {
                    class: "btn btn-sm",
                    disabled: isBusy,
                    onclick: (e) => attempt(async () => {
                      await post(`/rpc/v1/modules/${id(m.id)}/stop`);
                      await load("modules", "workspaces", "localModels");
                      toast(`Stopped ${m.name}.`);
                    }, { button: e.currentTarget, failed: "Could not stop" }),
                  }, "■ Stop")
                  : h("button", {
                    class: "btn btn-sm",
                    disabled: isBusy,
                    onclick: (e) => attempt(async () => {
                      await post(`/rpc/v1/modules/${id(m.id)}/start`);
                      await load("modules", "workspaces", "localModels");
                      toast(`Started ${m.name}.`);
                    }, { button: e.currentTarget, failed: "Could not start" }),
                  }, "▶ Start")) : null,
                !remote && !m.builtin ? h("button", {
                  class: "btn btn-sm btn-danger",
                  disabled: isBusy,
                  onclick: async (e) => {
                    if (!await confirmDialog(`Uninstall "${m.name}" from Catbot?`, "Stops it and removes it from the Modules list (files on disk stay untouched).", "Uninstall")) return;
                    await attempt(async () => {
                      await del(`/rpc/v1/modules/${id(m.id)}`);
                      await load("modules", "workspaces", "localModels");
                      toast(`Removed ${m.name}.`);
                    }, { button: e.currentTarget, failed: "Could not uninstall" });
                  },
                }, "Remove") : null));
          }))
          : h("div", { class: "mono" }, "No modules installed yet."),
        available.length && !remote
          ? h("div", { class: "stack" },
            h("strong", null, `Available in ${data.projects_dir || "~/Projects"}`),
            ...available.map((a) => h("div", { class: "card" },
              h("div", { class: "card-row" },
                h("strong", null, `${a.icon || "🧩"} ${a.name}`),
                h("span", { class: "pill pill-muted" }, a.git_rev ? `git:${a.git_rev}` : "local")),
              a.description ? h("div", { class: "mono" }, a.description) : null,
              h("div", { class: "mono" }, `${a.path} · ${a.endpoint}`),
              h("div", { class: "card-row" },
                h("button", {
                  class: "btn btn-sm btn-accent",
                  onclick: (e) => attempt(async () => {
                    await post("/rpc/v1/modules/install", { path: a.path, build_if_missing: true });
                    await load("modules", "workspaces", "localModels");
                    toast(`Installed ${a.name}.`);
                  }, { button: e.currentTarget, failed: `Could not install ${a.name}` }),
                }, "+ Install")))))
          : null);
    };
    watch("modules", draw);
    draw();
  },
};
