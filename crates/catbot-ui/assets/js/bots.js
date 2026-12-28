// The "Teams & Bots" box: teams with their bots, or all bots in one list.
import { h, fill, reconcile } from "./dom.js";
import { state, watch, load, teamMembers, botMood } from "./store.js";
import { post, id, hasDeviceKey } from "./api.js";
import { on } from "./events.js";
import { attempt, toast } from "./dialogs.js";
import { botMark, resolveColorHex } from "./mascots.js";
import { openTeamSettings, openTeamMenu, openBotMenu, openOldChatMenu, withMenu } from "./team_menus.js";
import { showBotSettings } from "./panels/bot_settings.js";

let query = "";
let grouped = localStorage.getItem("catbot_v2_bots_view") !== "all";
const FOLDED = "catbot_v2_folded_teams";
let folded = new Set(["__archived"]);
try {
  const saved = JSON.parse(localStorage.getItem(FOLDED));
  if (Array.isArray(saved)) folded = new Set(saved);
} catch { /* default */ }

export function botRow(b, leadId) {
  const active = state.chatMode === "bot" && b.bot_id === state.activeBot;
  const title = b.title?.trim();
  const asks = state.asks.filter((a) => a.bot_id === b.bot_id).length;
  const isLocal = b.engine_id === "ollama";
  const pitcrewOn = isLocal && (state.pitcrewBots || []).includes(b.bot_id);
  const pitcrewBtn = isLocal && !hasDeviceKey()
    ? h("button", {
      type: "button",
      class: `bot-mode-btn ${pitcrewOn ? "on" : ""}`,
      title: pitcrewOn
        ? "Catbot PitCrew active (fast front-desk + Team-of-Experts escalation). Click to switch back to Direct Ollama."
        : "Direct Ollama mode. Click to switch this bot to Catbot PitCrew (fast front-desk + Team-of-Experts).",
      "aria-pressed": String(pitcrewOn),
      onclick: async (e) => {
        e.stopPropagation();
        const next = !pitcrewOn;
        const r = await attempt(() => post(`/rpc/v1/local-models/pitcrew/${id(b.bot_id)}`, { enabled: next }), { button: e.currentTarget, failed: "Could not switch local model handler" });
        if (r?.ok) {
          await load("localModels");
          toast(`${b.name || b.bot_id}: ${next ? "Catbot PitCrew active" : "Direct Ollama"}`);
        }
      },
    }, pitcrewOn ? "🏁 PitCrew" : "⚡ Direct")
    : null;
  const row = h("button", { class: `bot-row ${active ? "active" : ""}`, "aria-current": active ? "true" : null, data: { selectBot: b.bot_id, catFollow: true } },
    botMark(b, 28, botMood(b.bot_id), b.bot_id === state.justRepliedBot),
    h("span", { class: "bot-info" },
      h("span", { class: "bot-name" }, b.name || b.bot_id, b.bot_id === leadId ? h("span", { class: "chief-star", title: "Team Chief" }, "★") : null),
      h("span", { class: "bot-role" }, title || `@${b.bot_id}`)),
    asks ? h("span", { class: "pill pill-warn", title: "Waits for your answer" }, `${asks} ?`) : title ? h("span", { class: "bot-handle", title: `@${b.bot_id}` }, `@${b.bot_id}`) : null);
  return h("div", { class: "row-line" }, row, pitcrewBtn, withMenu(row, `More for ${b.name || b.bot_id}`, (at) => openBotMenu(at, b.bot_id)));
}
const rowSig = (b, leadId) => JSON.stringify([b, leadId === b.bot_id, state.chatMode === "bot" && b.bot_id === state.activeBot, botMood(b.bot_id), state.asks.filter((a) => a.bot_id === b.bot_id).length, b.bot_id === state.justRepliedBot, (state.pitcrewBots || []).includes(b.bot_id)]);

function toggle(teamId) {
  if (!folded.delete(teamId)) folded.add(teamId);
  localStorage.setItem(FOLDED, JSON.stringify([...folded]));
  draw();
}

