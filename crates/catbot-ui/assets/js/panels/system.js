// Catbot itself: pages it published, its voice, how it looks, devices, the audit log, and V1.
import { h, fill, options, reconcile } from "../dom.js";
import { state, watch, load } from "../store.js";
import { get, post, put, patch, del, id, hasDeviceKey, setDeviceKey } from "../api.js";
import { attempt, confirmDialog, showLoaded, openDialog, toast } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { devicesView } from "../dock.js";
import { speak } from "../voice.js";
import { THEMES, theme, setTheme } from "../theme.js";
import { lead, card, row, small, botTag, toggle, form, pill } from "./parts.js";

export const pagesPanel = {
  id: "pages", group: "Tools", icon: "🌐", title: "Published pages",
  mount(body) {
    const list = h("div", { class: "stack" });
    fill(body, lead("Pages, games and reports your bots published. Each runs closed off from Catbot."), list);
    const draw = () => {
      reconcile(list, state.pages, (p) => p.slug, (p) => JSON.stringify([p.title, p.updated_at]), (p) => card(row(h("strong", null, p.title), botTag(p.bot_id)), small(`/pages/${p.slug} · ${shortWhen(p.updated_at)}`),
        h("div", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm btn-accent", data: { openStagePage: p.slug } }, "▶ On the Stage"), h("a", { class: "btn btn-sm", href: `/pages/${id(p.slug)}`, target: "_blank", rel: "noopener" }, "↗ Open"),
          h("button", { class: "btn btn-sm btn-danger", onclick: async (e) => { const b = e.currentTarget; if (await confirmDialog(`Take down "${p.title}"?`, "Its address stops working.", "Take down") && await attempt(() => del(`/rpc/v1/pages/${id(p.slug)}`), { button: b, failed: "Still up" })) load("pages"); } }, "Take down"))));
      if (!state.pages.length) fill(list, small("No pages yet."));
    };
    load("pages");
    draw();
    return watch(["pages", "bots"], draw);
  },
};

export const voicePanel = {
  id: "voice", group: "Catbot", icon: "🔊", title: "Voice",
  mount(body) {
    const out = h("div", { class: "stack" });
    fill(body, lead("How Catbot listens and speaks. Kokoro, Piper and Whisper run locally; OpenAI and ElevenLabs provide online voices."), out);
    showLoaded(out, "Voice", async () => {
      const { settings: s } = await get("/rpc/v1/voice/settings");
      const save = async (change) => { Object.assign(s, (await put("/rpc/v1/voice/settings", { ...s, ...change })).settings || change); };
      const line = (label, key) => h("label", null, h("span", null, label), h("input", { type: "text", name: key, value: s[key] ?? "" }));
      const replySelect = h("select", { name: "reply_engine", value: s.reply_engine || "kokoro" },
        [["kokoro", "Kokoro (Local)"], ["piper", "Piper (Local)"], ["openai", "OpenAI TTS (Online)"], ["elevenlabs", "ElevenLabs (Online)"]].map(([v, l]) => h("option", { value: v, selected: (s.reply_engine || "kokoro") === v }, l)));
      return [
        card(toggle("Listen: write what I say", s.listen_enabled, (listen_enabled) => save({ listen_enabled })), toggle("Speak: read replies aloud", s.reply_enabled, (reply_enabled) => save({ reply_enabled }))),
        card(form([line("Listening engine", "listen_engine"), line("Listening model", "listen_model"), h("label", null, h("span", null, "Speaking engine"), replySelect), line("Voice (e.g. af_heart, alloy, nova, or ElevenLabs voice ID)", "default_voice")], "Save", (v) => save(v), { done: "Voice saved." }), h("button", { class: "btn btn-sm self-start", onclick: () => speak("Hello. This is how I sound now.") }, "🔊 Hear it")),
      ];
    });
  },
};

