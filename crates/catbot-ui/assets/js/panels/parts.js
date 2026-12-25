// Small parts that several pages share.
import { h } from "../dom.js";
import { state, botOr } from "../store.js";
import { botMark } from "../mascots.js";
import { attempt } from "../dialogs.js";

/** Check boxes for bots. `onChange(ids)` hears every change; when it fails, the box goes back. */
export function botChecks(chosen, onChange, { title = "Bots that may use it" } = {}) {
  const now = new Set(chosen || []);
  return h("fieldset", { class: "bot-checks" }, h("legend", null, title),
    h("div", { class: "checks-grid" }, state.bots.map((b) => h("label", { class: "check-chip" },
      h("input", { type: "checkbox", checked: now.has(b.bot_id), onchange: async (e) => {
        const box = e.target;
        if (box.checked) now.add(b.bot_id); else now.delete(b.bot_id);
        if (!onChange) return;
        if (!(await attempt(() => onChange([...now]), { button: box, failed: "Not changed" }))) {
          box.checked = !box.checked;
          if (box.checked) now.add(b.bot_id); else now.delete(b.bot_id);
        }
      } }), botMark(b, 16), b.name))));
}
export const botSelect = (value, onchange, first) => h("select", { "aria-label": "Bot", value: value || "", onchange: onchange && ((e) => onchange(e.target.value)) }, first ? h("option", { value: "" }, first) : null, state.bots.map((b) => h("option", { value: b.bot_id }, b.name)));

export const botTag = (botId) => h("span", { class: "bot-tag" }, botMark(botOr(botId), 18), botOr(botId).name);

/** An on/off switch that saves itself. */
export function toggle(label, on, save) {
  const box = h("input", { type: "checkbox", role: "switch", checked: on, onchange: async () => { if (!(await attempt(() => save(box.checked), { button: box, failed: "Not changed" }))) box.checked = !box.checked; } });
  return h("label", { class: "switch" }, box, h("span", null, label));
}

/** A form whose fields are read by name: `fields` are elements, `submit(values)` a promise. */
export function form(fields, yes, submit, { cancel, failed = "Not saved", done } = {}) {
  return h("form", { class: "panel-form", onsubmit: async (e) => {
    e.preventDefault();
    const values = {};
    for (const el of e.target.elements) if (el.name) values[el.name] = el.type === "checkbox" ? el.checked : el.value.trim();
    await attempt(() => submit(values, e.target), { button: e.submitter, failed, done });
  } }, fields, h("div", { class: "modal-actions" }, cancel ? h("button", { class: "btn", onclick: cancel }, "Cancel") : null, h("button", { class: "btn btn-accent", type: "submit" }, yes)));
}

export const lead = (words) => h("p", { class: "panel-lead" }, words);
export const pill = (words, kind = "muted") => h("span", { class: `pill pill-${kind}` }, words);
export const row = (...kids) => h("div", { class: "card-row" }, kids);
export const card = (...kids) => h("div", { class: "card" }, kids);
export const small = (words) => h("div", { class: "mono" }, words);
