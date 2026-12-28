// Secrets, bots' computers, pictures, ComfyUI and Blender: each a connection, how it stands, and
// the bots that may use it.
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, put, post, del, id } from "../api.js";
import { on } from "../events.js";
import { attempt, openDialog, confirmDialog, showLoaded, toast } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { botChecks, botTag, lead, card, row, small, form, pill, toggle } from "./parts.js";

const panel = (panelId, icon, title, what, words, work, topic) => ({
  id: panelId, group: "Tools", icon, title,
  mount(body) {
    const out = h("div", { class: "stack" });
    const draw = () => showLoaded(out, what, () => work(draw));
    fill(body, lead(words), out);
    draw();
    return topic ? on(topic, () => { if (!body.contains(document.activeElement)) draw(); }) : null;
  },
});

export const secretsPanel = panel("secrets", "🔑", "Secrets", "1Password", "Bots can use a password from your 1Password vault without seeing it. Catbot shows names only, here and to the bots.", async (draw) => {
  const s = await get("/rpc/v1/secrets");
  return [
    card(row(h("strong", null, "1Password"), pill(s.connected ? `Connected ${s.token || ""}` : "Not connected", s.connected ? "ok" : "muted")),
      s.program === false ? h("div", { class: "problem" }, "The 1Password program (op) is not on this computer. Install it first.") : null,
      form([h("label", null, h("span", null, "Service account token"), h("input", { type: "password", name: "token", required: true, autocomplete: "off", placeholder: "ops_..." })), small("Make one in 1Password for a vault that holds only what bots may use.")], s.connected ? "Change it" : "Connect", async (v, el) => { el.elements.token.value = ""; await put("/rpc/v1/secrets/connection", { token: v.token }); draw(); }, { failed: "1Password did not take it" }),
      s.connected ? h("button", { class: "btn btn-sm btn-danger self-start", onclick: async () => { if (await confirmDialog("Forget the token?", "No bot can use a secret after this.", "Forget") && await attempt(() => put("/rpc/v1/secrets/connection", { token: "" }), { failed: "Not forgotten" })) draw(); } }, "Forget it") : null),
    s.connected ? card(h("strong", null, "Vaults it can open"), small((s.vaults || []).join(" · ") || "None yet."), botChecks(s.bot_ids, (bot_ids) => put("/rpc/v1/secrets/bots", { bot_ids }))) : null,
    s.uses?.length ? card(h("strong", null, "Last uses"), s.uses.slice(0, 20).map((u) => row(small(`${u.reference} · ${u.how}`), h("span", { class: "chat-banner-row" }, botTag(u.bot_id), small(shortWhen(u.at)))))) : null,
  ];
});

/** A bot's screen, live. Only Catbot's own viewer opens here. */
function watchScreen(bot, address) {
  const at = new URL(address, location.origin);
  if (at.origin !== location.origin || !at.pathname.startsWith("/computer/view/")) throw new Error("that is not a screen of Catbot's");
  openDialog({ title: `${bot.name}'s screen`, width: 1100, body: [h("iframe", { class: "screen-frame", title: `${bot.name}'s screen`, src: at.href })] });
}

