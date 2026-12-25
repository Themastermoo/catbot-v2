// Words typed but not sent, kept for each chat: on this device at once, and on the server soon, so
// they are there on the next device too.
import { put, putLast, id } from "../api.js";

const KEY = "catbot_v2_drafts";
let all = {};
try { all = JSON.parse(localStorage.getItem(KEY)) || {}; } catch { /* none kept */ }
const timers = new Map();
let noServer = false;

const keep = () => { try { localStorage.setItem(KEY, JSON.stringify(all)); } catch { /* full */ } };

/** The draft of a chat. This device's own words win; else the server's. */
export function draftOf(threadId, fromServer) {
  const mine = all[threadId];
  return mine ? mine : { text: fromServer || "", files: [] };
}

export function saveDraft(threadId, text, files = []) {
  if (!threadId) return;
  const had = all[threadId];
  if (!had && !text && !files.length) return;
  if (had && had.text === text && had.files?.length === files.length) return;
  if (text || files.length) all[threadId] = { text, files }; else delete all[threadId];
  keep();
  if (noServer) return;
  clearTimeout(timers.get(threadId));
  timers.set(threadId, setTimeout(() => send(threadId, put), 800));
}

function send(threadId, how) {
  clearTimeout(timers.get(threadId));
  timers.delete(threadId);
  how(`/rpc/v1/threads/${id(threadId)}/draft`, { text: all[threadId]?.text || "" }).catch((e) => { if (e.missing) noServer = true; });
}
window.addEventListener("pagehide", () => { for (const threadId of [...timers.keys()]) send(threadId, putLast); });
