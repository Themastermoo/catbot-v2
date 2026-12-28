// Optional per-bot command sandbox settings (bubblewrap / bwrap). Off by default.
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, put, id, hasDeviceKey } from "../api.js";
import { attempt, showLoaded, toast } from "../dialogs.js";
import { lead, card, row, small, pill, toggle } from "./parts.js";

export const sandboxPanel = {
  id: "sandbox",
  group: "Catbot",
  icon: "🛡",
  title: "Command Sandbox",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body,
      lead("Optional OS-level bubblewrap (bwrap) cage for bot shell commands. Off by default — enable globally or only for specific bots."),
      out);

    if (hasDeviceKey()) {
      fill(out, card(small("Sandbox settings can only be changed on the home computer.")));
      return;
    }

    const reload = () => showLoaded(out, "Command Sandbox", async () => {
      const { policy: p } = await get("/rpc/v1/sandbox");
      const modes = p.bot_modes || {};
      const saveGlobal = (patch) => attempt(async () => {
        await put("/rpc/v1/sandbox", patch);
        toast("Sandbox policy updated.");
        reload();
      }, { failed: "Could not save sandbox policy" });

      return [
        card(
          row(
            h("strong", null, "Bubblewrap Backend"),
            pill(p.backend_available ? "READY" : "NOT INSTALLED", p.backend_available ? "ok" : "warn")),
          small(p.backend_available
            ? `Using ${p.backend_path}. Sandboxed commands get read-only system libs, read-write access only to their assigned workspace/project folders, and a private /tmp.`
            : "Install bubblewrap (sudo apt install bubblewrap) to enable command sandboxing.")),
        card(
          h("strong", null, "Default Policy (Off by Default)"),
          toggle("Sandbox bot shell commands globally", Boolean(p.global_enabled), (global_enabled) => saveGlobal({ global_enabled })),
          toggle("Isolate network & block Catbot Home Door (--unshare-net)", Boolean(p.block_network), (block_network) => saveGlobal({ block_network })),
          small("Blocking network also blocks 127.0.0.1 inside the sandbox so a sandboxed bot cannot reach Catbot's local Home Door.")),
        card(
          h("strong", null, "Per-Bot Overrides"),
          small("Override the global default for individual bots (e.g., keep Chief unrestricted while sandboxing a research bot)."),
          ...state.bots.map((b) => {
            const cur = modes[b.bot_id] || "inherit";
            return row(
              h("strong", null, `${b.name} (@${b.bot_id})`),
              h("select", {
                value: cur,
                onchange: (e) => attempt(async () => {
                  await put(`/rpc/v1/sandbox/bots/${id(b.bot_id)}`, { mode: e.target.value });
                  toast(`Sandbox for ${b.name}: ${e.target.value}`);
                }, { failed: "Could not update bot sandbox" }),
              },
              h("option", { value: "inherit", selected: cur === "inherit" }, "Inherit global"),
              h("option", { value: "on", selected: cur === "on" }, "Always sandbox"),
              h("option", { value: "off", selected: cur === "off" }, "Never sandbox")));
          })),
      ];
    });
    reload();
  },
};
