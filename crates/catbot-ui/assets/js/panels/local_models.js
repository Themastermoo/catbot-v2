// Local Models Settings: keep_alive, click-to-warm-up, default Thinking off, and Ollama systemd tuning.
import { h, fill } from "../dom.js";
import { get, put, post, hasDeviceKey } from "../api.js";
import { attempt, showLoaded, toast } from "../dialogs.js";
import { lead, card, row, small, pill, toggle } from "./parts.js";

const KEEP_ALIVE_OPTIONS = [
  ["5m", "5 minutes (Ollama default)"],
  ["15m", "15 minutes"],
  ["30m", "30 minutes (Recommended)"],
  ["60m", "60 minutes"],
  ["-1", "Never unload (-1)"],
];

export const localModelsPanel = {
  id: "local-models",
  group: "AIs",
  icon: "⚡",
  title: "Local Models Settings",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body,
      lead("Control how Catbot V2 keeps local Ollama models warm and responsive. Full-precision KV cache is always preserved."),
      out);

    if (hasDeviceKey()) {
      fill(out, card(small("Local model settings can only be changed on the home computer.")));
      return;
    }

    const reload = () => showLoaded(out, "Local Models Settings", async () => {
      const data = await get("/rpc/v1/local-models/settings");
      const p = { keep_alive: "30m", prewarm_on_select: true, default_think_off: true, service_flash_attention: true, service_keep_alive: true, ...(data.prefs || {}) };
      const svc = data.service || {};
      const loaded = data.loaded_models || [];
      const ch = data.chauffeur || {};
      const chBots = p.chauffeur_bots || [];

      const save = (patch) => attempt(async () => {
        await put("/rpc/v1/local-models/settings", patch);
        toast("Local model settings saved.");
        reload();
      }, { failed: "Could not save local model settings" });

      const keepSelect = h("select", {
        "aria-label": "Keep model loaded",
        value: p.keep_alive,
        onchange: (e) => save({ keep_alive: e.target.value }),
      }, KEEP_ALIVE_OPTIONS.map(([v, label]) => h("option", { value: v, selected: p.keep_alive === v }, label)));

      return [
        card(
          row(
            h("strong", null, "🚘 QwenChauffer (Local Router & Team-of-Experts)"),
            pill(ch.online ? `ONLINE · ${(ch.mode || "router").toUpperCase()}` : "OFFLINE", ch.online ? "ok" : "warn")),
          small(`Standalone dual-GPU orchestrator at ${p.chauffeur_endpoint || "http://127.0.0.1:8802"} · ${chBots.length} bot${chBots.length === 1 ? "" : "s"} in Chauffeur mode. Flip any local bot with the button right on its bot card.`),
          h("div", { class: "card-row wrap" },
            h("a", { class: "btn btn-sm btn-accent", href: "/x/qwenchauffer/desk", target: "_blank", rel: "noopener" }, "↗ Open QwenChauffer Desk"),
            h("button", { class: "btn btn-sm", onclick: reload }, "↻ Refresh status"))),
        card(
          h("strong", null, "Catbot V2 Local Defaults"),
          h("label", { class: "card-row" },
            h("span", null, "Keep model loaded in VRAM (keep_alive)"),
            keepSelect),
          small("Leaves local models loaded between replies so you do not wait for a 20+ GB cold load every 5 minutes."),
          toggle("Pre-warm local model when clicking a bot", Boolean(p.prewarm_on_select), (prewarm_on_select) => save({ prewarm_on_select })),
          small("Quietly asks Ollama to load the bot's model while you are still typing your message."),
          toggle("Skip hidden thinking on local models by default", Boolean(p.default_think_off), (default_think_off) => save({ default_think_off })),
          small("Sends think: false unless a bot explicitly picks a Thinking level in Bot Settings — stops reasoning models from spending dozens of silent tokens on simple greetings.")),
        card(
          row(
            h("strong", null, "Ollama Service Tuning (systemd drop-in)"),
            pill(svc.active ? "Ollama active" : "Ollama inactive", svc.active ? "ok" : "warn")),
          row(
            small("Live service flags:"),
            pill(svc.flash_attention ? "Flash Attention ON" : "Flash Attention OFF", svc.flash_attention ? "ok" : "muted"),
            pill(svc.keep_alive ? `Keep-Alive ${svc.keep_alive}` : "Keep-Alive default (5m)", svc.keep_alive ? "ok" : "muted")),
          toggle("Enable Flash Attention (OLLAMA_FLASH_ATTENTION=1)", Boolean(p.service_flash_attention), (service_flash_attention) => save({ service_flash_attention })),
          toggle("Set Ollama service Keep-Alive to match above", Boolean(p.service_keep_alive), (service_keep_alive) => save({ service_keep_alive })),
          small("Full-precision KV cache is kept untouched (not lowered). Applying writes /etc/systemd/system/ollama.service.d/override.conf and restarts Ollama."),
          h("div", { class: "card-row wrap" },
            h("button", {
              class: "btn btn-sm btn-accent",
              onclick: (e) => attempt(async () => {
                await post("/rpc/v1/local-models/apply-ollama-service");
                toast("Applied Ollama drop-in and restarted Ollama!");
                reload();
              }, { button: e.currentTarget, failed: "Could not apply Ollama service settings" }),
            }, "⚡ Apply to Ollama Service"),
            h("button", {
              class: "btn btn-sm",
              onclick: () => navigator.clipboard?.writeText(data.apply_command || "").then(() => toast("Copied terminal command.")),
            }, "📋 Copy terminal command"))),
        card(
          row(
            h("strong", null, `Currently Loaded in Ollama (${loaded.length})`),
            h("button", { class: "btn btn-sm", onclick: reload }, "↻ Refresh")),
          loaded.length
            ? h("div", { class: "stack" }, ...loaded.map((m) => {
              const gb = m.size ? `${(m.size / 1e9).toFixed(1)} GB` : "";
              const vramPct = m.size && m.size_vram != null ? `${Math.round((m.size_vram / m.size) * 100)}% GPU` : "";
              return row(
                h("strong", null, m.name || m.model || "model"),
                small([gb, vramPct, m.context_length ? `ctx ${m.context_length}` : ""].filter(Boolean).join(" · ")));
            }))
            : small("No Ollama model is currently loaded in VRAM.")),
      ];
    });
    reload();
  },
};
