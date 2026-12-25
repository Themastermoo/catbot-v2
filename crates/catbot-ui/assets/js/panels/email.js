// Mailboxes, and the emails bots wrote. Nothing goes out before you press Send.
import { h, fill } from "../dom.js";
import { get, post, patch, del, id } from "../api.js";
import { on } from "../events.js";
import { attempt, openDialog, confirmDialog, showLoaded } from "../dialogs.js";
import { shortWhen } from "../words.js";
import { botChecks, botTag, lead, card, row, small, form, pill } from "./parts.js";

const WAITS = /^(draft|pending|failed|needs_approval)/;

export const emailPanel = {
  id: "email", group: "Tools", icon: "✉", title: "Email",
  mount(body) {
    const boxes = h("div", { class: "stack" });
    const drafts = h("div", { class: "stack" });
    const path = (a, more = "") => `/rpc/v1/email/accounts/${id(a.account_id)}${more}`;
    const edit = (a) => {
      const security = (name, value) => h("select", { name, value: value || "tls", "aria-label": "Security" }, h("option", { value: "tls" }, "TLS"), h("option", { value: "starttls" }, "STARTTLS"), h("option", { value: "plain" }, "None (this computer only)"));
      const text = (name, value, extra) => h("input", { type: "text", name, value: value ?? "", ...extra });
      const d = openDialog({ title: a ? `Change ${a.label || a.from_address}` : "Add a mailbox", width: 500, body: [form([
        h("label", null, h("span", null, "Email address"), text("from_address", a?.from_address, { type: "email", required: true })),
        h("label", null, h("span", null, "Name for it"), text("label", a?.label)),
        h("label", null, h("span", null, "Password"), h("input", { type: "password", name: "password", autocomplete: "new-password", placeholder: a?.has_password ? "Kept. Leave empty to keep it." : "An app password, if your mail service gives one" })),
        h("details", { open: Boolean(a) }, h("summary", null, "Mail servers (known services fill in by themselves)"),
          h("label", null, h("span", null, "Sign-in name, when it is not the address"), text("username", a?.username)),
          row(h("label", { class: "grow" }, h("span", null, "Sending server (SMTP)"), text("smtp_host", a?.smtp_host)), h("label", null, h("span", null, "Port"), h("input", { type: "number", name: "smtp_port", value: a?.smtp_port ?? "" })), h("label", null, h("span", null, "Security"), security("smtp_security", a?.smtp_security))),
          row(h("label", { class: "grow" }, h("span", null, "Reading server (IMAP)"), text("imap_host", a?.imap_host)), h("label", null, h("span", null, "Port"), h("input", { type: "number", name: "imap_port", value: a?.imap_port ?? "" })), h("label", null, h("span", null, "Security"), security("imap_security", a?.imap_security)))),
      ], a ? "Save" : "Add", async (v, el) => {
        el.elements.password.value = "";
        const change = { from_address: v.from_address, label: v.label || v.from_address };
        for (const k of ["password", "username"]) if (v[k]) change[k] = v[k];
        for (const k of ["smtp", "imap"]) if (v[`${k}_host`]) Object.assign(change, { [`${k}_host`]: v[`${k}_host`], [`${k}_security`]: v[`${k}_security`], ...(v[`${k}_port`] ? { [`${k}_port`]: Number(v[`${k}_port`]) } : {}) });
        if (a) await patch(path(a), change); else await post("/rpc/v1/email/accounts", { account_id: "", ...change });
        d.close();
        drawBoxes();
      }, { cancel: () => d.close(), failed: "The mailbox did not let Catbot in" })] });
    };
    const drawBoxes = () => showLoaded(boxes, "Email", async () => {
      const { accounts = [] } = await get("/rpc/v1/email/accounts");
      return accounts.length ? accounts.map((a) => card(row(h("strong", null, a.label || a.from_address), small(a.from_address)), a.bot_ids ? botChecks(a.bot_ids, (bot_ids) => patch(path(a), { bot_ids })) : null,
        h("div", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm", onclick: (e) => attempt(() => post(path(a, "/test")), { button: e.currentTarget, failed: "It does not work", done: "The mailbox works." }) }, "Test"), h("button", { class: "btn btn-sm", onclick: () => edit(a) }, "Change"), h("button", { class: "btn btn-sm btn-danger", onclick: async () => { if (await confirmDialog("Remove this mailbox?", "Catbot forgets its password. Your mail stays where it is.", "Remove") && await attempt(() => del(path(a)), { failed: "Not removed" })) drawBoxes(); } }, "Remove")))) : small("No mailbox yet.");
    });
    const drawDrafts = () => showLoaded(drafts, "Emails", async () => {
      const list = (await get("/rpc/v1/email/drafts")).drafts || [];
      const act = (m, what, failed) => async (e) => { await attempt(() => post(`/rpc/v1/email/drafts/${id(m.draft_id)}/${what}`), { button: e.currentTarget, failed }); drawDrafts(); };
      return list.length ? list.map((m) => card(row(h("strong", null, m.subject || "(no subject)"), pill(m.status, m.status === "sent" ? "ok" : WAITS.test(m.status) ? "warn" : "muted")), row(small(`To ${m.to_address}${m.cc_address ? `, copy to ${m.cc_address}` : ""}`), botTag(m.bot_id)),
        h("pre", { class: "ask-detail" }, m.body), m.problem ? h("div", { class: "problem" }, m.problem) : null, m.status === "unsure" ? h("div", { class: "problem" }, "It may have gone out already. Look in your Sent folder before you write it again.") : null,
        row(small(shortWhen(m.created_at)), WAITS.test(m.status) ? h("span", { class: "chat-banner-row" }, h("button", { class: "btn btn-sm btn-accent", onclick: act(m, "send", "Not sent") }, "Send"), h("button", { class: "btn btn-sm btn-danger", onclick: act(m, "reject", "Not rejected") }, "Reject")) : null))) : small("No emails wait.");
    });
    fill(body, row(lead("Bots read these mailboxes and write emails. You send them."), h("button", { class: "btn btn-sm btn-accent", onclick: () => edit(null) }, "+ Mailbox")), boxes, h("h4", { class: "panel-head-line" }, "Emails your bots wrote"), drafts);
    drawBoxes();
    drawDrafts();
    return on("email.changed", () => { if (!body.contains(document.activeElement)) drawDrafts(); });
  },
};