export const looksPanel = {
  id: "appearance", group: "Catbot", icon: "🌗", title: "Appearance & App",
  mount(body) {
    const appBox = h("div", { class: "stack" });
    const petsBox = h("div", { class: "stack" });
    fill(body,
      card(h("label", { class: "card-row" }, h("strong", null, "Light or dark"), h("select", { onchange: (e) => setTheme(e.target.value) }, options(THEMES, theme()))), small("This choice is for this device only.")),
      appBox,
      petsBox);
    if (!hasDeviceKey()) {
      get("/rpc/v1/pets").then((res) => {
        const selected = new Set((res.pets || []).map((p) => p.bot_id));
        const pp = { show_when_closed: true, show_status_bubbles: true, ...(res.prefs || {}) };
        const savePetPrefs = (chg) => attempt(async () => {
          const r = await put("/rpc/v1/pets", chg);
          Object.assign(pp, r.prefs || chg);
        }, { failed: "Could not save pet preference" });
        const drawPets = () => fill(petsBox, card(
          row(h("strong", null, "🐾 Desktop Pets"), h("a", { class: "btn btn-sm", href: "/pets/stage", target: "_blank", rel: "noopener" }, "↗ Preview Stage")),
          small("Selected bots appear as desktop pets when Catbot V2 tucks into the tray (or via tray -> Toggle Desktop Pets). Click any pet to jump straight into its chat."),
          toggle("Show desktop pets when window closes to tray", pp.show_when_closed, (show_when_closed) => savePetPrefs({ show_when_closed })),
          toggle("Show working / approval status bubbles", pp.show_status_bubbles, (show_status_bubbles) => savePetPrefs({ show_status_bubbles })),
          h("div", { class: "card-row wrap" }, state.bots.map((b) => h("label", { class: "pill pill-muted" },
            h("input", {
              type: "checkbox",
              checked: selected.has(b.bot_id),
              onchange: (e) => attempt(async () => {
                const on = e.target.checked;
                await patch(`/rpc/v1/pets/${id(b.bot_id)}`, { pet: on });
                if (on) selected.add(b.bot_id); else selected.delete(b.bot_id);
              }, { failed: "Could not update desktop pet" }),
            }),
            h("span", null, ` ${b.name}`))))));
        drawPets();
      }).catch(() => {});
      get("/rpc/v1/desktop/prefs").then((res) => {
        const p = { keep_in_tray: true, notify_finished: true, notify_asking: true, notify_messages: true, ...(res.prefs || {}) };
        let startAtLogin = Boolean(res.start_at_login);
        const save = async (patch) => {
          const next = await attempt(() => put("/rpc/v1/desktop/prefs", patch), { failed: "Could not save desktop setting" });
          if (!next) return;
          Object.assign(p, next.prefs || {});
          if (typeof next.start_at_login === "boolean") startAtLogin = next.start_at_login;
        };
        fill(appBox,
          card(
            h("strong", null, "Desktop tray & startup"),
            toggle("Keep working in tray when closed", p.keep_in_tray, (keep_in_tray) => save({ keep_in_tray })),
            small("Closing the window tucks Catbot V2 into the system tray so bots, schedules, and alerts keep running. Right-click the tray icon to Quit."),
            toggle("Start when I log in", startAtLogin, (start_at_login) => save({ start_at_login })),
            small("Launches Catbot V2 quietly in the system tray when you sign in.")),
          card(
            h("strong", null, "Desktop notifications"),
            small("Shown when Catbot V2 is in the background or tucked in the tray. Click a notification to jump straight to that chat."),
            toggle("When a bot finishes a reply", p.notify_finished, (notify_finished) => save({ notify_finished })),
            toggle("When a bot asks for approval", p.notify_asking, (notify_asking) => save({ notify_asking })),
            toggle("When a bot sends a message to Inbox", p.notify_messages, (notify_messages) => save({ notify_messages }))));
      }).catch(() => {});
    }
  },
};

export const devicesPanel = {
  id: "devices", group: "Catbot", icon: "📱", title: "Devices",
  mount(body) {
    const out = h("div");
    const draw = () => fill(out, hasDeviceKey()
      ? card(h("strong", null, "This device is paired."), small("Pair more devices on the home computer."), h("button", { class: "btn btn-sm btn-danger self-start", onclick: () => { setDeviceKey(""); location.reload(); } }, "Forget the key on this device"))
      : devicesView(draw));
    fill(body, lead("Use Catbot from your phone or another computer. Each device has a key of its own, and Unpair ends it at once."), out);
    load("devices");
    draw();
    return watch("devices", draw);
  },
};

export const auditPanel = {
  id: "audit", group: "Catbot", icon: "🧾", title: "Audit log",
  mount(body) {
    let query = "";
    const list = h("div", { class: "stack" });
    const draw = () => {
      const q = query.toLowerCase();
      const rows = state.audit.filter((a) => !q || `${a.bot_id} ${a.action_kind} ${a.summary} ${a.decision}`.toLowerCase().includes(q));
      reconcile(list, rows, (a) => a.id, () => "", (a) => card(row(h("strong", null, a.action_kind), pill(a.decision)), h("div", { class: "plain" }, a.summary), row(botTag(a.bot_id), small(shortWhen(a.recorded_at)))));
      if (!rows.length) fill(list, small(q ? "Nothing matches." : "The log is empty."));
    };
    fill(body, lead("Every step a bot asked for, and what was answered. The log only grows; nobody can change it."), h("input", { type: "search", class: "filter-input", placeholder: "Filter...", "aria-label": "Filter the log", oninput: (e) => { query = e.target.value; draw(); } }), list);
    load("audit");
    draw();
    return watch(["audit", "bots"], draw);
  },
};

