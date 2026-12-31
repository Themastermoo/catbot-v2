// One bot's settings: who it is, its AI and the ones that stand in, its folders, and how it asks.
import { h, fill } from "../dom.js";
import { state, botById, engineById, load } from "../store.js";
import { get, post, del, id, hasDeviceKey } from "../api.js";
import { openDialog, attempt, confirmDialog, toast } from "../dialogs.js";
import { saveBot, APPROVALS } from "../bot_store.js";
import { slug, shortWhen } from "../words.js";
import { byHeading } from "./engines.js";
import { modelsOf } from "./model_menu.js";
import { lookPickers } from "./looks.js";

const engineOptions = () => byHeading().map(([head, list]) => h("optgroup", { label: head }, list.map((e) => h("option", { value: e.id }, `${e.name}${e.ready ? " ✓" : ""}`))));

const CUSTOM_MODEL = "__custom__";

function modelSelectBox(engineId, model, onChange) {
  const select = h("select", { "aria-label": "Model" });
  const custom = h("input", { type: "text", class: "filter-input", placeholder: "Custom model id", "aria-label": "Custom model", hidden: true });
  const note = h("small", { class: "mono" });
  const about = { models: [] };

  const syncValue = (val) => {
    const clean = (val || "").trim();
    const known = about.models.some((m) => m.id === clean);
    if (!clean) {
      select.value = "";
      custom.hidden = true;
      custom.value = "";
    } else if (known) {
      select.value = clean;
      custom.hidden = true;
      custom.value = "";
    } else {
      select.value = CUSTOM_MODEL;
      custom.hidden = false;
      custom.value = clean;
    }
  };

  const value = () => (select.value === CUSTOM_MODEL ? custom.value.trim() : select.value.trim());

  select.addEventListener("change", () => {
    custom.hidden = select.value !== CUSTOM_MODEL;
    if (!custom.hidden) custom.focus();
    onChange?.();
  });
  custom.addEventListener("input", () => onChange?.());

  const load = async (forEngine, ask, keepVal) => {
    const want = keepVal !== undefined ? keepVal : value();
    const { models, from, error } = await modelsOf(forEngine, ask);
    about.models = models;
    fill(select,
      h("option", { value: "" }, "Default"),
      models.map((m) => h("option", { value: m.id }, m.label && m.label !== m.id ? `${m.label} (${m.id})` : m.id)),
      h("option", { value: CUSTOM_MODEL }, "Other model…"),
    );
    syncValue(want);
    if (error) {
      note.textContent = `${models.length} models · ${error}`;
    } else {
      const src = { program: "from program", api: "from API", "built-in": "built-in" }[from] || from;
      note.textContent = `${models.length} model${models.length === 1 ? "" : "s"} (${src})`;
    }
    if (ask) toast(error || `${models.length} models.`, error ? "error" : "info");
  };

  load(engineId, false, model || "");
  return { select, custom, note, about, value, load };
}

function modelBox(engineId, model) {
  const list = h("datalist", { id: `models-${Math.random().toString(36).slice(2)}` });
  const input = h("input", { type: "text", value: model || "", placeholder: "Default", list: list.id, "aria-label": "Model" });
  const about = { efforts: null };
  const load = async (forEngine, ask) => {
    const { models, error } = await modelsOf(forEngine, ask);
    fill(list, models.map((m) => h("option", { value: m.id }, m.label || m.id)));
    about.models = models;
    if (ask) toast(error || `${models.length} models.`, error ? "error" : "info");
  };
  load(engineId);
  return { input, list, about, load };
}

