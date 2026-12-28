// What a person can do with a team, a bot's place and an old team chat: the menus and their work.
// The Teams box and the Team map both use them. Only the home computer changes teams.
import { h, fill } from "./dom.js";
import { state, set, load, botById } from "./store.js";
import { get, post, put, del, id, hasDeviceKey } from "./api.js";
import { shortWhen, bytes } from "./words.js";
import { IDENTITY_COLORS } from "./mascots.js";
import { openDialog, openMenu, attempt, confirmDialog, toast } from "./dialogs.js";
import { showBotSettings } from "./panels/bot_settings.js";
import { openPanel } from "./panels/window.js";

const teamById = (key) => state.teams.find((t) => t.team_id === key) || null;
const say = (what, detail) => document.dispatchEvent(new CustomEvent(what, { detail }));
const refresh = () => load("teams", "bots", "channels");

/** Changes a team, or makes one. `first`: a bot that joins the new team. */
export function openTeamSettings(team, first = null) {
  const name = h("input", { type: "text", value: team?.name || "", required: true, maxlength: "60", placeholder: "e.g. Robotics Lab" });
  // A chief is one of the team's bots. For a new team it joins.
  const may = team ? state.bots.filter((b) => team.members.includes(b.bot_id)) : state.bots;
  const now = may.some((b) => b.bot_id === team?.chief_bot_id) ? team.chief_bot_id : "";
  const chief = h("select", { value: now }, h("option", { value: "" }, "(no chief)"), may.map((b) => h("option", { value: b.bot_id }, b.name)));
  const color = h("select", { value: team?.color || "teal" }, Object.keys(IDENTITY_COLORS).map((c) => h("option", { value: c }, c)));
  const words = h("textarea", { rows: "4", class: "filter-input", value: team?.instructions || "" });
  const form = h("form", { onsubmit: async (e) => {
    e.preventDefault();
    const saved = await attempt(() => post("/rpc/v1/teams", { ...(team ? { team_id: team.team_id } : {}), name: name.value.trim(), chief_bot_id: chief.value || null, color: color.value, instructions: words.value }), { button: e.submitter, failed: "Team not saved" });
    if (!saved) return;
    d.close();
    if (first && first.bot_id !== chief.value) await place(first, saved.team.team_id);
    refresh();
  } },
  h("label", null, h("span", null, "Team name"), name),
  h("div", { class: "card-row" }, h("label", { class: "grow" }, h("span", null, "Team Chief"), chief), h("label", { class: "grow" }, h("span", null, "Badge color"), color)),
  h("label", null, h("span", null, "Instructions all its bots share (optional)"), words),
  h("div", { class: "modal-actions" }, h("button", { class: "btn", onclick: () => d.close() }, "Cancel"), h("button", { class: "btn btn-accent", type: "submit" }, "Save team")));
  const d = openDialog({ title: team ? `Change ${team.name}` : first ? `A new team for ${first.name}` : "Create a team", body: [form] });
}

const place = (bot, to) => attempt(() => post(`/rpc/v1/teams/${id(to || bot.team_id)}/members`, { bot_id: bot.bot_id, assigned: Boolean(to) }), { failed: `${bot.name} did not move` });

/** Asks, then moves a bot to a team. No team: out of the one it is in. */
export async function moveBot(bot, to) {
  if ((bot.team_id || "") === (to || "")) return;
  const team = teamById(to);
  const from = teamById(bot.team_id);
  const words = [team ? `${bot.name} joins ${team.name}: it reads that team's instructions and works with its bots.` : `${bot.name} leaves its team.`];
  if (from?.chief_bot_id === bot.bot_id) words.push(`It leads ${from.name}, which then has no chief.`);
  if (!(await confirmDialog(`Move ${bot.name}?`, words.join(" "), "Move", false))) return;
  await place(bot, to);
  refresh();
}

/** "Move to…" lines for each other team, for a bot's menus. */
export const moveItems = (bot) => [
  ...state.teams.filter((t) => t.team_id !== bot.team_id).map((t) => ({ label: `Move to ${t.name}`, run: () => moveBot(bot, t.team_id) })),
  ...(bot.team_id ? [{ label: "Out of its team", run: () => moveBot(bot, "") }] : []),
  { label: "To a new team…", run: () => openTeamSettings(null, bot) },
];

