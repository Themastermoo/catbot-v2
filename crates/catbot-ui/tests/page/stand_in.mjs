// A stand-in for Catbot's server: the routes of docs/PARITY.md with made-up answers, on 127.0.0.1 only.
//   node stand_in.mjs [port] [--missing=/rpc/v1/tasks,/rpc/v1/asks]
// `--missing` leaves routes out, as an app without that brick does. POST /__test/<what> drives it.
import http from "node:http";
import { randomUUID } from "node:crypto";
import { readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { makeWorld, now, PNG } from "./fake_data.mjs";

const ASSETS = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../assets");
const TYPES = { ".js": "text/javascript; charset=utf-8", ".css": "text/css; charset=utf-8", ".html": "text/html; charset=utf-8", ".png": "image/png" };
export const CSP = readFileSync(path.join(ASSETS, "../src/lib.rs"), "utf8").match(/PAGE_CSP: &str = "([^"]*)"/)?.[1];

/** `locked`: every call wants the key a pairing gives, as the remote door does. */
export function startStandIn({ port = 0, missing = [], wordDelay = 12, locked = false } = {}) {
  const w = makeWorld();
  const streams = new Set();
  const calls = [];
  const waiting = new Map(); // ask_id -> resolve
  let absent = [...missing];

  const publish = (topic, payload) => {
    const data = JSON.stringify({ topic, source_brick: "stand-in", payload });
    for (const res of streams) res.write(`event: ${topic}\ndata: ${data}\n\n`);
  };
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const threadOf = (id) => Object.values(w.threads).flat().find((t) => t.thread_id === id);

  const ask = (turn, fields) => new Promise((resolve) => {
    const a = { ask_id: randomUUID(), turn_id: turn.turn_id, thread_id: turn.thread_id, bot_id: turn.bot_id, action_kind: "shell.run", summary: "Run a command", detail: "ls", choices: [], ...fields };
    w.asks.set(a.ask_id, a);
    waiting.set(a.ask_id, resolve);
    publish("ask.opened", { ask: a });
  });
  const closeAsk = (id, answer) => {
    if (!w.asks.delete(id)) return false;
    waiting.get(id)?.(answer);
    waiting.delete(id);
    publish("ask.closed", { ask_id: id, answer });
    return true;
  };

  const turnRow = (t) => ({ turn_id: t.turn_id, bot_id: t.bot_id, thread_id: t.thread_id, state: t.state, started_at: t.started_at, text: t.text, thinking: t.thinking, tools: t.tools, seq: t.seq });

  async function run(t) {
    t.state = "running";
    t.started_at = now();
    publish("turn.started", { turn_id: t.turn_id, thread_id: t.thread_id, bot_id: t.bot_id, origin: { from: "person" } });
    const send = (event) => {
      if (event.type === "text") t.text += event.delta;
      if (event.type === "thinking") t.thinking += event.delta;
      if (event.type === "tool_started") t.tools.push({ ...event, state: "running", preview: "" });
      if (event.type === "tool_finished") Object.assign(t.tools.find((x) => x.call_id === event.call_id), { preview: event.preview, state: event.ok ? "ok" : "failed" });
      publish("turn.event", { turn_id: t.turn_id, thread_id: t.thread_id, bot_id: t.bot_id, seq: ++t.seq, event });
    };
    const say = async (text) => { for (const word of text.split(/(?<=\s)/)) { if (t.stop) return; send({ type: "text", delta: word }); await sleep(wordDelay); } };
    let error = null;
    if (t.input.includes("think")) for (const x of ["Let me ", "look at ", "this."]) { send({ type: "thinking", delta: x }); await sleep(wordDelay); }
    if (t.input.includes("tool")) {
      send({ type: "tool_started", call_id: "c1", tool: "run_command", summary: "cargo test", args: { command: "cargo test" } });
      await sleep(120);
      send({ type: "tool_finished", call_id: "c1", ok: true, preview: "100 passed" });
    }
    if (t.input.includes("ask")) {
      const answers = [ask(t, { summary: "Run a command", detail: "rm -rf ./target\n# and then\ncargo build" })];
      if (t.input.includes("two")) answers.push(ask(t, { action_kind: "fs.write", summary: "Write notes.md", detail: "notes.md\n+ hello" }));
      if (t.input.includes("choice")) answers.push(ask(t, { action_kind: "question", summary: "Which city?", detail: "The trip needs one.", choices: ["Paris", "Rome"] }));
      t.answers = await Promise.all(answers);
      await say(`You said ${t.answers.map((a) => a.text || a.answer).join(" and ")}. `);
    }
    if (t.input.includes("fail")) error = "The AI stopped answering. Try again.";
    else if (t.input.includes("evil")) await say(EVIL);
    else if (t.input.includes("long")) await say(Array.from({ length: 60 }, (_, i) => `Line ${i + 1} of a long answer.\n\n`).join(""));
    else await say(`I read: **${t.input}** and I am done.`);
    const stopped = Boolean(t.stop) || t.input.includes("early");
    let message = null;
    if (!error) {
      message = w.addMessage(t.thread_id, "assistant", `@${t.bot_id}`, t.text, {
        turn_id: t.turn_id, stopped_early: stopped, slot_id: "codex",
        tool_trace: t.tools.map((x) => ({ tool: x.tool, args: x.args, ok: x.state !== "failed", output_preview: x.preview || "" })),
      });
    }
    w.turns.delete(t.turn_id);
    for (const a of [...w.asks.values()]) if (a.turn_id === t.turn_id) closeAsk(a.ask_id, { answer: "deny" });
    publish("turn.finished", { turn_id: t.turn_id, thread_id: t.thread_id, bot_id: t.bot_id, ok: !error, stopped_early: stopped, error, message });
    const next = [...w.turns.values()].find((x) => x.thread_id === t.thread_id && x.state === "queued");
    if (next) { publish("queue.changed", { thread_id: t.thread_id }); run(next); }
  }

  const EVIL = [
    "<img src=x onerror=\"window.pwned=1\"> <script>window.pwned=1</script>\n\n",
    "[click](javascript:window.pwned=1) [data](data:text/html,<script>1</script>) ",
    "![x](https://evil.example/track.png) ![y](\" onerror=\"window.pwned=1)\n\n",
    "```html\"><img/src/onerror=window.pwned=1>\n</code></pre><script>window.pwned=1</script>\n```\n\n",
    "| a<b> | <svg onload=window.pwned=1> |\n|---|---|\n| [a](JaVaScRiPt:pwned) | `<i>` |\n",
  ].join("");

  const routes = [];
  const on = (method, pattern, fn) => routes.push({ method, pattern, re: new RegExp(`^${pattern.replace(/\{(\w+)\}/g, "(?<$1>[^/]+)")}$`), fn });
  const fail = (status, error) => ({ __status: status, error });

  // ---- What the app has today
  on("GET", "/api/health", () => ({ ok: true, version: "2.0.0", bricks: 20, sqlRevisions: 16 }));
  on("GET", "/api/bricks", () => ({ bricks: [] }));
  on("GET", "/rpc/v1/sandbox", () => ({ policy: { global_enabled: false, block_network: false, bot_modes: {}, backend_available: true } }));
  on("GET", "/rpc/v1/expansions/managed", () => ({ expansions: [] }));
  on("GET", "/rpc/v1/updates", () => ({ version: "test", os: "linux", arch: "x86_64", snapshots: [] }));
  on("GET", "/rpc/v1/crashes", () => ({ crashes: [] }));
  on("GET", "/rpc/v1/gpus", () => ({ devices: [{ id: "amd-0", name: "Test GPU 16 GB", total_vram_mb: 16384, reserved_headroom_mb: 1638 }], leases: [{ gpu_id: "amd-0", vram_mb: 6000 }] }));
  on("GET", "/rpc/v1/infer/slots", () => ({ slots: w.slots }));
  on("POST", "/rpc/v1/infer/discover", () => ({ discovered: 1, endpoint: "http://127.0.0.1:11434", slots: w.slots }));
  on("GET", "/rpc/v1/bots", () => ({ bots: w.bots }));
  on("POST", "/rpc/v1/bots", (b) => { const i = w.bots.findIndex((x) => x.bot_id === b.bot_id); if (i < 0) w.bots.push(b); else w.bots[i] = b; return { bot: b }; });
  on("GET", "/rpc/v1/chief", () => ({ chief_bot_id: w.chief }));
  on("PUT", "/rpc/v1/chief", (b) => ({ chief_bot_id: (w.chief = b.bot_id) }));
  on("GET", "/rpc/v1/teams", () => ({ teams: w.teams }));
  on("POST", "/rpc/v1/teams", (b) => {
    let t = w.teams.find((x) => x.team_id === b.team_id);
    if (t) Object.assign(t, b); else w.teams.push((t = { ...b, team_id: b.name.toLowerCase(), members: [b.chief_bot_id].filter(Boolean) }));
    publish("teams.changed", {});
    return { team: t };
  });
  on("PUT", "/rpc/v1/team-order", (b) => { w.teams.sort((x, y) => b.team_ids.indexOf(x.team_id) - b.team_ids.indexOf(y.team_id)); return { teams: w.teams }; });
  on("DELETE", "/rpc/v1/teams/{id}", (b, p) => {
    w.teams = w.teams.filter((t) => t.team_id !== p.id);
    for (const x of w.bots) if (x.team_id === p.id) x.team_id = null;
    w.channels = w.channels.filter((c) => c.team_id !== p.id || w.channelMessages[c.id].length);
    for (const c of w.channels) if (c.team_id === p.id) c.team_id = null;
    publish("teams.changed", {});
    return { ok: true, projects: [] };
  });
  on("POST", "/rpc/v1/teams/{id}/members", (b, p) => {
    for (const t of w.teams) t.members = t.members.filter((m) => m !== b.bot_id);
    if (b.assigned !== false) w.teams.find((t) => t.team_id === p.id)?.members.push(b.bot_id);
    w.bots.find((x) => x.bot_id === b.bot_id).team_id = b.assigned !== false ? p.id : null;
    return { ok: true };
  });
  on("POST", "/rpc/v1/teams/{id}/note", (b, p) => {
    const t = w.teams.find((x) => x.team_id === p.id);
    if (!t) return fail(404, "No such team.");
    return { bank: "catbot-memory", path: `Departments/${t.name}.md`, team_id: t.team_id, name: t.name };
  });
  on("GET", "/rpc/v1/engines", () => ({ engines: w.engines }));
  on("POST", "/rpc/v1/engines/{id}/key", (b, p) => { const e = w.engines.find((x) => x.id === p.id); e.key_last4 = `…${b.key.slice(-4)}`; e.ready = true; return { ok: true, key_last4: e.key_last4 }; });
  on("POST", "/rpc/v1/engines/{id}/key/clear", (b, p) => { const e = w.engines.find((x) => x.id === p.id); e.key_last4 = null; e.ready = false; return { ok: true }; });
  on("POST", "/rpc/v1/engines/{id}/login", (b, p) => ({ login: { login_id: "l1", engine_id: p.id, engine_name: p.id, url: "https://example.com/sign-in", code: null, asks_code: true, status: "waiting" } }));
  on("GET", "/rpc/v1/engines/login/{id}", () => ({ login: { login_id: "l1", engine_id: "grok", engine_name: "Grok", url: "https://example.com/sign-in", code: null, asks_code: true, status: "waiting" } }));
  on("POST", "/rpc/v1/engines/login/{id}/code", () => ({ ok: true }));
  on("GET", "/rpc/v1/os/capabilities", () => ({ capabilities: { platform: "linux", desktop: "KDE", direct_connectors: ["clipboard"], script_shells: ["bash"] } }));
  on("POST", "/rpc/v1/os/execute", () => ({ result: { connector: "system", output: { cpu: "test" } } }));
  on("GET", "/rpc/v1/jobs", () => ({ jobs: [] }));
  on("GET", "/rpc/v1/cloud/slots", () => ({ slots: [] }));
  on("GET", "/rpc/v1/tools", () => ({ tools: [{ name: "file_read" }] }));
  on("GET", "/rpc/v1/projects/folder", () => ({ projects_dir: "/tmp/Projects", entries: w.projects }));
  on("POST", "/rpc/v1/projects", (b) => {
    let e = w.projects.find((x) => x.root_path === b.root_path);
    if (!e) w.projects.push((e = { name: b.name, root_path: b.root_path }));
    e.saved = true; e.project = { project_id: randomUUID(), name: b.name, owners: [], root_path: b.root_path };
    publish("project.saved", { name: b.name });
    return { project: e.project };
  });
  on("POST", "/rpc/v1/projects/{id}/owners", (b, p) => {
    const e = w.projects.find((x) => x.project?.project_id === p.id);
    e.project.owners = e.project.owners.filter((o) => !(o.kind === b.owner.kind && o.id === b.owner.id));
    if (b.assigned) e.project.owners.push(b.owner);
    return { project: e.project };
  });
  on("GET", "/rpc/v1/projects/{id}/tasks", () => ({ tasks: [] }));
  on("POST", "/rpc/v1/projects/{id}/tasks", (b) => ({ task: b }));
  on("GET", "/rpc/v1/team/inbox", () => ({ items: [] }));
  on("POST", "/rpc/v1/team/dispatch", () => ({ ok: true }));
  on("GET", "/rpc/v1/audit", () => ({ entries: w.audit }));
  on("GET", "/rpc/v1/board", () => ({ board: w.board }));
  on("PUT", "/rpc/v1/board", (b) => ({ board: (w.board = b) }));
  on("GET", "/rpc/v1/desktop/prefs", () => ({ prefs: w.desktopPrefs || { keep_in_tray: true, notify_finished: true, notify_asking: true, notify_messages: true }, start_at_login: false }));
  on("PUT", "/rpc/v1/desktop/prefs", (b) => ({ prefs: (w.desktopPrefs = { keep_in_tray: true, notify_finished: true, notify_asking: true, notify_messages: true, ...(w.desktopPrefs || {}), ...b }), start_at_login: Boolean(b.start_at_login) }));
  on("GET", "/rpc/v1/drive/status", () => ({ hud: { active: false, halted: false, intent: "" }, blocked_apps: ["1password"], environment: null }));
  on("GET", "/rpc/v1/drive/targets", () => ({}));
  on("GET", "/rpc/v1/drive/frame", () => fail(409, "no active Local Skydive session — start a session first"));
  for (const what of ["start", "halt", "steer"]) on("POST", `/rpc/v1/drive/${what}`, () => ({ ok: true }));
  on("GET", "/rpc/v1/assets", () => ({ assets: w.assets }));
  on("GET", "/rpc/v1/studio/health", () => ({ online: false }));
  on("POST", "/rpc/v1/studio/produce", () => fail(502, "Studio V2 is not running."));
  on("GET", "/rpc/v1/devices", () => ({ devices: w.devices }));
  on("POST", "/rpc/v1/devices/pairing", () => ({ pairing: { code: "482913", expires_at: now(), attempts_left: 5 } }));
  on("POST", "/rpc/v1/devices/pair", (b) => (b.code === "482913" ? { device: { name: b.name }, key: "test-key" } : fail(401, "That code is not right.")));
  on("POST", "/rpc/v1/devices/{id}/unpair", (b, p) => { w.devices.find((d) => d.device_id === p.id).active = false; return { unpaired: true }; });
  on("GET", "/rpc/v1/pages", () => ({ pages: w.pages }));
  on("DELETE", "/rpc/v1/pages/{slug}", (b, p) => { w.pages = w.pages.filter((x) => x.slug !== p.slug); return { ok: true }; });
  on("GET", "/rpc/v1/voice/status", () => ({ inventory: {}, settings: w.voice, playback_state: "Idle" }));
  on("GET", "/rpc/v1/voice/settings", () => ({ settings: w.voice }));
  on("PUT", "/rpc/v1/voice/settings", (b) => ({ settings: (w.voice = b) }));
  on("POST", "/rpc/v1/voice/speak", () => ({ chunks: [] }));
  on("POST", "/rpc/v1/voice/interrupt", () => ({ interrupted: true }));
  on("POST", "/rpc/v1/voice/transcribe", (b) => (Buffer.from(b.wav_base64, "base64").subarray(0, 4).toString() === "RIFF" ? { utterance: { text: "words from the microphone" } } : fail(400, "not a WAV")));

  // ---- Turns and questions
  on("POST", "/rpc/v1/turns", (b) => {
    const thread = b.thread_id ? threadOf(b.thread_id) : w.threads[b.bot_id][0];
    if (!thread) return fail(404, "That chat is gone.");
    if (b.text.includes("refuse")) return fail(400, "This bot has no AI yet. Choose one in its settings.");
    const busy = [...w.turns.values()].some((t) => t.thread_id === thread.thread_id);
    const attachments = (b.attachments || []).map((id) => { const a = w.assets.find((x) => x.asset_id === id); return { asset_id: id, name: a?.filename, mime: a?.mime_type, bytes: a?.size_bytes }; });
    const t = { turn_id: randomUUID(), bot_id: b.bot_id, thread_id: thread.thread_id, state: "queued", started_at: now(), text: "", thinking: "", tools: [], seq: 0, input: b.text };
    const message = w.addMessage(thread.thread_id, "user", "You", b.text, { attachments, turn_id: t.turn_id });
    w.turns.set(t.turn_id, t);
    if (busy) publish("queue.changed", { thread_id: thread.thread_id }); else setTimeout(() => run(t), 5);
    return { turn_id: t.turn_id, thread_id: thread.thread_id, message, queued: busy };
  });
  on("GET", "/rpc/v1/turns", () => ({ turns: [...w.turns.values()].map(turnRow) }));
  on("POST", "/rpc/v1/turns/{id}/stop", (b, p) => {
    const t = w.turns.get(p.id);
    if (!t) return fail(404, "That turn is over.");
    if (t.state === "queued") {
      w.turns.delete(p.id);
      w.messages[t.thread_id] = w.messages[t.thread_id].filter((m) => m.turn_id !== p.id);
      publish("queue.changed", { thread_id: t.thread_id });
      publish("turn.finished", { turn_id: p.id, thread_id: t.thread_id, bot_id: t.bot_id, ok: false, stopped_early: true, error: null, message: null });
      return { ok: true };
    }
    t.stop = true;
    for (const a of [...w.asks.values()]) if (a.turn_id === p.id) closeAsk(a.ask_id, { answer: "deny" });
    return { ok: true };
  });
  on("POST", "/rpc/v1/turns/{id}/steer", (b, p) => { const t = w.turns.get(p.id); if (!t) return fail(404, "That turn is over."); t.steered = b.text; w.addMessage(t.thread_id, "user", "You", b.text, { turn_id: p.id }); publish("thread.changed", { thread_id: t.thread_id, bot_id: t.bot_id }); return { steered: true }; });
  on("POST", "/rpc/v1/threads/{id}/continue", (b, p) => {
    const thread = threadOf(p.id);
    const t = { turn_id: randomUUID(), bot_id: thread.bot_id, thread_id: p.id, state: "queued", text: "", thinking: "", tools: [], seq: 0, input: "go on" };
    w.turns.set(t.turn_id, t);
    setTimeout(() => run(t), 5);
    return { turn_id: t.turn_id, thread_id: p.id, queued: false };
  });
  on("GET", "/rpc/v1/asks", () => ({ asks: [...w.asks.values()] }));
  on("POST", "/rpc/v1/asks/{id}/answer", (b, p) => (closeAsk(p.id, b) ? { ok: true } : fail(404, "That question was already answered.")));

  // ---- Chats
  on("GET", "/rpc/v1/bots/{id}/threads", (b, p) => ({ threads: w.threads[p.id] || [] }));
  on("POST", "/rpc/v1/bots/{id}/threads", (b, p) => ({ thread: w.addThread(p.id, b.title) }));
  on("GET", "/rpc/v1/threads/{id}/messages", (b, p) => ({ messages: w.messages[p.id] || [] }));
  on("PATCH", "/rpc/v1/threads/{id}", (b, p) => {
    const t = threadOf(p.id);
    if (b.main) for (const o of w.threads[t.bot_id]) o.main = false;
    Object.assign(t, b);
    publish("thread.changed", { thread_id: p.id, bot_id: t.bot_id });
    return { thread: t };
  });
  on("DELETE", "/rpc/v1/threads/{id}", (b, p) => { const t = threadOf(p.id); w.threads[t.bot_id] = w.threads[t.bot_id].filter((x) => x !== t); publish("thread.changed", { thread_id: p.id, bot_id: t.bot_id }); return { ok: true }; });
  on("POST", "/rpc/v1/threads/{id}/branch", (b, p) => {
    const from = threadOf(p.id);
    const t = w.addThread(from.bot_id, `${from.title} (branch)`);
    for (const m of w.messages[p.id]) { if (m.id > b.message_id) break; w.addMessage(t.thread_id, m.role, m.sender, m.content); }
    return { thread: t };
  });
  on("GET", "/rpc/v1/threads/{id}/context", () => ({ used_tokens: 41200, limit_tokens: 200000, percent: 21, estimated: false, parts: { instructions: 2200, summary: 0, messages: 39000 }, summarised: false, busy: false }));
  on("POST", "/rpc/v1/threads/{id}/compact", (b, p) => { setTimeout(() => publish("thread.compacted", { thread_id: p.id, bot_id: threadOf(p.id).bot_id, ok: true, error: null }), 30); return { compacting: true }; });
  on("PUT", "/rpc/v1/threads/{id}/draft", (b, p) => { const t = threadOf(p.id); if (t) t.draft = b.text; publish("thread.changed", { thread_id: p.id, bot_id: t?.bot_id }); return { ok: true }; });
  on("GET", "/rpc/v1/threads/{id}/checkpoints", (b, p) => ({ checkpoints: [{ id: 1, thread_id: p.id, bot_id: "codemonkey", workspace_dir: "/tmp/bots/codemonkey", before_commit: "abcdef1234567", after_commit: "1234567abcdef", created_at: now(), files: [{ path: "src/main.rs", how: "changed", added: 3, removed: 1 }], undone: Boolean(w.undone) }] }));
  on("GET", "/rpc/v1/threads/{id}/checkpoints/{n}/patch", () => ({ patch: "-old line\n+<b>new line</b>" }));
  for (const what of ["undo", "redo"]) on("POST", `/rpc/v1/threads/{id}/checkpoints/{n}/${what}`, () => { w.undone = what === "undo"; return { restored: {}, files: ["src/main.rs"], kept: what === "undo" ? ["notes.md"] : [] }; });
  on("POST", "/rpc/v1/messages/{id}/react", (b, p) => {
    const m = Object.values(w.messages).flat().find((x) => x.id === Number(p.id));
    m.reactions = m.reactions.includes(b.emoji) ? m.reactions.filter((e) => e !== b.emoji) : [...m.reactions, b.emoji];
    return { message: m };
  });
  on("GET", "/rpc/v1/chats/search", (b, p, q) => ({
    hits: Object.values(w.messages).flat().filter((m) => m.content.toLowerCase().includes(q.get("q").toLowerCase())).slice(0, 20)
      .map((m) => ({ thread_id: m.thread_id, bot_id: threadOf(m.thread_id).bot_id, title: threadOf(m.thread_id).title, message_id: m.id, snippet: m.content.slice(0, 120), at: m.created_at })),
  }));

  // ---- AIs
  on("GET", "/rpc/v1/engines/{id}/models", (b, p) => ({ models: [{ id: `${p.id}-large`, label: "Large", efforts: ["low", "medium", "high"] }, { id: `${p.id}-small`, label: "Small", efforts: [] }], from: "program" }));
  on("POST", "/rpc/v1/engines/{id}/install", (b, p) => { w.installing = p.id; return { state: "installing", line: "Fetching…", percent: 10 }; });
  on("GET", "/rpc/v1/engines/{id}/install", (b, p) => { const e = w.engines.find((x) => x.id === p.id); e.installed = true; return { state: "installed", line: "Installed", percent: 100 }; });
  on("GET", "/rpc/v1/engines/{id}/latest", () => ({ ours: "1.0.0", listed: "1.1.0", behind: true }));
  on("GET", "/rpc/v1/usage", () => ({
    bots: [{ id: "codemonkey", turns: 12, prompt_tokens: 120000, completion_tokens: 9000 }],
    engines: [{ id: "claude", turns: 12, prompt_tokens: 120000, completion_tokens: 9000 }],
    limits: [{ engine: "claude", name: "5-hour", used_percent: 42, resets_at: new Date(Date.now() + 7.2e6).toISOString() }, { engine: "claude", name: "Week", used_percent: 88, resets_at: new Date(Date.now() + 3e8).toISOString() }],
  }));

  // ---- Team and automation
  const crud = (base, list, one, make, event) => {
    on("GET", base, () => ({ [list]: w[list] }));
    on("POST", base, (b) => { const item = { id: randomUUID(), ...make, ...b }; w[list].push(item); if (event) publish(event, { [one]: item }); return { [one]: item }; });
    on("PATCH", `${base}/{id}`, (b, p) => { const item = w[list].find((x) => x.id === p.id); if (!item) return fail(404, "That is gone."); Object.assign(item, b); if (event) publish(event, { [one]: item }); return { [one]: item }; });
    on("DELETE", `${base}/{id}`, (b, p) => { w[list] = w[list].filter((x) => x.id !== p.id); return { ok: true }; });
  };
  crud("/rpc/v1/tasks", "tasks", "task", { status: "todo", notes: "" }, "task.changed");
  crud("/rpc/v1/schedules", "schedules", "schedule", { enabled: true }, "schedule.changed");
  crud("/rpc/v1/triggers", "triggers", "trigger", { enabled: true, cooldown_seconds: 0 });
  routes.unshift({ method: "POST", pattern: "/rpc/v1/triggers", re: /^\/rpc\/v1\/triggers$/, fn: (b) => { const t = { id: randomUUID(), enabled: true, ...b }; w.triggers.push(t); return { trigger: t, address: b.kind === "webhook" ? "/hooks/secret-key-1234" : null }; } });
  crud("/rpc/v1/skills", "skills", "skill", { bot_ids: [], enabled: true });
  on("POST", "/rpc/v1/schedules/{id}/run", () => ({ ok: true }));
  on("GET", "/rpc/v1/scheduled-messages", () => ({ messages: w.scheduledMessages }));
  on("POST", "/rpc/v1/scheduled-messages", (b) => { const m = { id: randomUUID(), ...b }; w.scheduledMessages.push(m); return { message: m }; });
  on("DELETE", "/rpc/v1/scheduled-messages/{id}", (b, p) => { w.scheduledMessages = w.scheduledMessages.filter((x) => x.id !== p.id); return { ok: true }; });
  on("GET", "/rpc/v1/handoffs", () => ({ handoffs: w.handoffs }));
  on("POST", "/rpc/v1/handoffs/{id}/stop", (b, p) => { const x = w.handoffs.find((h) => h.id === p.id); x.state = "stopped"; publish("handoff.changed", { handoff: x }); return { ok: true }; });
  on("POST", "/rpc/v1/handoffs/{id}/steer", () => ({ steered: true }));
  on("GET", "/rpc/v1/channels", () => {
    for (const t of w.teams) {
      let c = w.channels.find((x) => x.team_id === t.team_id);
      if (!c && t.members.length) { w.channels.push((c = { id: randomUUID(), team_id: t.team_id, burst_mode: false })); w.channelMessages[c.id] = []; }
      if (c) Object.assign(c, { name: t.name, members: [...t.members], lead: t.chief_bot_id });
    }
    return { channels: w.channels };
  });
  on("POST", "/rpc/v1/channels", (b) => { const c = { id: randomUUID(), members: [], ...b }; w.channels.push(c); w.channelMessages[c.id] = []; return { channel: c }; });
  on("GET", "/rpc/v1/channels/{id}", (b, p) => { const c = w.channels.find((x) => x.id === p.id); return { channel: c, messages: w.channelMessages[p.id], members: c.members }; });
  on("PATCH", "/rpc/v1/channels/{id}", (b, p) => ({ channel: Object.assign(w.channels.find((x) => x.id === p.id), b) }));
  on("DELETE", "/rpc/v1/channels/{id}", (b, p) => { w.channels = w.channels.filter((x) => x.id !== p.id); return { ok: true }; });
  on("POST", "/rpc/v1/channels/{id}/members", (b, p) => { const c = w.channels.find((x) => x.id === p.id); c.members.push({ bot_id: b.bot_id }); return { member: b }; });
  on("GET", "/rpc/v1/channels/{id}/messages", (b, p) => ({ messages: w.channelMessages[p.id] || [], members: [] }));
  on("POST", "/rpc/v1/channels/{id}/messages", (b, p) => {
    const add = (sender_id, sender_is_bot, body) => { const m = { id: randomUUID(), channel_id: p.id, sender_id, sender_is_bot, body, created_at: now() }; w.channelMessages[p.id].push(m); publish("channel.message", { message: m }); return m; };
    const message = add(b.sender_id || "you", false, b.body);
    setTimeout(() => add("palette", true, "On it, **team**."), 60);
    return { message };
  });
  on("POST", "/rpc/v1/channels/{id}/stop", () => ({ ok: true }));
  on("GET", "/rpc/v1/inbox", () => ({ items: [...[...w.asks.values()].map((a) => ({ id: `ask-${a.ask_id}`, kind: "question", title: a.summary, body: a.detail, bot_id: a.bot_id, thread_id: a.thread_id, ask_id: a.ask_id, at: now(), read: false })), ...w.inbox] }));
  on("POST", "/rpc/v1/inbox/read-all", () => { for (const i of w.inbox) i.read = true; return { ok: true }; });
  on("POST", "/rpc/v1/inbox/{id}/read", (b, p) => { const i = w.inbox.find((x) => x.id === p.id); if (i) i.read = true; return { ok: true }; });
  on("GET", "/rpc/v1/bursts", () => ({ bursts: w.bursts }));
  on("POST", "/rpc/v1/bursts/{id}/{what}", (b, p) => { const x = w.bursts.find((y) => y.id === p.id); x.state = p.what === "cancel" ? "cancelled" : "running"; publish("burst.changed", { burst: x }); return { burst: x }; });
  on("GET", "/rpc/v1/reviews", () => ({ bots: ["moxie"], reviews: [{ id: "r1", bot_id: "moxie", thread_id: w.main.thread_id, excerpt: "The page is written.", at: now() }] }));
  on("PUT", "/rpc/v1/reviews/bots/{id}", (b, p) => ({ bot_id: p.id, on: b.on }));
  on("POST", "/rpc/v1/reviews/{id}/answer", () => ({ ok: true }));
  on("GET", "/rpc/v1/chief/changes", () => ({ changes: [{ id: "c1", at: now(), title: "Moxie moved", lines: ["Team: Studio"], bot_id: "moxie", undone: false }] }));
  on("GET", "/rpc/v1/team/archived", () => ({ bot_ids: [] }));
  on("GET", "/rpc/v1/chief/settings", () => ({ settings: w.chiefSettings }));
  on("PUT", "/rpc/v1/chief/settings", (b) => ({ settings: (w.chiefSettings = b) }));
  on("POST", "/rpc/v1/chief/brief", () => ({ ok: true }));

  // ---- Tools
  on("GET", "/rpc/v1/mcp/servers", () => ({ servers: w.mcp }));
  on("POST", "/rpc/v1/mcp/servers", (b) => { const s = { enabled: true, tools: [], bot_ids: [], ...b }; w.mcp.push(s); return { server: s }; });
  on("PATCH", "/rpc/v1/mcp/servers/{id}", (b, p) => ({ server: Object.assign(w.mcp.find((s) => s.server_id === p.id), b) }));
  on("DELETE", "/rpc/v1/mcp/servers/{id}", (b, p) => { w.mcp = w.mcp.filter((s) => s.server_id !== p.id); return { ok: true }; });
  on("PUT", "/rpc/v1/mcp/servers/{id}/bots", (b, p) => ({ server: Object.assign(w.mcp.find((s) => s.server_id === p.id), b) }));
  on("POST", "/rpc/v1/mcp/servers/{id}/probe", (b, p) => ({ tools: w.mcp.find((s) => s.server_id === p.id).tools }));
  on("GET", "/rpc/v1/email/accounts", () => ({ accounts: w.emailAccounts }));
  on("POST", "/rpc/v1/email/accounts", (b) => { w.emailAccounts.push(b); return { account: b }; });
  on("DELETE", "/rpc/v1/email/accounts/{id}", (b, p) => { w.emailAccounts = w.emailAccounts.filter((a) => a.account_id !== p.id); return { ok: true }; });
  on("POST", "/rpc/v1/email/accounts/{id}/test", () => ({ ok: true }));
  on("GET", "/rpc/v1/email/drafts", () => ({ drafts: w.drafts }));
  on("POST", "/rpc/v1/email/drafts/{id}/send", (b, p) => ({ draft: Object.assign(w.drafts.find((d) => d.draft_id === p.id), { status: "sent" }) }));
  on("POST", "/rpc/v1/email/drafts/{id}/reject", (b, p) => ({ draft: Object.assign(w.drafts.find((d) => d.draft_id === p.id), { status: "rejected" }) }));
  on("GET", "/rpc/v1/secrets", () => w.secrets);
  on("PUT", "/rpc/v1/secrets/connection", (b) => { w.secrets.token = `…${(b.token || "").slice(-4)}`; return w.secrets; });
  on("PUT", "/rpc/v1/secrets/bots", (b) => Object.assign(w.secrets, b));
  on("GET", "/rpc/v1/computers", () => ({ computers: w.computers }));
  for (const [what, state] of [["start", "on"], ["stop", "off"], ["reset", "off"]]) on("POST", `/rpc/v1/computers/{id}/${what}`, (b, p) => { let c = w.computers.find((x) => x.bot_id === p.id); if (!c) w.computers.push((c = { bot_id: p.id })); c.state = state; return { computer: c }; });
  on("GET", "/rpc/v1/pictures/settings", () => ({ settings: w.pictureSettings, drawers: [{ id: "openai", label: "OpenAI" }] }));
  on("PUT", "/rpc/v1/pictures/settings", (b) => ({ settings: Object.assign(w.pictureSettings, b) }));
  on("POST", "/rpc/v1/pictures", (b) => { const p = { picture_id: randomUUID(), bot_id: b.bot_id, thread_id: b.thread_id, prompt: b.prompt, drawer: b.drawer || "openai", label: "OpenAI", state: "drawing", asset_id: null, problem: null, created_at: now() }; w.pictures.unshift(p); setTimeout(() => { Object.assign(p, { state: "done", asset_id: w.assets[0].asset_id }); publish("picture.changed", { picture: p }); }, 60); return { picture: p }; });
  on("GET", "/rpc/v1/pictures", () => ({ pictures: w.pictures }));
  for (const what of ["comfyui", "blender"]) { on("GET", `/rpc/v1/${what}`, () => w[what]); on("PUT", `/rpc/v1/${what}`, (b) => Object.assign(w[what], b)); }
  on("POST", "/rpc/v1/memory/reindex", () => ({ ok: true, notes: 12 }));
  on("GET", "/rpc/v1/memory/search", (b, p, q) => ({ hits: [{ bank_id: "codex", rel_path: "20 Projects/Catbot.md", title: "Catbot", summary: "The bot app", snippet: `…${q.get("q")}…` }] }));
  on("GET", "/rpc/v1/memory/note", (b, p, q) => (q.get("path").startsWith("Missing") ? fail(404, "No note by that name.") : { bank: q.get("bank"), path: q.get("path"), title: q.get("path"), text: `# ${q.get("path")}\n\nSee [[People/Ada|Ada]] and [[Missing note]].\n\n<b>plain</b>` }));

  // ---- Codex settings & Markdown Browser
  let codexSettings = { path: "/tmp/catbot-test/VaultCodex", source: "own", source_label: "Catbot made this" };
  const fakeNotes = {
    codex: {
      tree: [
        { path: "10 People", is_folder: true },
        { path: "10 People/Ada.md", is_folder: false },
        { path: "20 Projects", is_folder: true },
        { path: "20 Projects/Catbot.md", is_folder: false },
        { path: "00 Home.md", is_folder: false },
      ],
      notes: {
        "00 Home.md": {
          text: "# Codex Home\n\nSee [[20 Projects/Catbot|Catbot]] and [[Missing note]].\n\n<b>plain</b>",
          properties: [{ key: "type", value: "home" }, { key: "summary", value: "Front door of the Codex." }],
          links: [{ target: "20 Projects/Catbot", resolved: "20 Projects/Catbot.md" }, { target: "Missing note", resolved: null }],
          images: [],
          backlinks: ["20 Projects/Catbot.md"],
        },
        "20 Projects/Catbot.md": {
          text: "# Catbot\n\nBuilt with [[10 People/Ada|Ada]]. Back to [[00 Home|Home]].\n\n<b>plain</b>",
          properties: [{ key: "type", value: "project" }, { key: "summary", value: "The bot app." }],
          links: [{ target: "10 People/Ada", resolved: "10 People/Ada.md" }, { target: "00 Home", resolved: "00 Home.md" }],
          images: [],
          backlinks: ["00 Home.md"],
        },
        "10 People/Ada.md": {
          text: "# Ada\n\nWorks on [[20 Projects/Catbot|Catbot]].\n\n<b>plain</b>",
          properties: [{ key: "type", value: "person" }],
          links: [{ target: "20 Projects/Catbot", resolved: "20 Projects/Catbot.md" }],
          images: [],
          backlinks: ["20 Projects/Catbot.md"],
        },
      },
    },
    "catbot-memory": {
      tree: [{ path: "Home.md", is_folder: false }],
      notes: {
        "Home.md": {
          text: "# Memory\n\nSee [[Codex/00 Home|Codex Home]].",
          properties: [{ key: "type", value: "home" }],
          links: [{ target: "Codex/00 Home", resolved: "Codex/00 Home.md" }],
          images: [],
          backlinks: [],
        },
      },
    },
  };
  on("GET", "/rpc/v1/settings/codex", () => codexSettings);
  on("POST", "/rpc/v1/settings/codex", (b) => {
    if (!b.path) return fail(400, "Choose a folder path.");
    codexSettings = { path: b.path, source: "saved", source_label: "Chosen in Settings" };
    return { ok: true, ...codexSettings };
  });
  on("POST", "/rpc/v1/settings/codex/open", () => ({ ok: true, path: codexSettings.path }));
  on("POST", "/rpc/v1/notes/open-folder", (b) => ({ ok: true, bank: b.bank, path: codexSettings.path }));
  on("GET", "/rpc/v1/notes/vaults", () => ({
    vaults: [
      { bank: "codex", name: "Codex", path: codexSettings.path },
      { bank: "catbot-memory", name: "Memory", path: "/tmp/catbot-test/memory" },
    ],
  }));
  on("GET", "/rpc/v1/notes/tree", (b, p, q) => {
    const bank = q.get("bank");
    if (!fakeNotes[bank]) return fail(404, "No such vault.");
    return { bank, entries: fakeNotes[bank].tree };
  });
  on("GET", "/rpc/v1/notes/note", (b, p, q) => {
    let bank = q.get("bank");
    let notePath = q.get("path");
    if (bank === "catbot-memory" && notePath.startsWith("Codex/")) {
      bank = "codex";
      notePath = notePath.slice("Codex/".length);
    }
    const found = fakeNotes[bank]?.notes[notePath];
    if (!found) return fail(404, "There is no such note.");
    return { bank, path: notePath, ...found };
  });

  // ---- The tests' own handles
  on("POST", "/__test/ask", (b) => { ask({ turn_id: randomUUID(), thread_id: b.thread_id || w.main.thread_id, bot_id: b.bot_id || "codemonkey" }, b); return { ok: true }; });
  // A question whose event never arrives.
  on("POST", "/__test/silent-ask", () => { w.asks.set("silent", { ask_id: "silent", turn_id: "t", thread_id: w.main.thread_id, bot_id: "codemonkey", action_kind: "shell.run", summary: "Run ls", detail: "ls", choices: [] }); return { ok: true }; });
  on("POST", "/__test/drop-streams", () => { for (const r of streams) r.destroy(); streams.clear(); return { ok: true }; });
  on("POST", "/__test/publish", (b) => { publish(b.topic, b.payload); return { ok: true }; });
  on("POST", "/__test/missing", (b) => { absent = b.paths; return { ok: true }; });

  const page = readFileSync.bind(null);
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const raw = Buffer.concat(chunks);
    const type = (t, extra = {}) => res.writeHead(200, { "content-type": t, ...extra });

    if (url.pathname === "/") {
      type(TYPES[".html"], CSP ? { "content-security-policy": CSP } : {});
      return res.end(page(path.join(ASSETS, "index.html"), "utf8").replaceAll("{{v}}", "test"));
    }
    if (url.pathname === "/assets/version.json") { type("application/json"); return res.end('{"version":"test"}'); }
    if (url.pathname.startsWith("/assets/")) {
      const file = path.join(ASSETS, path.normalize(url.pathname.slice(8).replace(/^v-[^/]+\//, "")));
      if (!file.startsWith(ASSETS) || !existsSync(file)) { res.writeHead(404); return res.end(); }
      type(TYPES[path.extname(file)] || "application/octet-stream", { "cache-control": "no-store" });
      return res.end(page(file));
    }
    const open = !locked || url.pathname.startsWith("/pages/") || url.pathname === "/rpc/v1/devices/pair";
    if (!open && req.headers.authorization !== "Bearer test-key" && !(url.pathname.startsWith("/stream") && url.searchParams.get("k") === "test-key")) { res.writeHead(401); return res.end(); }
    if (url.pathname === "/stream/v1/events") {
      type("text/event-stream", { "cache-control": "no-store" });
      res.write(": hello\n\n");
      streams.add(res);
      return req.on("close", () => streams.delete(res));
    }
    if (url.pathname.startsWith("/pages/")) { type("text/html", { "content-security-policy": "sandbox allow-scripts; default-src 'self' 'unsafe-inline' data:" }); return res.end("<h1 style='color:white'>Snake</h1><script>parent.postMessage({catbotStageConsole:1,level:'log',msg:'ready'},'*')</script>"); }
    const blob = url.pathname.match(/^\/rpc\/v1\/assets\/([^/]+)\/blob$/);
    if (blob) { const up = w.uploads[blob[1]]; type(up?.type || "image/png"); return res.end(up?.body || PNG); }
    calls.push({ method: req.method, path: url.pathname, body: raw.length < 20000 ? raw.toString() : "(big)" });
    if (absent.some((m) => url.pathname.startsWith(m))) { res.writeHead(404); return res.end(); }
    if (url.pathname === "/rpc/v1/assets/upload" && req.method === "POST") {
      await sleep(80);
      const name = decodeURIComponent(req.headers["x-file-name"] || "file");
      const mime = req.headers["content-type"];
      const a = { asset_id: randomUUID(), kind: mime.startsWith("image/") ? "image" : "document", filename: name, mime_type: mime, size_bytes: raw.length, producer_id: "upload", created_at: now() };
      w.uploads[a.asset_id] = { type: mime, body: raw };
      w.assets.unshift(a);
      type("application/json");
      return res.end(JSON.stringify({ asset: a }));
    }
    const same = routes.filter((r) => r.re.test(url.pathname));
    const route = same.find((r) => r.method === req.method);
    if (!route) { res.writeHead(same.length ? 405 : 404); return res.end(); }
    let answer;
    try { answer = route.fn(raw.length ? JSON.parse(raw) : {}, route.re.exec(url.pathname).groups || {}, url.searchParams); } catch (e) { answer = fail(500, String(e)); }
    const { __status = 200, ...body } = answer;
    res.writeHead(__status, { "content-type": "application/json" });
    res.end(JSON.stringify(body));
  });

  return new Promise((ok) => server.listen(port, "127.0.0.1", () => ok({
    url: `http://127.0.0.1:${server.address().port}`, world: w, calls, publish, server,
    close: () => { for (const r of streams) r.destroy(); server.closeAllConnections(); server.close(); },
  })));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const missing = process.argv.find((a) => a.startsWith("--missing="))?.slice(10).split(",") || [];
  const { url } = await startStandIn({ port: Number(process.argv[2]) || 8797, missing, wordDelay: 40 });
  console.log(`Stand-in ready: ${url}`);
}