let list = null;
function draw() {
  if (!list) return;
  const q = query.trim().toLowerCase();
  const match = (b) => !q || [b.name, b.bot_id, b.title, b.team_id].some((s) => (s || "").toLowerCase().includes(q));
  const bots = state.bots.filter(match);
  const activeBots = bots.filter((b) => !b.archived);
  const archivedBots = bots.filter((b) => b.archived);
  const placed = new Set();
  const items = [];
  if (grouped && state.teams.length) {
    for (const team of state.teams) {
      const members = teamMembers(team).filter((b) => !b.archived && match(b) && !placed.has(b.bot_id));
      members.forEach((b) => placed.add(b.bot_id));
      if (q && !members.length && !team.name.toLowerCase().includes(q)) continue;
      items.push({ team, members, shut: !q && folded.has(team.team_id) });
    }
    const rest = activeBots.filter((b) => !placed.has(b.bot_id));
    if (rest.length) items.push({ team: null, members: rest, shut: !q && folded.has("__unassigned") });
    if (archivedBots.length) items.push({ archived: true, members: archivedBots, shut: !q && folded.has("__archived") });
    // The chats of teams that are gone.
    const old = state.channels.filter((c) => !c.team_id && (!q || c.name.toLowerCase().includes(q)));
    if (old.length) items.push({ old, shut: !q && folded.has("__old") });
  } else {
    items.push(...activeBots.map((bot) => ({ bot })));
    if (archivedBots.length) items.push({ archived: true, members: archivedBots, shut: !q && folded.has("__archived") });
  }

  if (!items.length) return fill(list, h("div", { class: "mono" }, q ? `No bots match "${query}".` : "No bots yet. Press + Bot to make one."));
  const itemKey = (i) => (i.bot ? `b-${i.bot.bot_id}` : i.archived ? "archived" : i.old ? "old" : `t-${i.team?.team_id || ""}`);
  reconcile(list, items, itemKey,
    (i) => (i.bot ? rowSig(i.bot) : i.archived ? JSON.stringify([i.shut, i.members.length]) : i.old ? JSON.stringify([i.shut, i.old.map((c) => [c.id, c.name]), state.chatMode === "team" && state.activeChannelId]) : JSON.stringify([i.team?.name, i.team?.color, i.team?.chief_bot_id, i.shut, i.members.length, state.chatMode === "team" && state.activeTeamId === i.team?.team_id])),
    (i) => (i.bot ? botRow(i.bot) : i.archived ? archivedGroup(i) : i.old ? oldChats(i) : teamGroup(i)));
  for (const el of list.children) {
    const item = items.find((i) => i.members && itemKey(i) === el.__key);
    if (!item) continue;
    const box = el.querySelector(".team-members");
    if (item.members.length) reconcile(box, item.members, (b) => b.bot_id, (b) => rowSig(b, item.team?.chief_bot_id), (b) => botRow(b, item.team?.chief_bot_id));
    else fill(box, h("div", { class: "mono" }, "No members yet"));
  }
}

function teamGroup({ team, members, shut }) {
  const key = team?.team_id || "__unassigned";
  const color = team ? resolveColorHex(team.color) : "#475569";
  const active = team && state.chatMode === "team" && state.activeTeamId === key;
  const name = team?.name || "Unassigned";
  const group = h("div", { class: `team-group ${shut ? "collapsed" : ""}` },
    h("div", { class: `team-head ${active ? "active" : ""}` },
      h("button", { class: "team-chevron-btn", title: shut ? "Show members" : "Hide members", "aria-label": `${shut ? "Show" : "Hide"} members of ${name}`, "aria-expanded": String(!shut), onclick: () => toggle(key) }, shut ? "▸" : "▾"),
      h("button", { class: "team-open-btn", title: team ? `Open the ${name} team chat` : null, ...(team ? { data: { openTeamChat: key } } : { onclick: () => toggle(key) }) },
        h("span", { class: "team-badge", "aria-hidden": "true", style: team ? `background:linear-gradient(150deg,color-mix(in srgb,${color} 80%,#fff),${color})` : `background:${color}` }, team ? "#" : "•"),
        h("span", { class: "team-name" }, name)),
      h("span", { class: "pill pill-muted" }, String(members.length))),
    h("div", { class: "team-members" }));
  const head = group.firstChild;
  const menu = team && withMenu(head, `More for ${name}`, (at) => openTeamMenu(at, key), { teamMenu: key });
  if (menu) head.append(menu);
  return group;
}