/** Confirms and deletes a bot and its chats (workspace files on disk stay untouched). */
export async function deleteBot(botId) {
  const bot = botById(botId);
  if (!bot) return false;
  const team = teamById(bot.team_id);
  const words = [
    `Removes ${bot.name} (@${bot.bot_id}) and its chat threads from Catbot V2.`,
    team?.chief_bot_id === bot.bot_id ? `${team.name} will no longer have a team chief.` : "",
    state.chiefBotId === bot.bot_id ? "Your Chief of Staff slot will be cleared." : "",
    "Any project or workspace files on your computer stay untouched.",
  ];
  if (!(await confirmDialog(`Delete ${bot.name}?`, words.filter(Boolean).join(" "), "Delete bot"))) return false;
  const ok = await attempt(() => del(`/rpc/v1/bots/${id(botId)}`), { failed: `Could not delete ${bot.name}` });
  if (!ok) return false;
  await load("bots", "teams", "chief", "localModels");
  if (state.activeBot === botId) {
    const next = state.bots[0]?.bot_id || null;
    set({ activeBot: next });
    if (next) say("catbot:open-bot", next);
  }
  toast(`${bot.name} was deleted.`);
  return true;
}

async function toggleArchiveBot(bot) {
  const next = !bot.archived;
  const ok = await attempt(() => post(`/rpc/v1/bots/${id(bot.bot_id)}/archive`, { archived: next }), { failed: `Could not ${next ? "archive" : "restore"} ${bot.name}` });
  if (!ok) return;
  await load("bots", "teams", "chief");
  toast(next ? `${bot.name} archived.` : `${bot.name} restored.`);
}

export function openBotMenu(at, botId) {
  const bot = botById(botId);
  if (!bot) return;
  openMenu(at, [
    { label: "Open chat", run: () => say("catbot:open-bot", botId) },
    { label: "Settings", run: () => showBotSettings(botId) }, null,
    ...moveItems(bot), null,
    { label: bot.archived ? "Restore bot" : "Archive bot", run: () => toggleArchiveBot(bot) },
    { label: "Delete bot…", danger: true, run: () => deleteBot(botId) },
  ]);
}

async function shift(teamId, by) {
  const ids = state.teams.map((t) => t.team_id);
  const at = ids.indexOf(teamId);
  if (at < 0 || !ids[at + by]) return;
  [ids[at], ids[at + by]] = [ids[at + by], ids[at]];
  await attempt(() => put("/rpc/v1/team-order", { team_ids: ids }), { failed: "Not moved" });
  await load("teams");
  // The row went elsewhere, so the keyboard follows it, once the page is drawn.
  setTimeout(() => document.querySelector(`[data-team-menu="${CSS.escape(teamId)}"]`)?.focus());
}

async function deleteTeam(teamId) {
  await load("teams", "projects");
  const team = teamById(teamId);
  if (!team) return;
  const names = team.members.map((b) => botById(b)?.name).filter(Boolean);
  const owned = state.projectEntries.map((e) => e.project).filter((p) => p?.owners?.some((o) => o.kind === "team" && o.id === teamId));
  const only = owned.filter((p) => p.owners.length === 1).map((p) => p.name);
  const words = [
    names.length ? `No bot is deleted: ${names.join(", ")} will have no team.` : "It has no bots.",
    "What was said in its team chat stays, under Old team chats.",
    "The instructions its bots share are deleted.",
    only.length ? `No bot will have these projects any more, until you give them to one: ${only.join(", ")}.` : owned.length ? `Its projects stay with their other owners: ${owned.map((p) => p.name).join(", ")}.` : "",
  ];
  if (!(await confirmDialog(`Delete the team ${team.name}?`, words.filter(Boolean).join(" "), "Delete team"))) return;
  if (await attempt(() => del(`/rpc/v1/teams/${id(teamId)}`), { failed: "Team not deleted" })) toast(`${team.name} is deleted. Its bots are still here.`);
  refresh();
  load("projects");
}