export const computersPanel = panel("computers", "🖥", "Bots' computers", "Bots' computers", "A bot can have a computer of its own — a local Docker/Podman container or a Boat cloud computer.", async (draw) => {
  const r = await get("/rpc/v1/computers");
  const at = new Map((r.computers || []).map((c) => [c.bot_id, c]));
  const act = (bot, what, failed) => async (e) => { await attempt(() => post(`/rpc/v1/computers/${id(bot.bot_id)}/${what}`), { button: e.currentTarget, failed }); draw(); };
  return [
    r.image_problem || r.problem ? h("div", { class: "problem" }, r.image_problem || r.problem) : null,
    small(r.boat_configured ? "Boat cloud computers: connected." : "Boat cloud computers: set CATBOT_BOAT_API_KEY to enable cloud mode."),
    state.bots.map((bot) => {
      const c = at.get(bot.bot_id) || {};
      const on = /^(on|running|starting)/.test(c.state || "");
      const kind = c.kind || "container";
      return card(
        row(botTag(bot.bot_id), pill(c.state ? `${kind} · ${c.state}` : "none yet", on ? "ok" : "muted")),
        c.problem ? h("div", { class: "problem" }, c.problem) : null,
        h("div", { class: "chat-banner-row" },
          h("select", {
            "aria-label": `${bot.name} computer kind`,
            value: kind,
            onchange: (e) => attempt(async () => { await put(`/rpc/v1/computers/${id(bot.bot_id)}`, { on: true, kind: e.target.value }); draw(); }, { failed: "Could not switch computer kind" }),
          },
          h("option", { value: "container", selected: kind === "container" }, "Local container"),
          h("option", { value: "boat", selected: kind === "boat" }, "Boat cloud")),
          c.state === "on" && kind !== "boat" ? h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(async () => watchScreen(bot, (await get(`/rpc/v1/computers/${id(bot.bot_id)}/view`)).watch), { button: e.currentTarget, failed: "No screen" }) }, "Watch") : null,
          c.state === "on" && kind !== "boat" ? h("button", { class: "btn btn-sm", title: "The bot waits while you use it", onclick: (e) => attempt(async () => { await post(`/rpc/v1/computers/${id(bot.bot_id)}/hold`, { held: !c.held }); if (!c.held) watchScreen(bot, (await get(`/rpc/v1/computers/${id(bot.bot_id)}/view`)).use); draw(); }, { button: e.currentTarget, failed: "Not changed" }) }, c.held ? "Hand it back" : "Use it myself") : null,
          on ? h("button", { class: "btn btn-sm", onclick: act(bot, "stop", "Did not stop") }, "Stop") : h("button", { class: "btn btn-sm btn-accent", onclick: act(bot, "start", "Did not start") }, "Start"),
          c.state ? h("button", { class: "btn btn-sm btn-danger", onclick: async (e) => { const button = e.currentTarget; if (await confirmDialog(`Make ${bot.name}'s computer new?`, "Everything on it is gone after this.", "Make it new")) act(bot, "reset", "Not reset")({ currentTarget: button }); } }, "Reset") : null));
    }),
  ];
}, "computers.changed");

/** Who draws this one: "" for the one in the settings, else the person's pick; null when closed. */
export async function chooseDrawer() {
  const { settings: s, drawers = [] } = await get("/rpc/v1/pictures/settings");
  if (s.drawer !== "ask") return "";
  if (!drawers.length) throw new Error("nobody can draw yet. Look at Settings, Pictures");
  return new Promise((answer) => {
    let pick = null;
    const d = openDialog({ title: "Who draws it?", width: 340, onClose: () => answer(pick), body: drawers.map((x) => h("button", { class: "btn", onclick: () => { pick = x.id; d.close(); } }, x.label)) });
  });
}

export const picturesPanel = panel("pictures", "🎨", "Pictures", "Pictures", "Who draws when a bot or you ask for a picture. In a chat, write /image and what to draw.", async (draw) => {
  const { settings: s, drawers = [] } = await get("/rpc/v1/pictures/settings");
  const { pictures = [] } = await get("/rpc/v1/pictures").catch(() => ({}));
  const who = (extra) => h("select", { "aria-label": "Who draws", ...extra }, h("option", { value: "ask" }, "Choose each time"), drawers.map((d) => h("option", { value: d.id }, d.label)));
  const now = who({ name: "drawer", value: s.drawer });
  return [
    card(h("label", { class: "card-row" }, h("strong", null, "Who draws"), who({ value: s.drawer, onchange: (e) => attempt(() => put("/rpc/v1/pictures/settings", { drawer: e.target.value }), { failed: "Not changed" }) })),
      toggle("Bots may ask to make pictures", s.bots !== false, (bots) => put("/rpc/v1/pictures/settings", { bots })),
      drawers.length ? null : small("Nobody can draw yet. Add a key for OpenAI or Gemini, or connect ComfyUI.")),
    card(form([h("label", null, h("span", null, "Draw one now"), h("textarea", { name: "prompt", rows: "3", class: "filter-input", required: true, placeholder: "A cat in a space helmet, watercolour" })), now], "Draw", async (v) => {
      if (v.drawer === "ask") throw new Error("choose who draws it first");
      await post("/rpc/v1/pictures", { prompt: v.prompt, bot_id: state.activeBot, drawer: v.drawer });
      toast("The picture is on its way. It comes to the Stage.");
      draw();
    }, { failed: "No picture" })),
    pictures.slice(0, 12).map((p) => card(row(h("span", { class: "plain" }, p.prompt), pill(p.state, p.state === "failed" ? "warn" : p.state === "done" ? "ok" : "muted")), p.problem ? h("div", { class: "problem" }, p.problem) : null, row(small(`${p.label} · ${shortWhen(p.created_at)}`), p.asset_id ? h("button", { class: "btn btn-sm", data: { openAsset: p.asset_id, assetName: "Picture", assetMime: "image/png" } }, "Look") : null))),
  ];
}, "picture.changed");