/** `botId` null makes a new bot. */
export function showBotSettings(botId) {
  const bot = botById(botId) || { bot_id: "", name: "", title: "", instructions: "", color: "teal", mark: "cat-head", engine_id: state.engines.find((e) => e.ready)?.id || "ollama", approval_mode: "default", extra_folders: [], backups: [], codex_access: true, source: "v2", workspace_dir: null };
  const look = { mark: bot.mark || "cat-head", color: bot.color || "teal", picture: bot.picture || null };
  let folders = (bot.extra_folders || []).map((f) => ({ ...f }));
  let backups = (bot.backups || []).map((b) => ({ ...b }));

  const name = h("input", { type: "text", value: bot.name, required: true, autofocus: true });
  const title = h("input", { type: "text", value: bot.title || "", placeholder: "e.g. Systems & Rust Engineer" });
  const team = h("select", { value: bot.team_id || "" }, h("option", { value: "" }, "(no team)"), state.teams.map((t) => h("option", { value: t.team_id }, t.name)));
  const approval = h("select", { value: bot.approval_mode || "default" }, APPROVALS.map(([v, l, hint]) => h("option", { value: v, title: hint }, l)));
  const engine = h("select", { value: bot.engine_id || "ollama" }, engineOptions());
  const effort = h("select");
  const local = h("label", { class: "grow" }, h("span", null, "Memory per chat (tokens)"), h("input", { type: "number", min: "2048", step: "1024", value: bot.context_tokens || "", placeholder: "Catbot's own size" }), h("small", null, "For models on this computer. More memory needs more of the graphics card."));
  const drawEffort = async () => {
    await modelsOf(engine.value);
    const chosen = model.about.models?.find((m) => m.id === model.value()) || model.about.models?.[0];
    const now = effort.value || bot.effort || "";
    const levels = chosen?.efforts?.length ? chosen.efforts : ["low", "medium", "high", "xhigh"];
    fill(effort, [["", "Auto"], ["off", "Off"], ...levels.map((l) => [l, l])].map(([v, l]) => h("option", { value: v }, l)));
    effort.value = now === "off" || levels.includes(now) ? now : "";
    local.hidden = engineById(engine.value)?.group !== "local";
  };
  const model = modelSelectBox(engine.value, bot.model, drawEffort);
  engine.addEventListener("change", async () => { await model.load(engine.value, false, ""); drawEffort(); });
  drawEffort();

  // ---- AIs that stand in, in order
  const backupBox = h("div", { class: "stack" });
  const drawBackups = () => fill(backupBox, backups.map((b, i) => {
    const m = modelBox(b.engine, b.model);
    m.input.addEventListener("change", () => { b.model = m.input.value.trim() || null; });
    const move = (by) => () => { [backups[i], backups[i + by]] = [backups[i + by], backups[i]]; drawBackups(); };
    return h("div", { class: "card-row" }, h("span", { class: "mono" }, `${i + 1}.`),
      h("select", { class: "grow", "aria-label": `Stand-in ${i + 1}`, value: b.engine, onchange: (e) => { b.engine = e.target.value; b.model = null; drawBackups(); } }, engineOptions()), m.input, m.list,
      h("button", { class: "icon-btn", "aria-label": "Earlier", disabled: i === 0, onclick: move(-1) }, "↑"), h("button", { class: "icon-btn", "aria-label": "Later", disabled: i === backups.length - 1, onclick: move(1) }, "↓"),
      h("button", { class: "icon-btn", "aria-label": "Take off", onclick: () => { backups.splice(i, 1); drawBackups(); } }, "✕"));
  }), h("button", { class: "btn btn-sm self-start", onclick: () => { const used = new Set([engine.value, ...backups.map((b) => b.engine)]); backups.push({ engine: (state.engines.find((e) => e.ready && !used.has(e.id)) || state.engines[0])?.id || "ollama", model: null }); drawBackups(); } }, "+ Stand-in AI"));
  drawBackups();

  // ---- Folders
  const pickFolder = async (btn, title, start) => {
    if (hasDeviceKey()) return null;
    if (btn) btn.disabled = true;
    try {
      const res = await post("/rpc/v1/projects/folder/browse", {
        title: title || "Choose a folder",
        start: (start || "").trim() || null,
      });
      if (res?.cancelled) return { cancelled: true };
      return { path: res?.path || "" };
    } catch {
      return null;
    } finally {
      if (btn) btn.disabled = false;
    }
  };

  const folderBox = h("div", { class: "stack" });
  const drawFolders = () => fill(folderBox, folders.map((f, i) => h("div", { class: "card-row" },
    h("input", { type: "text", class: "grow", value: f.path, placeholder: "/home/you/Documents", "aria-label": `Folder ${i + 1}`, oninput: (e) => { f.path = e.target.value; } }),
    !hasDeviceKey() ? h("button", {
      type: "button",
      class: "icon-btn",
      title: "Browse for folder…",
      "aria-label": `Browse folder ${i + 1}`,
      onclick: async (e) => {
        const picked = await pickFolder(e.currentTarget, "Choose a folder this bot may use", f.path);
        if (picked?.path) {
          f.path = picked.path;
          drawFolders();
        }
      },
    }, "📁") : null,
    h("select", { "aria-label": "What it may do there", value: f.mode || "read", onchange: (e) => { f.mode = e.target.value; } }, h("option", { value: "read" }, "Read only"), h("option", { value: "write" }, "Read and write")),
    h("button", { type: "button", class: "icon-btn", "aria-label": "Take off", onclick: () => { folders.splice(i, 1); drawFolders(); } }, "✕"))),
  h("div", { class: "card-row wrap" },
    h("button", {
      type: "button",
      class: "btn btn-sm",
      onclick: async (e) => {
        const picked = await pickFolder(e.currentTarget, "Choose a folder this bot may use", folders[folders.length - 1]?.path || workspace.value);
        if (picked?.cancelled) return;
        if (picked?.path) {
          const empty = folders.find((row) => !row.path.trim());
          if (empty) empty.path = picked.path;
          else folders.push({ path: picked.path, mode: "read" });
          drawFolders();
          return;
        }
        folders.push({ path: "", mode: "read" });
        drawFolders();
        folderBox.querySelector(".card-row:last-of-type input")?.focus();
      },
    }, "+ Folder"),
    !hasDeviceKey() ? h("button", {
      type: "button",
      class: "btn btn-sm",
      onclick: () => {
        folders.push({ path: "", mode: "read" });
        drawFolders();
        folderBox.querySelector(".card-row:last-of-type input")?.focus();
      },
    }, "+ Type path") : null));
  drawFolders();

  const workspace = h("input", { type: "text", class: "grow", value: bot.workspace_dir || "", placeholder: "Catbot makes one" });
  const workspaceRow = h("div", { class: "card-row" },
    workspace,
    !hasDeviceKey() ? h("button", {
      type: "button",
      class: "icon-btn",
      title: "Browse for bot's own folder…",
      "aria-label": "Browse bot's own folder",
      onclick: async (e) => {
        const picked = await pickFolder(e.currentTarget, "Choose this bot's own folder", workspace.value);
        if (picked?.path) workspace.value = picked.path;
      },
    }, "📁") : null);
  const codex = h("input", { type: "checkbox", checked: bot.codex_access !== false });
  const words = h("textarea", { rows: "5", class: "filter-input", value: bot.instructions || "" });
  const part = (head, open, ...kids) => h("details", { class: "fold", open }, h("summary", null, head), kids);

  // ---- Settings history with undo (existing bots only)
  const historyBox = h("div", { class: "stack" }, h("small", { class: "mono" }, "Loading history…"));
  const loadHistory = async () => {
    if (!botId) return;
    try {
      const r = await get(`/rpc/v1/bots/${id(botId)}/history`);
      const revs = r.revisions || [];
      fill(historyBox, revs.length
        ? revs.map((rev) => h("div", { class: "card-row" },
          h("div", { class: "grow" },
            h("strong", null, `#${rev.id} · ${rev.summary}`),
            h("div", { class: "mono" }, shortWhen(rev.saved_at))),
          h("button", {
            type: "button",
            class: "btn btn-sm",
            onclick: async (e) => {
              const ok = await attempt(() => post(`/rpc/v1/bots/${id(botId)}/history/${rev.id}/restore`), { button: e.currentTarget, failed: "Could not restore revision" });
              if (!ok) return;
              await load("bots", "teams");
              toast(`Restored ${bot.name} to revision #${rev.id}.`);
              d.close();
            },
          }, "↺ Restore")))
        : h("small", { class: "mono" }, "No previous revisions saved yet. Saving changes records a snapshot you can undo anytime."));
    } catch {
      fill(historyBox, h("small", { class: "mono" }, "History is available on the home computer."));
    }
  };
  if (botId) loadHistory();

  const form = h("form", { onsubmit: async (e) => {
    e.preventDefault();
    const given = name.value.trim();
    const newId = botId || slug(given) || `bot-${Date.now()}`;
    if (!botId && botById(newId)) return void toast(`A bot named ${given} is already there.`, "error");
    const saved = await attempt(() => saveBot(newId, {
      name: given, title: title.value.trim(), ...look, team_id: team.value, /* Empty: out of its team. */ engine_id: engine.value, model: model.value() || null, effort: effort.value || null,
      approval_mode: approval.value, workspace_dir: workspace.value.trim() || null, extra_folders: folders.map((f) => ({ path: f.path.trim(), mode: f.mode || "read" })).filter((f) => f.path), codex_access: codex.checked,
      context_tokens: Number(local.querySelector("input").value) || 0, backups: backups.map((b) => ({ engine: b.engine, model: b.model || null })), instructions: words.value,
    }), { button: e.submitter, failed: "Not saved" });
    if (!saved) return;
    if (look.picture && saved.picture !== look.picture) toast("Saved, but this copy of Catbot cannot keep a bot's own picture yet.");
    d.close();
  } },
  h("div", { class: "card-row" }, h("label", { class: "grow" }, h("span", null, "Name"), name), h("label", { class: "grow" }, h("span", null, "Role"), title)),
  h("div", { class: "card-row" }, h("label", { class: "grow" }, h("span", null, "Team"), team), h("label", { class: "grow" }, h("span", null, "Approval level"), approval)),
  h("div", { class: "card-row" }, h("label", { class: "grow" }, h("span", null, "AI"), engine), h("label", { class: "grow" }, h("span", null, "Model"), model.select, model.custom), h("label", null, h("span", null, "Thinking"), effort)),
  h("div", { class: "card-row" },
    h("button", { class: "btn btn-sm", onclick: async (e) => { const b = e.currentTarget; b.disabled = true; await model.load(engine.value, true); await drawEffort(); b.disabled = false; } }, "↻ Refresh models"),
    model.note),
  h("label", null, h("span", null, "Instructions"), words),
  part("Look", !botId, lookPickers(bot, look)),
  part(`Stand-in AIs${backups.length ? ` (${backups.length})` : ""}`, false, h("p", { class: "panel-lead" }, "When its own AI is at a limit or fails, the next one takes the turn. The chat says so. A bot on this computer goes to an AI outside only if you put one here."), backupBox),
  part(`Folders${folders.length ? ` (${folders.length})` : ""}`, false, h("span", { class: "field-label" }, "Its own folder"), workspaceRow, h("span", { class: "field-label" }, "More folders it may use"), folderBox, h("label", { class: "switch" }, codex, h("span", null, "It may use the Codex vault"))),
  botId ? part("↺ Settings history & undo", false, historyBox) : null,
  local,
  h("div", { class: "modal-actions" },
    botId && !hasDeviceKey() ? h("button", {
      type: "button",
      class: "btn btn-danger",
      style: "margin-right:auto",
      onclick: async (e) => {
        if (!(await confirmDialog(`Delete ${bot.name}?`, `Removes ${bot.name} (@${bot.bot_id}) and its chat threads from Catbot V2. Any files on your computer stay untouched.`, "Delete bot"))) return;
        const ok = await attempt(() => del(`/rpc/v1/bots/${id(botId)}`), { button: e.currentTarget, failed: `Could not delete ${bot.name}` });
        if (!ok) return;
        await load("bots", "teams", "chief", "localModels");
        toast(`${bot.name} was deleted.`);
        d.close();
      },
    }, "Delete bot…") : null,
    h("button", { type: "button", class: "btn", onclick: () => d.close() }, "Cancel"),
    h("button", { class: "btn btn-accent", type: "submit" }, botId ? "Save" : "Make this bot")));
  const d = openDialog({ title: botId ? `${bot.name}: settings` : "Make a bot", className: "modal-wide", body: [form] });
}