async function openTeamNote(teamId) {
  const note = await attempt(() => post(`/rpc/v1/teams/${id(teamId)}/note`), { failed: "Could not open team note" });
  if (note?.path) openPanel("memory", { bank: note.bank || "catbot-memory", path: note.path });
}

async function openTeamFiles(teamId) {
  const team = teamById(teamId);
  const list = h("div", { class: "stack" }, h("small", { class: "mono" }, "Loading team files…"));
  const picker = h("input", {
    type: "file",
    hidden: true,
    onchange: async (e) => {
      const f = e.target.files?.[0];
      if (!f) return;
      const buf = new Uint8Array(await f.arrayBuffer());
      let bin = "";
      for (let i = 0; i < buf.length; i++) bin += String.fromCharCode(buf[i]);
      const ok = await attempt(() => post(`/rpc/v1/teams/${id(teamId)}/files`, { name: f.name, content_base64: btoa(bin) }), { failed: "Could not upload team file" });
      picker.value = "";
      if (ok) { toast(`Saved ${f.name} to ${team?.name || "team"}.`); drawFiles(); }
    },
  });
  const drawFiles = async () => {
    try {
      const r = await get(`/rpc/v1/teams/${id(teamId)}/files`);
      const files = r.files || [];
      fill(list, files.length
        ? files.map((f) => h("div", { class: "card-row" },
          h("div", { class: "grow" }, h("strong", null, f.name), h("div", { class: "mono" }, `${bytes(f.bytes)} · ${shortWhen(f.modified_at)}`)),
          h("a", { class: "btn btn-sm", href: `/rpc/v1/teams/${id(teamId)}/files/${id(f.name)}`, download: f.name }, "⬇"),
          !hasDeviceKey() ? h("button", {
            class: "btn btn-sm btn-danger",
            onclick: async (ev) => {
              if (await attempt(() => del(`/rpc/v1/teams/${id(teamId)}/files/${id(f.name)}`), { button: ev.currentTarget, failed: "Could not delete" })) drawFiles();
            },
          }, "✕") : null))
        : h("small", { class: "mono" }, "No shared files in this team yet. Upload briefs, specs, or reference docs for everyone on the team."));
    } catch {
      fill(list, h("small", { class: "mono" }, "Could not load team files."));
    }
  };
  openDialog({
    title: `${team?.name || "Team"} — Shared Files`,
    body: [
      picker,
      h("div", { class: "card-row" }, h("button", { class: "btn btn-sm btn-accent", onclick: () => picker.click() }, "+ Upload file")),
      list,
    ],
  });
  drawFiles();
}

export function openTeamMenu(at, teamId) {
  const team = teamById(teamId);
  if (!team) return;
  const place = state.teams.indexOf(team);
  openMenu(at, [
    { label: "Open team chat", run: () => say("catbot:open-team", teamId) },
    { label: "Team note", run: () => openTeamNote(teamId) },
    { label: "Team files", run: () => openTeamFiles(teamId) },
    { label: "Name, chief and instructions…", run: () => openTeamSettings(team) }, null,
    { label: "Move up", disabled: place === 0, run: () => shift(teamId, -1) },
    { label: "Move down", disabled: place === state.teams.length - 1, run: () => shift(teamId, 1) }, null,
    { label: "Delete team…", danger: true, run: () => deleteTeam(teamId) },
  ]);
}

export function openOldChatMenu(at, channel) {
  openMenu(at, [
    { label: "Open", run: () => say("catbot:open-old-chat", channel.id) }, null,
    { label: "Delete chat…", danger: true, run: async () => {
      if (!(await confirmDialog(`Delete the old chat ${channel.name}?`, "Everything said in it is deleted for good. Its bots stay.", "Delete chat"))) return;
      await attempt(() => del(`/rpc/v1/channels/${id(channel.id)}`), { failed: "Chat not deleted" });
      load("channels");
    } },
  ]);
}

/** The ⋯ button for a row, with a right-click on the row that opens the same menu. */
export function withMenu(row, label, open, data = {}) {
  if (hasDeviceKey()) return null;
  const button = h("button", { class: "icon-btn row-menu", "aria-label": label, "aria-haspopup": "menu", data, onclick: () => open(button) }, "⋯");
  row.addEventListener("contextmenu", (e) => { e.preventDefault(); open(button); });
  return button;
}
