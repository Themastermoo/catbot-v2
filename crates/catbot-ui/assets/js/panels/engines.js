// The AIs under three headings, the ready ones first: sign in, key, install, a newer version.
import { h, fill, reconcile } from "../dom.js";
import { state, watch, load, engineById } from "../store.js";
import { get, post, del, id } from "../api.js";
import { attempt, confirmDialog, toast } from "../dialogs.js";
import { linkEl } from "../chat/markdown.js";
import { shortWhen } from "../words.js";
import { pill, small } from "./parts.js";

export const HEADINGS = ["Signed in with an account", "API keys", "On this computer"];
/** `[[heading, engines]]`, the ready ones first and otherwise in the server's order. */
export const byHeading = () => HEADINGS.map((g) => [g, state.engines.filter((e) => e.group_heading === g).sort((a, b) => Number(b.ready) - Number(a.ready))]).filter(([, l]) => l.length);

const web = (href, words) => (/^https?:\/\//i.test(href || "") ? linkEl(href, words) : null);
const work = new Map(); // engine id -> { login, install, latest }
const doing = (engineId) => { if (!work.has(engineId)) work.set(engineId, {}); return work.get(engineId); };

let redraw = () => {};
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

async function signIn(e, button) {
  const mine = await attempt(async () => (await post(`/rpc/v1/engines/${id(e.id)}/login`)).login, { button, failed: "Sign-in did not start" });
  if (!mine) return;
  doing(e.id).login = mine;
  redraw();
  // The maker's page finishes it; ask until it has.
  while (doing(e.id).login?.login_id === mine.login_id) {
    await wait(2500);
    try {
      const { login } = await get(`/rpc/v1/engines/login/${id(mine.login_id)}`);
      if (doing(e.id).login?.login_id !== mine.login_id) return;
      doing(e.id).login = login;
      if (/^(done|ok|success|signed)/i.test(login.status)) { doing(e.id).login = null; toast(`${e.name} is signed in.`); await load("engines"); }
      if (/^(fail|error|expired|cancel)/i.test(login.status)) return redraw();
    } catch { doing(e.id).login = null; await load("engines"); }
    redraw();
  }
}

async function install(e, button) {
  if (!(await confirmDialog(`Install ${e.name}?`, `Catbot runs its maker's own command: ${e.install_hint}`, "Install", false))) return;
  if (!(await attempt(async () => { doing(e.id).install = await post(`/rpc/v1/engines/${id(e.id)}/install`); }, { button, failed: "Not installed" }))) return;
  redraw();
  for (;;) {
    await wait(1000);
    let at;
    try { at = await get(`/rpc/v1/engines/${id(e.id)}/install`); } catch (x) { at = { state: "failed", error: x.message }; }
    doing(e.id).install = at;
    if (/^(done|failed|error|ok|installed)/.test(at.state)) {
      if (!at.error && !/fail|error/.test(at.state)) { doing(e.id).install = null; toast(`${e.name} is installed.`); }
      await load("engines");
      return redraw();
    }
    redraw();
  }
}

function engineCard(e) {
  const { login, install: at, latest } = doing(e.id);
  const failed = at && (at.error || /fail|error/.test(at.state));
  const key = h("input", { type: "password", class: "filter-input", autocomplete: "off", "aria-label": `Key for ${e.name}`, placeholder: e.key_last4 ? `Saved (${e.key_last4})` : "Paste the key" });
  const code = h("input", { class: "filter-input", "aria-label": "Code from the sign-in page", placeholder: "Paste the code..." });
  let actions = null;
  if (e.group === "api") {
    actions = h("form", { class: "chat-banner-row", onsubmit: async (ev) => {
      ev.preventDefault();
      const value = key.value.trim();
      key.value = ""; // A key stays in the page no longer than it must.
      if (value && await attempt(() => post(`/rpc/v1/engines/${id(e.id)}/key`, { key: value }), { button: ev.submitter, failed: "Key not saved", done: `The key for ${e.name} is saved.` })) load("engines");
    } }, key, h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "Save"),
    e.key_last4 ? h("button", { class: "btn btn-sm btn-danger", onclick: async (ev) => { if (await attempt(() => post(`/rpc/v1/engines/${id(e.id)}/key/clear`), { button: ev.currentTarget, failed: "Key not cleared" })) load("engines"); } }, "Clear") : null);
  } else if (!e.installed && (e.can_install ?? e.install_hint)) actions = h("button", { class: "btn btn-sm btn-accent", disabled: Boolean(at && !failed), onclick: (ev) => install(e, ev.currentTarget) }, "Install");
  else if (e.group === "account" && e.sign_in_with) actions = h("button", { class: `btn btn-sm ${e.ready ? "" : "btn-accent"}`, onclick: (ev) => signIn(e, ev.currentTarget) }, e.ready ? "Sign in again" : `Sign in with ${e.sign_in_with}`);
  return h("div", { class: "card", data: { engine: e.id } },
    h("div", { class: "card-row wrap" }, h("span", { class: "chat-banner-row" }, h("strong", null, e.name), pill(e.ready ? "Ready" : e.installed ? "Installed" : "Not set up", e.ready ? "ok" : "muted"), new Date(e.limited_until || 0) > new Date() ? pill(`at its limit until ${shortWhen(e.limited_until)}`, "warn") : null,
      latest?.behind ? pill(`${latest.listed} is out`, "warn") : null), actions),
    small(e.status_note),
    e.group === "api" && !e.key_last4 ? web(e.key_page, "Get a key from its maker") : null,
    login ? h("div", { class: "approval-bar wrap" },
      h("div", null, h("strong", null, "Sign-in: "), login.error || (login.url ? web(login.url, "Open the sign-in page") : "Waiting for the program…"), login.code ? h("span", null, " · code ", h("code", null, login.code)) : null),
      login.asks_code ? h("form", { class: "chat-banner-row", onsubmit: async (ev) => { ev.preventDefault(); if (code.value.trim() && await attempt(() => post(`/rpc/v1/engines/login/${id(login.login_id)}/code`, { code: code.value.trim() }), { button: ev.submitter, failed: "The code was not taken" })) { doing(e.id).login = null; await load("engines"); redraw(); } } }, code, h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "Submit")) : null,
      h("button", { class: "btn btn-sm", onclick: () => { doing(e.id).login = null; redraw(); del(`/rpc/v1/engines/login/${id(login.login_id)}`).catch(() => {}); } }, "Cancel")) : null,
    at ? h("div", { class: failed ? "problem" : "mono", role: "status" }, at.percent != null && !failed ? h("progress", { max: "100", value: at.percent }) : null, ` ${at.error || at.line || at.state}`) : null,
    latest ? small(latest.behind ? `You have ${latest.ours}; ${latest.listed} is the newest.${e.install_hint ? "" : " Catbot fetches it when it next starts this AI."}` : `You have the newest version (${latest.ours}).`) : null,
    e.group === "account" && e.installed && e.program ? h("div", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", onclick: (ev) => attempt(async () => { doing(e.id).latest = await get(`/rpc/v1/engines/${id(e.id)}/latest`); redraw(); }, { button: ev.currentTarget, failed: "No version found" }) }, "Newer version?"),
      e.id === "chatgpt" && e.ready ? h("button", { class: "btn btn-sm", onclick: async (ev) => { const r = await attempt(() => post("/rpc/v1/engines/chatgpt/sign-out"), { button: ev.currentTarget, failed: "Still signed in" }); if (r?.warning) toast(r.warning, "error"); if (r) load("engines"); } }, "Sign out") : null,
      latest?.behind && e.install_hint ? h("button", { class: "btn btn-sm btn-accent", onclick: (ev) => install(e, ev.currentTarget) }, "Update") : null) : null);
}