export async function syncV1(button) {
  const done = await attempt(() => post("/rpc/v1/bots/import-v1"), { button, failed: "Nothing came from Catbot V1" });
  if (!done) return;
  await load("bots", "teams", "engines", "chief");
  const s = done.summary || {};
  openDialog({ title: "Synced with Catbot V1", body: [h("p", { class: "dialog-words" }, `${s.bots_imported ?? 0} bots and ${s.teams_imported ?? 0} teams came across. V1 itself did not change.`)] });
}
export const v1Panel = {
  id: "v1", group: "Catbot", icon: "⬇", title: "Import (V1 & Grok Bot)",
  mount(body) {
    const grokBox = h("div", { class: "stack" });
    fill(body,
      lead("Bring bots, teams, and chats from Catbot V1 (read-only), or move a bot over from Grok Bot without bringing any passwords or keys."),
      card(
        h("strong", null, "Catbot V1 Sync"),
        h("div", { class: "chat-banner-row" },
          h("button", { class: "btn btn-accent", onclick: (e) => syncV1(e.currentTarget) }, "⬇ Sync bots and teams"),
          h("button", { class: "btn", onclick: async (e) => {
            const r = await attempt(() => post("/rpc/v1/bots/import-v1-history"), { button: e.currentTarget, failed: "The old chats did not come" });
            if (!r) return;
            const s = r.summary || {};
            openDialog({ title: "Old chats are here", body: [h("p", { class: "dialog-words" }, `${s.threads_imported} new chats (${s.threads_skipped_existing} were here already), ${s.messages_imported} messages, ${s.attachments_imported} of ${s.attachments_found} files.`)] });
            load("assets");
          } }, "⬇ Bring the old chats"))),
      grokBox);

    const loadGrok = () => showLoaded(grokBox, "Move a bot from Grok Bot", async () => {
      const info = await get("/rpc/v1/import/grok-bot");
      const pasted = h("textarea", { rows: "5", class: "filter-input", placeholder: "Paste the JSON reply from your Grok Bot here…" });
      const downloads = info.downloads || [];
      return [
        card(
          h("strong", null, "Move a bot from Grok Bot"),
          small("1. Copy this export prompt into your Grok Bot's chat. It writes a safe JSON file (no API keys or passwords) to ~/Downloads or replies with JSON."),
          h("div", { class: "card-row wrap" },
            h("button", {
              class: "btn btn-sm btn-accent",
              onclick: () => navigator.clipboard?.writeText(info.prompt).then(() => toast("Copied Grok Bot export prompt.")).catch(() => toast("Could not access clipboard.")),
            }, "📋 Copy export prompt"),
            h("button", { class: "btn btn-sm", onclick: loadGrok }, "↻ Rescan Downloads")),
          downloads.length
            ? h("div", { class: "stack" },
              small("Detected in ~/Downloads:"),
              ...downloads.map((d) => h("div", { class: "card-row" },
                h("div", { class: "grow" },
                  h("strong", null, d.bot_name),
                  small(`${d.file_name}${d.role ? ` · ${d.role}` : ""} · ${d.memory_count} memories`)),
                h("button", {
                  class: "btn btn-sm btn-accent",
                  onclick: async (e) => {
                    const r = await attempt(() => post("/rpc/v1/import/grok-bot", { file_name: d.file_name }), { button: e.currentTarget, failed: "Import failed" });
                    if (r?.bot) { await load("bots", "teams"); toast(`Imported ${r.bot.name} from Grok Bot!`); }
                  },
                }, "Import"))))
            : small("No grok-bot-export-*.json files found in ~/Downloads yet."),
          small("Or paste the bot's JSON reply directly:"),
          pasted,
          h("button", {
            class: "btn btn-sm self-start",
            onclick: async (e) => {
              if (!pasted.value.trim()) return toast("Paste the JSON export first.", "error");
              const r = await attempt(() => post("/rpc/v1/import/grok-bot", { json_text: pasted.value }), { button: e.currentTarget, failed: "Could not parse Grok Bot export" });
              if (r?.bot) { pasted.value = ""; await load("bots", "teams"); toast(`Imported ${r.bot.name} from Grok Bot!`); }
            },
          }, "Import from pasted JSON")),
      ];
    });
    if (!hasDeviceKey()) loadGrok();
  },
};
