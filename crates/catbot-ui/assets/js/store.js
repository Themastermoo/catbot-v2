// What the page knows, and who wants to hear when it changes. No brick calls another through here:
// one sets a value, the others hear its name.
import { get } from "./api.js";

export const state = {
  // Which chat is on screen
  chatMode: "bot", // "bot" | "team"
  activeBot: localStorage.getItem("catbot_v2_bot") || "",
  activeThreadId: null,
  activeTeamId: null,
  activeChannelId: null, // an old team chat, whose team is gone
  threads: [],

  health: null,
  bots: [],
  chiefBotId: null,
  teams: [],
  engines: [],
  projectsDir: "~/Projects",
  projectEntries: [],
  gpus: { devices: [], leases: [] },
  slots: [],
  drive: { hud: { active: false, halted: false, intent: "" }, blocked_apps: [], environment: null },
  driveTargets: null,
  assets: [],
  pdfs: [],
  firefox: null,
  cloudDrives: [],
  studioHealth: { online: false },
  audit: [],
  devices: [],
  pages: [],
  mcpServers: [],
  channels: [],
  handoffs: [],
  inbox: [],
  asks: [], // open questions, the oldest first
  turns: [], // turns now running or waiting
  osCapabilities: null,
  botTools: [],
  pitcrewBots: [],
  modules: { installed: [], available: [], projects_dir: "~/Projects" },
  workspaces: [],
  savedViews: [],
  justRepliedBot: null,
};

/** Names of the loads whose route is not in this copy of Catbot. */
export const missing = new Set();

const watchers = new Map();
/** Runs `fn` after any of `keys` change. Several changes at once are one call. */
export function watch(keys, fn) {
  for (const key of [].concat(keys)) {
    if (!watchers.has(key)) watchers.set(key, new Set());
    watchers.get(key).add(fn);
  }
  return () => { for (const key of [].concat(keys)) watchers.get(key).delete(fn); };
}

let due = new Set();
let timer = 0;
export function changed(...keys) {
  for (const key of keys) for (const fn of watchers.get(key) || []) due.add(fn);
  if (!timer && due.size) timer = setTimeout(flush, 0);
}
function flush() {
  timer = 0;
  const run = due;
  due = new Set();
  for (const fn of run) {
    // One broken part must not stop the others.
    try { fn(); } catch (e) { console.error(e); }
  }
}

export function set(patch) {
  const keys = Object.keys(patch).filter((k) => state[k] !== patch[k]);
  for (const k of keys) state[k] = patch[k];
  changed(...keys);
}

// ---- What to load, and where from. Each stands alone: one that fails leaves the others.
const LOADS = {
  health: ["/api/health", (r) => ({ health: r })],
  gpus: ["/rpc/v1/gpus", (r) => ({ gpus: { devices: r.devices || [], leases: r.leases || [] } })],
  slots: ["/rpc/v1/infer/slots", (r) => ({ slots: r.slots || [] })],
  bots: ["/rpc/v1/bots", (r) => ({ bots: r.bots || [] })],
  chief: ["/rpc/v1/chief", (r) => ({ chiefBotId: r.chief_bot_id || null })],
  teams: ["/rpc/v1/teams", (r) => ({ teams: r.teams || [] })],
  engines: ["/rpc/v1/engines", (r) => ({ engines: r.engines || [] })],
  os: ["/rpc/v1/os/capabilities", (r) => ({ osCapabilities: r.capabilities || null })],
  tools: ["/rpc/v1/tools", (r) => ({ botTools: r.tools || [] })],
  projects: ["/rpc/v1/projects/folder", (r) => ({ projectsDir: r.projects_dir || "~/Projects", projectEntries: r.entries || [] })],
  audit: ["/rpc/v1/audit", (r) => ({ audit: r.entries || [] })],
  drive: ["/rpc/v1/drive/status", (r) => ({ drive: r })],
  driveTargets: ["/rpc/v1/drive/targets", (r) => ({ driveTargets: r })],
  assets: ["/rpc/v1/assets", (r) => ({ assets: r.assets || [] })],
  pdfs: ["/rpc/v1/pdfs", (r) => ({ pdfs: r.pdfs || [] })],
  firefox: ["/rpc/v1/firefox/status", (r) => ({ firefox: r.firefox || null })],
  cloudDrives: ["/rpc/v1/cloud-drives", (r) => ({ cloudDrives: r.drives || [] })],
  studio: ["/rpc/v1/studio/health", (r) => ({ studioHealth: r })],
  devices: ["/rpc/v1/devices", (r) => ({ devices: r.devices || [] })],
  pages: ["/rpc/v1/pages", (r) => ({ pages: r.pages || [] })],
  mcp: ["/rpc/v1/mcp/servers", (r) => ({ mcpServers: r.servers || [] })],
  channels: ["/rpc/v1/channels", (r) => ({ channels: r.channels || [] })],
  handoffs: ["/rpc/v1/handoffs", (r) => ({ handoffs: r.handoffs || [] })],
  inbox: ["/rpc/v1/inbox", (r) => ({ inbox: r.items || [] })],
  localModels: ["/rpc/v1/local-models/settings", (r) => ({ pitcrewBots: r.prefs?.pitcrew_bots || [] })],
  modules: ["/rpc/v1/modules", (r) => ({ modules: r || { installed: [], available: [] } })],
  workspaces: ["/rpc/v1/expansions/workspaces", (r) => ({ workspaces: r.workspaces || [] })],
  savedViews: ["/rpc/v1/board/views", (r) => ({ savedViews: r.views || [] })],
};

export async function load(...names) {
  await Promise.all(names.map(async (name) => {
    const [path, read] = LOADS[name];
    try {
      const answer = read(await get(path));
      missing.delete(name);
      set(answer);
    } catch (e) {
      if (e.missing) missing.add(name);
      else console.warn(`${path}: ${e.message}`);
      changed(name);
    }
  }));
}
export const loadAll = () => load(...Object.keys(LOADS));

export const botById = (id) => state.bots.find((b) => b.bot_id === id) || null;
export const botName = (id) => botById(id)?.name || (id ? `@${id}` : "Catbot");
/** Enough of a bot to draw, for one that is gone. */
export const botOr = (id) => botById(id) || { bot_id: id || "", name: id || "?", title: "", color: "teal", mark: "cat-head" };
export const engineById = (id) => state.engines.find((e) => e.id === id) || null;

export function teamMembers(team) {
  if (!team) return [];
  const ids = new Set(team.members || []);
  const lead = (b) => (b.bot_id === team.chief_bot_id ? 0 : 1);
  return state.bots.filter((b) => ids.has(b.bot_id) || b.team_id === team.team_id).sort((a, b) => lead(a) - lead(b));
}

/** "working", "waiting" (on you) or "idle", for a bot's picture. */
export function botMood(botId) {
  if (state.asks.some((a) => a.bot_id === botId)) return "waiting";
  if (state.turns.some((t) => t.bot_id === botId && t.state === "running")) return "working";
  return "idle";
}