function archivedGroup({ members, shut }) {
  return h("div", { class: `team-group ${shut ? "collapsed" : ""}` },
    h("div", { class: "team-head" },
      h("button", { class: "team-open-btn", "aria-expanded": String(!shut), title: "Archived bots (click to expand; restore or delete from their menu)", onclick: () => toggle("__archived") },
        h("span", { class: "team-chevron-btn", "aria-hidden": "true" }, shut ? "▸" : "▾"),
        h("span", { class: "team-badge", "aria-hidden": "true", style: "background:#334155" }, "📦"),
        h("span", { class: "team-name" }, "Archived")),
      h("span", { class: "pill pill-muted" }, String(members.length))),
    h("div", { class: "team-members" }));
}

function oldChats({ old, shut }) {
  return h("div", { class: `team-group ${shut ? "collapsed" : ""}` },
    h("div", { class: "team-head" },
      h("button", { class: "team-open-btn", "aria-expanded": String(!shut), title: "The chats of teams that you deleted", onclick: () => toggle("__old") }, h("span", { class: "team-chevron-btn", "aria-hidden": "true" }, shut ? "▸" : "▾"), h("span", { class: "team-name" }, "Old team chats")),
      h("span", { class: "pill pill-muted" }, String(old.length))),
    h("div", { class: "team-members" }, old.map((c) => {
      const active = state.chatMode === "team" && state.activeChannelId === c.id;
      const row = h("button", { class: `bot-row ${active ? "active" : ""}`, "aria-current": active ? "true" : null, data: { openOldChat: c.id } }, h("span", { class: "team-badge", "aria-hidden": "true", style: "background:#475569" }, "#"), h("span", { class: "bot-name" }, c.name));
      return h("div", { class: "row-line" }, row, withMenu(row, `More for the old chat ${c.name}`, (at) => openOldChatMenu(at, c)));
    })));
}

export const botsWidget = {
  id: "bots", icon: "🐾", short: "Bots",
  title: () => "Teams & Bots",
  badge: () => {
    const active = state.bots.filter((b) => !b.archived).length;
    return state.teams.length ? `${state.teams.length} · ${active}` : `${active}`;
  },
  mount(body) {
    const view = h("button", { class: "btn btn-sm", title: "By team, or all bots in one list", onclick: () => { grouped = !grouped; localStorage.setItem("catbot_v2_bots_view", grouped ? "teams" : "all"); face(); draw(); } });
    const face = () => { view.textContent = grouped ? "Teams" : "All"; view.classList.toggle("btn-accent", grouped); };
    face();
    list = h("div", { class: "sidebar-scroll-list bots-list" });
    fill(body,
      h("div", { class: "card-row" },
        h("input", { class: "filter-input grow", type: "search", placeholder: "Filter teams or bots...", "aria-label": "Filter teams or bots", oninput: (e) => { query = e.target.value; draw(); } }),
        view, h("button", { class: "btn btn-sm", onclick: () => openTeamSettings(null) }, "+ Team"), h("button", { class: "btn btn-sm", onclick: () => showBotSettings(null) }, "+ Bot")),
      list);
    on("teams.changed", () => load("teams", "bots", "channels"));
    on("bots.changed", () => load("bots", "teams", "chief"));
    on("local_models.changed", () => load("localModels"));
    watch(["bots", "teams", "channels", "activeBot", "activeTeamId", "activeChannelId", "chatMode", "turns", "asks", "justRepliedBot", "pitcrewBots"], draw);
    draw();
  },
};
