// Changing a bot. The server takes a whole bot, so a change is laid over what it has now.
import { state, load, botById } from "./store.js";
import { get, post } from "./api.js";

export const APPROVALS = [
  ["default", "Ask for approval", "Asks before each change and command"],
  ["acceptEdits", "Auto-accept edits", "Changes files freely; asks before commands"],
  ["plan", "Plan (read-only)", "Changes nothing"],
  ["bypassPermissions", "Full access", "Does not ask"],
];

export async function saveBot(botId, changes) {
  // Another device or an import may have changed it since this page looked.
  const { bots = [] } = await get("/rpc/v1/bots");
  const now = bots.find((b) => b.bot_id === botId) || botById(botId) || { bot_id: botId, extra_folders: [], backups: [], codex_access: true, instructions: "", source: "v2" };
  const { bot } = await post("/rpc/v1/bots", { ...now, ...changes, v2_customized: true, updated_at: new Date().toISOString() });
  await load("bots", "teams");
  return bot || state.bots.find((b) => b.bot_id === botId);
}