const service = (panelId, icon, title, words, fields, more) => panel(panelId, icon, title, title, words, async (draw) => {
  const r = await get(`/rpc/v1/${panelId}`);
  const s = r.settings || r;
  const online = r.open ?? r.online ?? r.connected ?? s.online;
  const save = (change) => put(`/rpc/v1/${panelId}`, change);
  return card(row(h("strong", null, title), pill(online ? "Answers" : "Does not answer", online ? "ok" : "muted")), r.problem ? h("div", { class: "problem" }, r.problem) : null,
    r.version ? small(`Version ${r.version}${r.devices?.length ? ` · ${r.devices.join(", ")}` : ""}`) : null,
    "enabled" in s ? toggle("On", s.enabled, (enabled) => save({ enabled })) : null,
    form(fields.filter(([key]) => key in s).map(([key, label, type]) => h("label", null, h("span", null, label), h("input", { type, name: key, value: s[key] ?? "" }))), "Save and test", async (v) => {
      await save(Object.fromEntries(fields.filter(([key]) => key in v).map(([key, , type]) => [key, type === "number" ? Number(v[key]) : v[key]])));
      draw();
    }),
    more?.(r, s, save, draw),
    "all_bots" in s ? toggle("Every bot may use it", s.all_bots, async (all_bots) => { await save({ all_bots }); draw(); }) : null,
    s.bot_ids && !s.all_bots ? botChecks(s.bot_ids, (bot_ids) => save({ bot_ids })) : null);
}, `${panelId}.changed`);
export const comfyPanel = service("comfyui", "🧩", "ComfyUI", "Bots make pictures and video with the workflows in your own ComfyUI.", [["url", "Address", "text"]], (r, s, save, draw) => [
  r.installs ? h("div", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", onclick: async (e) => { await attempt(() => post("/rpc/v1/comfyui/start"), { button: e.currentTarget, failed: "ComfyUI did not start" }); draw(); } }, "Start it"), r.running_from ? h("button", { class: "btn btn-sm", onclick: async (e) => { await attempt(() => post("/rpc/v1/comfyui/stop"), { button: e.currentTarget, failed: "ComfyUI did not stop" }); draw(); } }, "Stop it") : null, small(r.installs.find((x) => x.chosen)?.folder || "No ComfyUI folder found on this computer.")) : null,
  r.workflows?.length ? h("label", { class: "card-row" }, h("span", null, "The workflow that draws pictures"), h("select", { value: s.image_workflow || "", onchange: (e) => attempt(() => save({ image_workflow: e.target.value }), { failed: "Not changed" }) }, h("option", { value: "" }, "(none)"), r.workflows.map((w) => h("option", { value: w }, w)))) : null,
]);
export const blenderPanel = service("blender", "🧊", "Blender", "Bots build and render in your Blender. Put its Catbot add-on in once, then start Blender.", [["port", "Port", "number"]], (r, s, save, draw) => {
  const act = (work, failed) => async (e) => { await attempt(work, { button: e.currentTarget, failed }); draw(); };
  return [
    r.blender ? small(`Blender ${r.blender}${r.file ? ` · ${r.file}` : ""}`) : null, r.outdated ? h("div", { class: "problem" }, "The add-on is old. Install it again, then restart Blender.") : null,
    h("div", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", onclick: act(() => post("/rpc/v1/blender/install"), "The add-on was not installed") }, r.installed?.length ? "Install the add-on again" : "Install the add-on"),
      r.installed?.length ? h("button", { class: "btn btn-sm btn-danger", onclick: act(() => del("/rpc/v1/blender/install"), "The add-on is still there") }, "Take it out") : null, small(r.installed?.length ? `In Blender ${r.installed.join(", ")}` : r.found?.length ? `Found Blender ${r.found.join(", ")}` : "No Blender found on this computer.")),
  ];
});
