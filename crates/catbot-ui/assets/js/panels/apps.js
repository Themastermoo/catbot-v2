// Connected apps: MCP servers, and Composio's apps when that brick is here. Keys go in and never
// come back; a page sees their last letters at most.
import { h, fill } from "../dom.js";
import { load } from "../store.js";
import { get, post, put, patch, del, id } from "../api.js";
import { on } from "../events.js";
import { attempt, openDialog, confirmDialog, showLoaded } from "../dialogs.js";
import { linkEl } from "../chat/markdown.js";
import { botChecks, toggle, lead, card, row, small, form, pill } from "./parts.js";

const pairs = (text) => text.split("\n").map((l) => l.trim()).filter(Boolean).map((l) => { const at = l.search(/[=:]/); return at === -1 ? { name: l, value: "" } : { name: l.slice(0, at).trim(), value: l.slice(at + 1).trim() }; });
// Quotes keep words with spaces together.
const splitArgs = (text) => [...text.matchAll(/"([^"]*)"|'([^']*)'|(\S+)/g)].map((m) => m[1] ?? m[2] ?? m[3]);

export const appsPanel = {
  id: "apps", group: "Tools", icon: "🔌", title: "Connected apps",
  mount(body) {
    const out = h("div", { class: "stack" });
    const composio = h("div", { class: "stack" });
    const path = (s, more = "") => `/rpc/v1/mcp/servers/${id(s.server_id)}${more}`;
    const edit = (s) => {
      const kind = h("select", { name: "transport", value: s?.transport || "http", onchange: () => face() }, h("option", { value: "http" }, "By a web link"), h("option", { value: "stdio" }, "A program on this computer"));
      const target = h("input", { type: "text", name: "target", required: true, value: s?.target || "" });
      const targetName = h("span");
      const args = h("label", null, h("span", null, "Its arguments"), h("input", { type: "text", name: "args", value: (s?.args || []).map((a) => (/\s/.test(a) ? `"${a}"` : a)).join(" ") }));
      const secret = h("textarea", { name: "secret", rows: "3", class: "filter-input", autocomplete: "off", spellcheck: "false" });
      const secretName = h("span");
      const face = () => {
        const web = kind.value === "http";
        args.hidden = web;
        targetName.textContent = web ? "Link" : "Program";
        target.placeholder = web ? "https://example.com/mcp" : "npx";
        const had = (web ? s?.headers : s?.env) || [];
        secretName.textContent = web ? "Headers with keys, one on each line (Name: value)" : "Variables with keys, one on each line (NAME=value)";
        secret.placeholder = had.length ? `Kept: ${had.map((x) => x.name).join(", ")}. Leave empty to keep them.` : web ? "Authorization: Bearer ..." : "API_KEY=...";
      };
      face();
      const d = openDialog({ title: s ? `Change ${s.name}` : "Connect an app", width: 500, body: [form([
        h("label", null, h("span", null, "Name"), h("input", { type: "text", name: "name", required: true, value: s?.name || "" })),
        h("label", null, h("span", null, "How to reach it"), kind), h("label", null, targetName, target), args, h("label", null, secretName, secret),
        kind.value === "stdio" ? null : small("Catbot asks it at once what it offers."),
      ], s ? "Save" : "Connect", async (v) => {
        const given = pairs(v.secret);
        const change = { name: v.name, transport: v.transport, target: v.target, args: v.transport === "stdio" ? splitArgs(v.args) : [], ...(given.length ? { [v.transport === "http" ? "headers" : "env"]: given } : {}) };
        if (s) await patch(path(s), change); else await post("/rpc/v1/mcp/servers", { server_id: "", ...change });
        d.close();
        draw();
      }, { cancel: () => d.close(), failed: "Not connected" })] });
    };
    const item = (s) => card(
      row(h("strong", null, s.name || s.server_id), toggle("On", s.enabled !== false, async (enabled) => { await patch(path(s), { enabled }); draw(); })),
      small([s.target, ...(s.args || [])].join(" ")),
      s.problem ? h("div", { class: "problem" }, s.problem) : null,
      h("details", null, h("summary", null, `${(s.tools || []).length} tools`), (s.tools || []).map((t) => h("div", { class: "tool-line" }, h("strong", null, t.name), t.read_only ? pill("only reads") : null, h("div", { class: "mono" }, t.description)))),
      botChecks(s.bot_ids, (bot_ids) => put(path(s, "/bots"), { bot_ids })),
      h("div", { class: "chat-banner-row" },
        h("button", { class: "btn btn-sm", onclick: async (e) => { await attempt(() => post(path(s, "/probe")), { button: e.currentTarget, failed: "It does not answer", done: `${s.name} answers.` }); draw(); } }, "Test"),
        h("button", { class: "btn btn-sm", onclick: () => edit(s) }, "Change"),
        h("button", { class: "btn btn-sm btn-danger", onclick: async () => { if (await confirmDialog(`Disconnect ${s.name}?`, "Its keys are forgotten and no bot can use it.", "Disconnect") && await attempt(() => del(path(s)), { failed: "Not removed" })) draw(); } }, "Remove")));
    const draw = () => { load("mcp"); return showLoaded(out, "Connected apps", async () => { const { servers = [] } = await get("/rpc/v1/mcp/servers"); return servers.length ? servers.map(item) : small("No app is connected yet."); }); };

    async function drawComposio() {
      let c;
      try { c = await get("/rpc/v1/composio"); } catch { return fill(composio); }
      const act = (work, failed, button) => attempt(work, { failed, button }).then((ok) => { if (ok) drawComposio(); return ok; });
      const key = h("input", { type: "password", class: "filter-input grow", autocomplete: "off", placeholder: "Project key (ak_...)", "aria-label": "Composio project key" });
      const find = h("input", { type: "search", class: "filter-input grow", placeholder: "Find an app: Gmail, Notion, GitHub...", "aria-label": "Find an app" });
      const hits = h("div", { class: "stack" });
      const connect = (toolkit, name, alias) => act(async () => { const r = await post("/rpc/v1/composio/connect", { toolkit, name, alias }); const url = r.url || r.redirect_url; if (/^https:\/\//.test(url || "")) openDialog({ title: `Sign in to ${name}`, body: [h("p", { class: "dialog-words" }, "Sign in on its page, then come back here."), linkEl(url, "Open the sign-in page")] }); }, "Not connected");
      fill(composio, h("h4", { class: "panel-head-line" }, "Composio: Gmail, Calendar, Notion and more"), c.connected
        ? [row(small(`Project key ${c.key || "kept"}`), h("button", { class: "btn btn-sm", onclick: async (e) => { const b = e.currentTarget; if (await confirmDialog("Forget Composio's key?", "Bots lose these apps until a key comes back.", "Forget")) act(() => del("/rpc/v1/composio"), "Not forgotten", b); } }, "Forget key")), c.problem ? h("div", { class: "problem" }, c.problem) : null,
          (c.apps || []).map((a) => card(row(h("strong", null, a.name || a.toolkit), h("span", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", onclick: () => connect(a.toolkit, a.name) }, "+ Account"), h("button", { class: "btn btn-sm btn-danger", onclick: async () => { if (await confirmDialog(`Remove ${a.name}?`, "Its accounts are signed out.", "Remove")) act(() => del(`/rpc/v1/composio/apps/${id(a.toolkit)}`), "Not removed"); } }, "Remove"))),
            (a.accounts || []).map((x) => row(small(`${x.alias || x.id} · ${String(x.status || "").toLowerCase()}`), h("button", { class: "btn btn-sm", onclick: (e) => act(() => del(`/rpc/v1/composio/accounts/${id(x.id)}`), "Not signed out", e.currentTarget) }, "Sign out"))), botChecks(a.bot_ids, (bot_ids) => put(`/rpc/v1/composio/apps/${id(a.toolkit)}`, { bot_ids })))),
          h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); showLoaded(hits, "Composio", async () => { const { toolkits = [] } = await get(`/rpc/v1/composio/toolkits?search=${id(find.value.trim())}`); return toolkits.length ? toolkits.slice(0, 12).map((t) => row(h("span", null, t.name || t.slug), h("button", { class: "btn btn-sm", onclick: () => connect(t.slug, t.name || t.slug) }, "Connect"))) : small("No app by that name."); }); } }, find, h("button", { class: "btn btn-sm", type: "submit" }, "Find")), hits]
        : [lead("With a free Composio project key, bots can use Gmail, Google Calendar, Notion and hundreds more."), h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); const value = key.value.trim(); key.value = ""; if (value) act(() => put("/rpc/v1/composio", { key: value }), "Key not taken", e.submitter); } }, key, h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "Save key"))]);
    }
    fill(body, row(lead("Apps your bots can use. Each app works only for the bots you choose, and changes ask you first."), h("button", { class: "btn btn-sm btn-accent", onclick: () => edit(null) }, "+ App")), out, composio);
    draw();
    drawComposio();
    // Only another device or a finished sign-in needs this; an open edit is in its own dialog.
    return on("apps.changed", () => { if (!body.contains(document.activeElement)) { draw(); drawComposio(); } });
  },
};
