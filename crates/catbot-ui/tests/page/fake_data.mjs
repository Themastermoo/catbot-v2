// Made-up bots, chats and settings for the page's tests. No real data.
import { randomUUID } from "node:crypto";

export const now = () => new Date().toISOString();
const ago = (min) => new Date(Date.now() - min * 60000).toISOString();

const bot = (bot_id, name, title, color, mark, team_id, engine_id, model, extra = {}) => ({
  bot_id, name, title, color, mark, team_id, engine_id, model, effort: null, approval_mode: "default",
  instructions: `You are ${name}.`, default_slot_id: null, workspace_dir: `/tmp/bots/${bot_id}`,
  extra_folders: [], codex_access: true, backups: [], source: "v2", v2_customized: false, updated_at: ago(60), ...extra,
});

const engine = (id, name, group, extra = {}) => ({
  id, name, group, group_heading: { account: "Signed in with an account", api: "API keys", local: "On this computer" }[group],
  protocol: "x", base_url: "", key_env: `${id.toUpperCase()}_KEY`, needs_key: group === "api", key_page: "https://example.com/keys",
  program: id, install_hint: `npm i -g ${id}`, sign_in_hint: "", sign_in_with: group === "account" ? name : null, default_model: "",
  models: [{ id: "", label: "Default" }, { id: `${id}-large`, label: `${name} Large` }, { id: `${id}-small`, label: `${name} Small` }],
  installed: true, ready: true, key_last4: null, status_note: "Ready", ...extra,
});