export const enginesPanel = {
  id: "ais", group: "AIs", icon: "🤖", title: "AIs and sign-in",
  mount(body, { focusEngine } = {}) {
    let query = "";
    const os = h("div");
    const list = h("div", { class: "stack" });
    fill(body, h("input", { type: "search", class: "filter-input", placeholder: "Find an AI...", "aria-label": "Find an AI", oninput: (e) => { query = e.target.value.toLowerCase(); redraw(); } }), list, os);
    redraw = () => {
      const items = byHeading().flatMap(([head, l]) => { const fit = l.filter((e) => !query || e.name.toLowerCase().includes(query)); return fit.length ? [{ head: `${head} (${fit.length})` }, ...fit] : []; });
      reconcile(list, items, (i) => i.head ? `h${i.head.split(" (")[0]}` : i.id, (i) => JSON.stringify([i, i.id && work.get(i.id)]), (i) => (i.head ? h("h4", { class: "panel-head-line" }, i.head) : engineCard(i)));
      const caps = state.osCapabilities;
      fill(os, caps ? h("div", { class: "card" }, h("div", { class: "card-row" }, h("strong", null, `This computer (${caps.platform} · ${caps.desktop})`), h("button", { class: "btn btn-sm", onclick: (e) => attempt(async () => { const r = await post("/rpc/v1/os/execute", { bot_id: state.activeBot, action: { kind: "system_info" } }); fill(e.target.closest(".card").querySelector("pre"), JSON.stringify(r.result.output, null, 2)); }, { failed: "No answer" }) }, "Test System Info")), small(`Connectors: ${(caps.direct_connectors || []).join(", ")}`), small(`Script shells: ${(caps.script_shells || []).join(", ")} · Tools for bots: ${state.botTools.length}`), h("pre", { class: "ask-detail quiet" })) : null);
    };
    redraw();
    if (focusEngine && engineById(focusEngine)) list.querySelector(`[data-engine="${CSS.escape(focusEngine)}"]`)?.scrollIntoView({ block: "center" });
    load("engines");
    const stop = watch(["engines", "osCapabilities"], () => redraw());
    return () => { stop(); redraw = () => {}; };
  },
};
