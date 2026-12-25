// The "Teams & Bots" box: teams with their bots, or all bots in one list.
import { h, fill, reconcile } from "./dom.js";
import { state, watch, load, teamMembers, botMood } from "./store.js";
import { post } from "./api.js";
import { botMark, resolveColorHex, IDENTITY_COLORS } from "./mascots.js";
import { openDialog, attempt } from "./dialogs.js";
import { showBotSettings } from "./panels/bot_settings.js";

let query = "";
let grouped = localStorage.getItem("catbot_v2_bots_view") !== "all";
const FOLDED = "catbot_v2_folded_teams";
let folded = new Set();
try { folded = new Set(JSON.parse(localStorage.getItem(FOLDED))); } catch { /* none */ }

export function botRow(b, leadId) {
  const active = state.chatMode === "bot" && b.bot_id === state.activeBot;
  const title = b.title?.trim();
  const asks = state.asks.filter((a) => a.bot_id === b.bot_id).length;
  return h("button", { class: `bot-row ${active ? "active" : ""}`, "aria-current": active ? "true" : null, data: { selectBot: b.bot_id, catFollow: true } },
    botMark(b, 28, botMood(b.bot_id), b.bot_id === state.justRepliedBot),
    h("span", { class: "bot-info" },
      h("span", { class: "bot-name" }, b.name || b.bot_id, b.bot_id === leadId ? h("span", { class: "chief-star", title: "Team Chief" }, "★") : null),
      h("span", { class: "bot-role" }, title || `@${b.bot_id}`)),
    asks ? h("span", { class: "pill pill-warn", title: "Waits for your answer" }, `${asks} ?`) : title ? h("span", { class: "bot-handle", title: `@${b.bot_id}` }, `@${b.bot_id}`) : null);
}
const rowSig = (b, leadId) => JSON.stringify([b, leadId === b.bot_id, state.chatMode === "bot" && b.bot_id === state.activeBot, botMood(b.bot_id), state.asks.filter((a) => a.bot_id === b.bot_id).length, b.bot_id === state.justRepliedBot]);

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
  const placed = new Set();
  const items = [];
  if (grouped && state.teams.length) {
    for (const team of state.teams) {
      const members = teamMembers(team).filter((b) => match(b) && !placed.has(b.bot_id));
      members.forEach((b) => placed.add(b.bot_id));
      if (q && !members.length && !team.name.toLowerCase().includes(q)) continue;
      items.push({ team, members, shut: !q && folded.has(team.team_id) });
    }
    const rest = bots.filter((b) => !placed.has(b.bot_id));
    if (rest.length) items.push({ team: null, members: rest, shut: !q && folded.has("__unassigned") });
  } else items.push(...bots.map((bot) => ({ bot })));

  if (!items.length) return fill(list, h("div", { class: "mono" }, q ? `No bots match "${query}".` : "No bots yet. Press + Bot to make one."));
  reconcile(list, items, (i) => (i.bot ? `b-${i.bot.bot_id}` : `t-${i.team?.team_id || ""}`),
    (i) => (i.bot ? rowSig(i.bot) : JSON.stringify([i.team?.name, i.team?.color, i.team?.chief_bot_id, i.shut, i.members.length, state.chatMode === "team" && state.activeTeamId === i.team?.team_id])),
    (i) => (i.bot ? botRow(i.bot) : teamGroup(i)));
  for (const el of list.children) {
    const item = items.find((i) => i.members && `t-${i.team?.team_id || ""}` === el.__key);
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
  return h("div", { class: `team-group ${shut ? "collapsed" : ""}` },
    h("div", { class: `team-head ${active ? "active" : ""}` },
      h("button", { class: "team-chevron-btn", title: shut ? "Show members" : "Hide members", "aria-label": `${shut ? "Show" : "Hide"} members of ${name}`, "aria-expanded": String(!shut), onclick: () => toggle(key) }, shut ? "▸" : "▾"),
      h("button", { class: "team-open-btn", title: team ? `Open the ${name} team chat` : null, ...(team ? { data: { openTeamChat: key } } : { onclick: () => toggle(key) }) },
        h("span", { class: "team-badge", "aria-hidden": "true", style: team ? `background:linear-gradient(150deg,color-mix(in srgb,${color} 80%,#fff),${color})` : `background:${color}` }, team ? "#" : "•"),
        h("span", { class: "team-name" }, name)),
      team ? h("button", { class: "icon-btn", title: `Change ${name}`, "aria-label": `Change ${name}`, onclick: () => openTeamSettings(team) }, "✎") : null,
      h("span", { class: "pill pill-muted" }, String(members.length))),
    h("div", { class: "team-members" }));
}

export function openTeamSettings(team) {
  const name = h("input", { type: "text", value: team?.name || "", required: true, placeholder: "e.g. Robotics Lab" });
  const chief = h("select", { value: team?.chief_bot_id || "" }, h("option", { value: "" }, "(no chief)"), state.bots.map((b) => h("option", { value: b.bot_id }, b.name)));
  const color = h("select", { value: team?.color || "teal" }, Object.keys(IDENTITY_COLORS).map((c) => h("option", { value: c }, c)));
  const words = h("textarea", { rows: "4", class: "filter-input", value: team?.instructions || "" });
  const form = h("form", { onsubmit: async (e) => {
    e.preventDefault();
    const done = await attempt(() => post("/rpc/v1/teams", { ...(team ? { team_id: team.team_id } : {}), name: name.value.trim(), chief_bot_id: chief.value || null, color: color.value, instructions: words.value, sort_order: team?.sort_order ?? state.teams.length }), { button: e.submitter, failed: "Team not saved" });
    if (done) { d.close(); load("teams", "bots"); }
  } },
  h("label", null, h("span", null, "Team name"), name),
  h("div", { class: "card-row" }, h("label", { class: "grow" }, h("span", null, "Team Chief"), chief), h("label", { class: "grow" }, h("span", null, "Badge color"), color)),
  h("label", null, h("span", null, "Instructions all its bots share (optional)"), words),
  h("div", { class: "modal-actions" }, h("button", { class: "btn", onclick: () => d.close() }, "Cancel"), h("button", { class: "btn btn-accent", type: "submit" }, "Save team")));
  const d = openDialog({ title: team ? `Change ${team.name}` : "Create a team", body: [form] });
}

export const botsWidget = {
  id: "bots", icon: "🐾", short: "Bots",
  title: () => "Teams & Bots",
  badge: () => (state.teams.length ? `${state.teams.length} · ${state.bots.length}` : `${state.bots.length}`),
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
    watch(["bots", "teams", "activeBot", "activeTeamId", "chatMode", "turns", "asks", "justRepliedBot"], draw);
    draw();
  },
};