export function makeWorld() {
  const threads = {};
  const messages = {};
  const addThread = (bot_id, title, extra = {}) => {
    const t = { thread_id: randomUUID(), bot_id, title, created_at: ago(300), updated_at: ago(5), archived: false, main: false, folder: null, draft: "", ...extra };
    (threads[bot_id] ||= []).push(t);
    messages[t.thread_id] = [];
    return t;
  };
  let nextId = 1;
  const addMessage = (thread_id, role, sender, content, extra = {}) => {
    const m = {
      id: nextId++, thread_id, role, sender, content, slot_id: null, usage: { prompt_tokens: 0, cached_prompt_tokens: 0, completion_tokens: 0 },
      tool_trace: [], created_at: now(), attachments: [], reactions: [], turn_id: null, stopped_early: false, ...extra,
    };
    messages[thread_id].push(m);
    return m;
  };

  const bots = [
    bot("chief", "Architect", "Chief of Staff", "blue", "robot-full", "headquarters", "claude", "opus"),
    bot("codemonkey", "Codemonkey", "Systems & Rust Engineer", "orange", "robot-full", "headquarters", "codex", null),
    bot("palette", "Palette", "Concept Artist", "pink", "cat-head", "studio", "ollama", "qwen4:8b"),
    bot("moxie", "Moxie", "Copy and marketing", "purple", "cat-visor", "studio", "openai", null),
    bot("scout", "Scout", "", "green", "robot-dog-head", null, "ollama", null),
  ];
  const main = addThread("codemonkey", "Main chat", { main: true });
  addThread("codemonkey", "Fix the login page", { folder: "Work" });
  addThread("codemonkey", "Old idea", { archived: true });
  for (const b of bots) if (b.bot_id !== "codemonkey") addThread(b.bot_id, "Main chat", { main: true });
  const asset = { asset_id: randomUUID(), kind: "image", filename: "cat.png", mime_type: "image/png", size_bytes: 68, sha256_hex: "", producer_id: "palette", parent_asset_id: null, created_at: ago(20) };

  addMessage(main.thread_id, "user", "You", "Can you check why the build is slow?");
  addMessage(main.thread_id, "assistant", "@codemonkey", [
    "## What I found", "", "The build spends most of its time in **two places**:", "",
    "1. Linking, about `40 s`", "2. Building the `web` crate twice", "   - once for the app", "   - once for the *tests*", "",
    "| Step | Before | After |", "|:--|--:|:-:|", "| Link | 40 s | 12 s |", "| Web | 80 s | 41 s |", "",
    "```rust", "fn main() {", "    println!(\"<b>not html</b>\");", "}", "```", "",
    "> Sharing one target folder fixes both.", "", "See [the Cargo book](https://doc.rust-lang.org/cargo/) for more.", "",
    `![The new chart](/rpc/v1/assets/${asset.asset_id}/blob)`,
  ].join("\n"), {
    slot_id: "codex", usage: { prompt_tokens: 1820, cached_prompt_tokens: 0, completion_tokens: 412 }, reactions: ["👍"],
    tool_trace: [
      { tool: "run_command", args: { command: "cd web && RUSTFLAGS= cargo build --timings" }, ok: true, output_preview: "Finished in 121 s" },
      { tool: "file_read", args: { path: "Cargo.toml" }, ok: true, output_preview: "[workspace]\nmembers = [...]" },
      { tool: "file_write", args: { path: "/etc/hosts" }, ok: false, output_preview: "outside this bot's folders" },
    ],
  });

  return {
    bots, threads, messages, addThread, addMessage, assets: [asset], uploads: {}, main,
    chief: "chief", device_keys: {},
    teams: [
      { team_id: "headquarters", name: "Headquarters", chief_bot_id: "chief", color: "blue", instructions: "Keep things simple.", sort_order: 0, members: ["codemonkey", "chief"], updated_at: ago(9) },
      { team_id: "studio", name: "Studio", chief_bot_id: "palette", color: "pink", instructions: "", sort_order: 1, members: ["palette", "moxie"], updated_at: ago(9) },
    ],
    engines: [
      engine("claude", "Claude Code", "account"),
      engine("codex", "Codex", "account"),
      engine("grok", "Grok CLI", "account", { ready: false, installed: false, status_note: "Grok CLI is not on this computer." }),
      engine("openai", "OpenAI API", "api", { ready: false, status_note: "Needs a key." }),
      engine("gemini", "Gemini API", "api", { key_last4: "…9x2k" }),
      engine("ollama", "Ollama", "local", { sign_in_with: null }),
    ],
    projects: ["Catbot", "Space Arcade", "Health Hub", "Tree Work", "Orc Warband"].map((name, i) => ({
      name, root_path: `/tmp/Projects/${name.replace(/ /g, "")}`, saved: i < 2,
      project: i < 2 ? { project_id: randomUUID(), name, owners: i === 0 ? [{ kind: "bot", id: "codemonkey" }] : [], root_path: `/tmp/Projects/${name}` } : null,
    })),
    channels: [], channelMessages: {}, turns: new Map(), asks: new Map(),
    inbox: [
      { id: "i1", kind: "news", title: "Palette finished the cover", body: "The cover for Space Arcade is on the Stage.", bot_id: "palette", thread_id: null, at: ago(12), read: false },
      { id: "i2", kind: "needs_fixing", title: "OpenAI API needs a key", body: "Moxie cannot answer until it has one.", bot_id: "moxie", at: ago(50), read: false },
    ],
    handoffs: [{ id: randomUUID(), from_bot: "chief", to_bot: "codemonkey", goal: "Check the tests", state: "running", thread_id: main.thread_id, report: "", started_at: ago(3) }],
    tasks: [
      { id: randomUUID(), title: "Write the release notes", notes: "Keep it short", status: "todo", bot_id: "moxie", project_id: null },
      { id: randomUUID(), title: "Speed up the build", notes: "", status: "doing", bot_id: "codemonkey", project_id: null },
    ],
    schedules: [{ id: randomUUID(), name: "Morning check", bot_id: "chief", prompt: "Look at the inbox.", when: { kind: "daily", time: "08:30" }, time_zone: "America/Chicago", enabled: true, next_run_at: new Date(Date.now() + 3.6e6).toISOString(), thread_id: null }],
    scheduledMessages: [],
    bursts: [{ id: "b1", bot_id: "codemonkey", thread_id: main.thread_id, task: "Check each crate", instructions: "", parts: [{ item: "api", title: "api", state: "queued" }, { item: "ui", title: "ui", state: "queued" }], state: "proposed", note: null, created_at: now() }],
    triggers: [{ id: randomUUID(), kind: "event", name: "On a new page", on_event_topic: "stage.page", payload_contains: null, bot_id: "moxie", prompt: "Write a line about it.", enabled: true, cooldown_seconds: 60, last_fired_at: null, fire_count: 0 }],
    chiefSettings: { watch: true, brief: { on: false, time: "08:00", days: [1, 2, 3, 4, 5] } },
    mcp: [{ server_id: "files", name: "Files", transport: "stdio", target: "mcp-files", args: [], env_vars: ["FILES_TOKEN"], enabled: true, tools: [{ name: "read", description: "Read a file" }], bot_ids: [] }],
    emailAccounts: [{ account_id: "home", label: "Home", from_address: "me@example.com", smtp_host: "smtp.example.com", smtp_port: 587, secret_env_var: "MAIL_PW", enabled: true }],
    drafts: [{ draft_id: randomUUID(), account_id: "home", bot_id: "moxie", to_address: "you@example.com", subject: "Hello", body: "A short note.", status: "draft", created_at: ago(30) }],
    skills: [{ id: "tidy", name: "Tidy a folder", description: "Sort files by kind.", kind: "skill", source: "you", body: "1. Look\n2. Sort", bot_ids: [], enabled: true }],
    pages: [{ slug: "snake", title: "Snake", bot_id: "codemonkey", content_type: "text/html", body: "", published: true, updated_at: ago(40) }],
    audit: [{ id: 1, request_id: "r", bot_id: "codemonkey", action_kind: "shell.run", summary: "cargo build", decision: "Allowed once", recorded_at: ago(9) }],
    devices: [{ device_id: randomUUID(), name: "Phone", active: true, paired_at: ago(9000) }],
    slots: [{ slot: { id: "ollama:qwen4", model_name: "qwen4:8b", supports_vision: true, tier: "fast", vram_mb: 8192, context_tokens: 32768 }, preferred_gpu_id: "amd-0" }],
    computers: [{ bot_id: "codemonkey", state: "off" }],
    pictureSettings: { drawer: "ask", models: {}, bots: true }, pictures: [],
    comfyui: { settings: { enabled: true, url: "http://127.0.0.1:8188", bot_ids: [], all_bots: false, image_workflow: "" }, open: false, problem: "ComfyUI does not answer.", installs: [], workflows: [] },
    blender: { host: "127.0.0.1", port: 9876, online: true, bot_ids: [] },
    secrets: { program: true, connected: true, token: "…a1b2", vaults: ["Bots"], bot_ids: ["moxie"], uses: [{ at: now(), bot_id: "moxie", reference: "op://Bots/Mail/password", how: "a command" }] },
    voice: { listen_enabled: true, listen_engine: "whisper", listen_model: "base", stt_endpoint: null, auto_send: false, reply_enabled: true, reply_engine: "kokoro", default_voice: "af_heart", tts_endpoint: null, first_chunk_min_chars: 20, soft_clause_chars: 80, max_chunk_chars: 240, updated_at: now() },
    board: null,
  };
}

// A 1×1 picture.
export const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPj/HwADBwIAMCbHYQAAAABJRU5ErkJggg==", "base64");
