// The Chief of Staff's box: who it is, one press from its chat, and changing it.
import { h, fill } from "./dom.js";
import { state, set, watch, botById, engineById, botMood } from "./store.js";
import { put } from "./api.js";
import { botMark } from "./mascots.js";
import { attempt } from "./dialogs.js";

let choosing = false;
let box = null;
const button = h("button", { class: "btn btn-sm", title: "Choose the Chief of Staff", "aria-label": "Choose the Chief of Staff", onclick: () => { choosing = !choosing; draw(); } }, "⇄");

function picker() {
  return h("div", { class: "chief-picker-row" },
    h("select", { "aria-label": "Chief of Staff", value: state.chiefBotId || "", onchange: (e) => attempt(async () => {
      const r = await put("/rpc/v1/chief", { bot_id: e.target.value || null });
      choosing = false;
      set({ chiefBotId: r.chief_bot_id || null });
      draw();
    }, { failed: "The Chief did not change" }) },
    h("option", { value: "" }, "— No Chief of Staff —"), state.bots.map((b) => h("option", { value: b.bot_id }, `${b.name}${b.title ? ` — ${b.title}` : ""}`))),
    choosing ? h("button", { class: "btn btn-sm", onclick: () => { choosing = false; draw(); } }, "Done") : null);
}

function draw() {
  if (!box) return;
  button.textContent = choosing ? "Close" : "⇄";
  const chief = botById(state.chiefBotId);
  const active = chief && state.chatMode === "bot" && chief.bot_id === state.activeBot;
  const engine = engineById(chief?.engine_id || "ollama");
  const sig = JSON.stringify([chief, active, choosing, engine?.name, chief && botMood(chief.bot_id), chief?.bot_id === state.justRepliedBot, state.bots.map((b) => [b.bot_id, b.name, b.title])]);
  if (box.__sig === sig) return;
  box.__sig = sig;
  fill(box,
    chief
      ? h("button", { class: `chief-spotlight ${active ? "active" : ""}`, title: `Chat with ${chief.name}`, data: { selectBot: chief.bot_id, catFollow: true } },
        botMark(chief, 40, botMood(chief.bot_id), chief.bot_id === state.justRepliedBot),
        h("span", { class: "chief-meta" },
          h("span", { class: "chief-name-row" }, h("span", { class: "chief-name" }, chief.name), h("span", { class: "chief-pill" }, "★ Chief")),
          h("span", { class: "chief-sub" }, chief.title || "Chief of Staff"),
          h("span", { class: "mono chief-model" }, `${engine?.name || chief.engine_id}${chief.model ? ` · ${chief.model}` : ""}`)))
      : h("div", { class: "chief-empty" }, h("div", { class: "mono" }, "No Chief of Staff yet."), picker()),
    chief && choosing ? picker() : null);
}

export const chiefWidget = {
  id: "chief", icon: "★", short: "Chief",
  title: () => "Chief of Staff",
  actions: () => button,
  mount(body) {
    box = body;
    watch(["bots", "chiefBotId", "engines", "activeBot", "chatMode", "turns", "asks", "justRepliedBot"], draw);
    draw();
  },
};
