// The menu under a bot's AI: the models of the AI it uses, how hard it thinks, the other AIs that
// are ready, and how much of the plan is used. A choice holds for all the bot's chats.
import { h, fill } from "../dom.js";
import { state, botOr, engineById } from "../store.js";
import { get, id } from "../api.js";
import { openDialog, attempt } from "../dialogs.js";
import { saveBot } from "../bot_store.js";
import { shortWhen } from "../words.js";
import { bar } from "../chat/context.js";
import { byHeading } from "./engines.js";
import { small } from "./parts.js";

const HINTS = { minimal: "Hardly thinks; fastest", low: "Thinks a little", medium: "Thinks a fair bit", high: "Thinks hard; slower", xhigh: "Thinks very hard; much slower", max: "As hard as it can; slowest" };
const cache = new Map();

/** Clear cached model list(s), e.g. after signing in or adding a key. */
export function clearModelsCache(engineId) {
  if (engineId) cache.delete(engineId);
  else cache.clear();
}

/** An AI's models: `{ models, from, error }`. `ask` asks the AI itself again. */
export async function modelsOf(engineId, ask = false) {
  if (!ask && cache.has(engineId)) return cache.get(engineId);
  let answer;
  try {
    answer = await get(`/rpc/v1/engines/${id(engineId)}/models${ask ? "?ask=1&again=1" : "?ask=1"}`);
  } catch (e) {
    answer = { models: engineById(engineId)?.models || [], from: "built-in", error: e.missing ? null : e.message };
  }
  answer.models = (answer.models || []).filter((m) => m.id);
  // Never stick a failed or fallback-only answer in memory so signing in immediately shows the real list.
  if (!answer.error && answer.from !== "built-in") cache.set(engineId, answer);
  else cache.delete(engineId);
  return answer;
}

export function limitRows(limits) {
  return limits.map((l) => h("div", { class: "limit" }, h("div", { class: "card-row" }, h("span", null, l.name), h("span", { class: "mono" }, `${Math.round(l.used_percent)}% used${l.resets_at ? ` · resets ${shortWhen(l.resets_at)}` : ""}`)), bar(l.used_percent)));
}

export function openModelMenu(_anchor, botId) {
  const body = h("div", { class: "dialog-body" });
  const d = openDialog({ title: `${botOr(botId).name}: AI and model`, width: 440, body: [body] });
  const choose = (changes) => attempt(async () => { await saveBot(botId, changes); await draw(); }, { failed: "Not changed" });
  let mine = 0;
  async function draw(ask) {
    const turn = ++mine;
    const bot = botOr(botId);
    const engineId = bot.engine_id || "ollama";
    const engine = engineById(engineId);
    const limits = h("div", { class: "stack" });
    get("/rpc/v1/usage?days=1").then((u) => { if (turn === mine) fill(limits, limitRows((u.limits || []).filter((l) => l.engine === engineId))); }).catch(() => {});
    const { models, from, error } = await modelsOf(engineId, ask);
    if (turn !== mine) return;
    const chosen = models.find((m) => m.id === bot.model);
    const efforts = (chosen || models[0])?.efforts || [];
    const own = h("input", { class: "filter-input grow", placeholder: "Another model's name", "aria-label": "Another model's name", value: bot.model && !chosen ? bot.model : "" });
    const pick = (on, label, hint, run) => h("button", { class: `menu-item ${on ? "active" : ""}`, "aria-pressed": String(on), onclick: run }, h("span", { class: "menu-check" }, on ? "✓" : ""), label, hint ? h("small", null, hint) : null);
    fill(body, limits,
      h("div", { class: "card-row" }, h("h4", { class: "panel-head-line" }, engine?.name || engineId), h("button", { class: "btn btn-sm", title: "Ask the AI for its list again", onclick: (e) => { e.currentTarget.disabled = true; draw(true); } }, "↻ Refresh")),
      error ? h("div", { class: "problem" }, error) : small({ program: "From the program itself.", api: "From its maker." }[from] || "Catbot's own list."),
      h("div", { class: "menu-list" }, pick(!bot.model, "Default", "The AI's own choice", () => choose({ model: null, effort: null })),
        models.map((m) => pick(m.id === bot.model, m.label || m.id, m.label && m.label !== m.id ? m.id : "", () => choose({ model: m.id, effort: (m.efforts || []).includes(bot.effort) ? bot.effort : null })))),
      h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); if (own.value.trim()) choose({ model: own.value.trim() }); } }, own, h("button", { class: "btn btn-sm", type: "submit" }, "Use")),
      efforts.length ? [h("h4", { class: "panel-head-line" }, "Thinking"), h("div", { class: "chat-banner-row", role: "group", "aria-label": "Thinking" }, ["", ...efforts].map((level) => h("button", { class: `btn btn-sm ${(bot.effort || "") === level ? "btn-accent" : ""}`, "aria-pressed": String((bot.effort || "") === level), title: HINTS[level] || "The AI decides", onclick: () => choose({ effort: level || null }) }, level || "Auto"))), small(HINTS[bot.effort] || "The AI decides how long it thinks.")] : null,
      h("h4", { class: "panel-head-line" }, "Other AIs that are ready"),
      byHeading().map(([head, list]) => {
        const ready = list.filter((e) => e.ready && e.id !== engineId);
        return ready.length ? [small(head), h("div", { class: "menu-list" }, ready.map((e) => pick(false, e.name, "", () => choose({ engine_id: e.id, model: null, effort: null }))))] : null;
      }),
      h("button", { class: "btn btn-sm self-start", data: { openSettings: "ais" }, onclick: () => d.close() }, "Manage AIs"));
  }
  fill(body, small("Loading…"));
  draw();
}
