// The turns now running or waiting, word by word. The list lives in `state.turns`, whose watchers
// hear of a turn that starts, stops or waits; the words go only to `onWords`, so one word never
// redraws the board.
import { state, set, changed } from "./store.js";
import { get, post, id } from "./api.js";
import { on } from "./events.js";

const wordFns = new Set();
const doneFns = new Set();
export const onWords = (fn) => { wordFns.add(fn); return () => wordFns.delete(fn); };
/** Hears each finished turn: `{turn_id, thread_id, bot_id, ok, stopped_early, error, message}`; only the ids when the end itself was missed. */
export const onFinished = (fn) => { doneFns.add(fn); return () => doneFns.delete(fn); };
const tellWords = (turn) => { for (const fn of wordFns) fn(turn); };

export const turnById = (turnId) => state.turns.find((t) => t.turn_id === turnId) || null;
export const runningIn = (threadId) => state.turns.find((t) => t.thread_id === threadId && t.state === "running") || null;

const fresh = (e) => ({ turn_id: e.turn_id, thread_id: e.thread_id, bot_id: e.bot_id, state: "running", started_at: e.started_at || new Date().toISOString(), text: "", thinking: "", tools: [], notices: [], usage: null, seq: null });
const ended = new Set(); // so a late word cannot bring a finished turn back

function apply(turn, seq, event) {
  if (seq !== undefined) turn.seq = seq;
  if (event.type === "text") turn.text += event.delta;
  else if (event.type === "thinking") turn.thinking += event.delta;
  else if (event.type === "tool_started") turn.tools.push({ call_id: event.call_id, tool: event.tool, summary: event.summary, args: event.args, state: "running" });
  else if (event.type === "tool_finished") {
    const step = turn.tools.find((t) => t.call_id === event.call_id);
    if (step) Object.assign(step, { state: "done", ok: event.ok, preview: event.preview });
  } else if (event.type === "notice") turn.notices.push(event.text);
  else if (event.type === "usage") turn.usage = event;
}

// ---- Catching up: the server says how each turn stands, and events that came meanwhile wait.
let catching = null;
let again = false;
let held = [];
let noList = false; // this copy of Catbot cannot say how its turns stand

/** Asks how all turns stand: at the start, after a gap in the feed, or when an event was lost. */
export function catchUp() {
  if (catching) { again = true; return catching; }
  const asked = new Set(state.turns.map((t) => t.turn_id));
  catching = (async () => {
    try {
      const { turns = [] } = await get("/rpc/v1/turns");
      const known = new Set(turns.map((t) => t.turn_id));
      const gone = state.turns.filter((t) => asked.has(t.turn_id) && !known.has(t.turn_id));
      // One that began while we asked is not in the answer, and not over either.
      const newer = state.turns.filter((t) => !asked.has(t.turn_id) && !known.has(t.turn_id));
      const now = turns.filter((t) => !ended.has(t.turn_id)).map((t) => ({
        ...fresh(t), ...t, text: t.text || "", thinking: t.thinking || "", seq: t.seq ?? null, joined: true,
        notices: t.notices || turnById(t.turn_id)?.notices || [],
        tools: (t.tools || []).map((x) => ({ ...x, state: x.state === "running" ? "running" : "done", ok: x.ok ?? x.state !== "failed" })),
      }));
      set({ turns: [...now, ...newer] });
      const events = held;
      held = [];
      catching = null;
      for (const e of events) {
        const turn = turnById(e.turn_id);
        // A turn the answer did not know yet began after it, so all its events are new.
        if (!turn || newer.includes(turn)) receive(e);
        else if (turn.seq !== null && e.seq > turn.seq) apply(turn, e.seq, e.event);
      }
      for (const t of now) tellWords(t);
      for (const t of gone) finish({ turn_id: t.turn_id, thread_id: t.thread_id, bot_id: t.bot_id });
    } catch (e) {
      const events = held;
      held = [];
      catching = null;
      if (e.missing) { noList = true; events.forEach(receive); }
      else console.warn(`Turns: ${e.message}`);
    } finally {
      if (again) { again = false; catchUp(); }
    }
  })();
  return catching;
}

function receive(e) {
  if (ended.has(e.turn_id)) return;
  if (catching) { held.push(e); return; }
  const turn = turnById(e.turn_id);
  if (!turn) {
    if (e.seq > 1 && !noList) return void catchUp(); // Joined in the middle.
    const made = fresh(e);
    apply(made, e.seq, e.event);
    set({ turns: [...state.turns, made] });
    return tellWords(made);
  }
  if (e.seq !== undefined) {
    if (turn.seq !== null && e.seq <= turn.seq) return;
    // One was lost on the way. (After catching up, any next number will do.)
    if (turn.seq === null ? e.seq > 1 && !turn.joined : e.seq > turn.seq + 1) { if (!noList) return void catchUp(); }
  }
  apply(turn, e.seq, e.event);
  tellWords(turn);
}

function finish(e) {
  ended.add(e.turn_id);
  if (ended.size > 400) ended.delete(ended.values().next().value);
  const turn = turnById(e.turn_id);
  set({ turns: state.turns.filter((t) => t.turn_id !== e.turn_id) });
  for (const fn of doneFns) fn(e, turn);
  if (e.ok) {
    set({ justRepliedBot: e.bot_id });
    setTimeout(() => { if (state.justRepliedBot === e.bot_id) set({ justRepliedBot: null }); }, 1200);
  }
}

/** Puts a turn this page just asked for in the list, before the feed speaks of it. */
export function expect(answer, botId) {
  if (ended.has(answer.turn_id) || turnById(answer.turn_id)) return;
  set({ turns: [...state.turns, { ...fresh({ ...answer, bot_id: botId }), state: answer.queued ? "queued" : "running" }] });
}

export function startTurns() {
  on("turn.started", (e) => {
    if (ended.has(e.turn_id)) return;
    const turn = turnById(e.turn_id);
    if (!turn) set({ turns: [...state.turns, fresh(e)] });
    else if (turn.state !== "running") {
      turn.state = "running";
      turn.started_at = new Date().toISOString();
      changed("turns");
    }
  });
  on("turn.event", receive);
  on("turn.finished", finish);
  on("queue.changed", catchUp);
  on("back", catchUp);
  on("joined", catchUp);
  return catchUp();
}

export const stopTurn = (turnId) => post(`/rpc/v1/turns/${id(turnId)}/stop`);
export const steerTurn = (turnId, text) => post(`/rpc/v1/turns/${id(turnId)}/steer`, { text });
