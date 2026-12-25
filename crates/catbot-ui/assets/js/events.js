// The live feed. It hands out each event's own words, and says when it was away, so others can catch up.
import { streamUrl } from "./api.js";

const listeners = new Map();
const topics = new Set();
let source = null;
let was = "";
let joined = false;
let retry = 1000;
let quiet = 0;

/** `on("turn.event", fn)`. `on("feed", fn)` hears "live" or "lost"; `on("back", fn)` runs after a gap,
 * and `on("joined", fn)` when the feed first opens: what happened before that was not heard. */
export function on(topic, fn) {
  if (!listeners.has(topic)) listeners.set(topic, new Set());
  listeners.get(topic).add(fn);
  listen(topic);
  return () => listeners.get(topic).delete(fn);
}

function tell(topic, value) {
  for (const fn of listeners.get(topic) || []) {
    try { fn(value); } catch (e) { console.error(topic, e); }
  }
}

function listen(topic) {
  if (!source || ["feed", "back", "joined"].includes(topic) || topics.has(topic)) return;
  topics.add(topic);
  source.addEventListener(topic, (ev) => {
    let data;
    try { data = JSON.parse(ev.data); } catch { return; }
    // The server wraps each event: { topic, source_brick, payload }.
    tell(topic, data && data.payload !== undefined ? data.payload : data);
  });
}

function state(next) {
  if (next === was) return;
  const first = next === "live" && !joined;
  const gap = was === "lost" && next === "live";
  was = next;
  tell("feed", next);
  if (first) { joined = true; tell("joined"); } else if (gap) tell("back");
}

export function connect() {
  clearTimeout(quiet);
  source?.close();
  topics.clear();
  source = new EventSource(streamUrl());
  for (const topic of listeners.keys()) listen(topic);
  source.onopen = () => { retry = 1000; state("live"); };
  source.onerror = () => {
    state("lost");
    // The browser tries again by itself, but gives up after some answers. Then we start over.
    if (source.readyState === EventSource.CLOSED) {
      quiet = setTimeout(connect, retry);
      retry = Math.min(retry * 2, 15000);
    }
  };
}
