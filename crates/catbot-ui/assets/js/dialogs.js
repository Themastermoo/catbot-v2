// Dialogs, short notices and "are you sure". The app's window has no reliable built-in ones.
import { h, fill } from "./dom.js";
import { hasDeviceKey } from "./api.js";

const FOCUSABLE = "button:not([disabled]),input:not([disabled]):not([type=hidden]),select:not([disabled]),textarea:not([disabled]),a[href],[tabindex='0']";
const stack = [];

/**
 * Shows a dialog and answers `{ card, body, close }`. Focus goes in, stays in, and goes back after.
 * `onClose` runs once, however it closes.
 */
export function openDialog({ title, width, body = [], actions = [], onClose, className = "", label }) {
  const before = document.activeElement;
  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    stack.splice(stack.indexOf(entry), 1);
    veil.remove();
    onClose?.();
    if (before instanceof HTMLElement && before.isConnected) before.focus({ preventScroll: true });
  };
  const content = h("div", { class: "dialog-body" }, body);
  const card = h("div", { class: `modal-card ${className}`, role: "dialog", "aria-modal": "true", "aria-label": label || (typeof title === "string" ? title : "Dialog"), tabindex: "-1", style: width ? `width:${width}px` : "" },
    h("div", { class: "modal-head" }, h("h3", null, title), h("button", { class: "icon-btn", title: "Close", "aria-label": "Close", onclick: close }, "✕")),
    content,
    actions.length ? h("div", { class: "modal-actions" }, actions) : null);
  const veil = h("div", { class: "modal", onpointerdown: (e) => { if (e.target === veil) close(); } }, card);
  const entry = { card, close };
  stack.push(entry);
  document.body.append(veil);
  (card.querySelector("[autofocus]") || content.querySelector(FOCUSABLE) || card).focus({ preventScroll: true });
  return { card, body: content, close };
}

export const dialogOpen = () => stack.length > 0;

document.addEventListener("keydown", (e) => {
  const top = stack.at(-1);
  if (!top) return;
  if (e.key === "Escape") {
    e.preventDefault();
    top.close();
  } else if (e.key === "Tab") {
    const all = [...top.card.querySelectorAll(FOCUSABLE)].filter((el) => el.offsetParent !== null);
    if (!all.length) return e.preventDefault();
    const edge = e.shiftKey ? all[0] : all.at(-1);
    if (document.activeElement === edge || !top.card.contains(document.activeElement)) {
      e.preventDefault();
      (e.shiftKey ? all.at(-1) : all[0]).focus();
    }
  }
});

/** Asks before something that cannot be taken back. */
export function confirmDialog(title, words, yes = "OK", danger = true) {
  return new Promise((answer) => {
    let said = false;
    const d = openDialog({
      title, body: [h("p", { class: "dialog-words" }, words)], onClose: () => answer(said),
      actions: [
        h("button", { class: "btn", autofocus: true, onclick: () => d.close() }, "Cancel"),
        h("button", { class: `btn ${danger ? "btn-danger" : "btn-accent"}`, onclick: () => { said = true; d.close(); } }, yes),
      ],
    });
  });
}

/** Asks for one line of words. Answers null when closed. */
export function promptDialog(title, value = "", { label = "Name", yes = "Save", placeholder = "" } = {}) {
  return new Promise((answer) => {
    let said = null;
    const input = h("input", { type: "text", value, placeholder, "aria-label": label, autofocus: true });
    const form = h("form", { onsubmit: (e) => { e.preventDefault(); said = input.value.trim() || null; d.close(); } },
      h("label", null, h("span", null, label), input),
      h("div", { class: "modal-actions" }, h("button", { class: "btn", onclick: () => d.close() }, "Cancel"), h("button", { class: "btn btn-accent", type: "submit" }, yes)));
    const d = openDialog({ title, body: [form], onClose: () => answer(said) });
    input.select();
  });
}

let shelf = null;
/** A short notice at the bottom. Errors stay until closed. */
export function toast(words, kind = "info", action) {
  if (!shelf) document.body.append((shelf = h("div", { class: "toasts", "aria-live": "polite" })));
  const line = h("div", { class: `toast ${kind === "error" ? "toast-error" : ""}`, role: kind === "error" ? "alert" : "status" }, h("span", null, words));
  if (action) line.append(h("button", { class: "btn btn-sm", onclick: () => { line.remove(); action.run(); } }, action.label));
  line.append(h("button", { class: "icon-btn", "aria-label": "Close", onclick: () => line.remove() }, "✕"));
  shelf.append(line);
  while (shelf.children.length > 4) shelf.firstChild.remove();
  if (kind !== "error") setTimeout(() => line.remove(), 6000);
  return line;
}

/** Runs a button's work: the button rests meanwhile, and a failure is said in words. */
export async function attempt(work, { button, failed = "That did not work", done } = {}) {
  if (button) button.disabled = true;
  try {
    const answer = await work();
    if (done) toast(done);
    return answer ?? true;
  } catch (e) {
    toast(`${failed}: ${e.message}`, "error");
    return null;
  } finally {
    if (button) button.disabled = false;
  }
}

/** A small menu beside a button: `[{ label, run, danger, checked }]`, or null for a line between. */
export function openMenu(anchor, items) {
  closeMenu();
  const before = document.activeElement;
  const menu = h("div", { class: "menu", role: "menu" }, items.map((it) => (it === null
    ? h("div", { class: "menu-line", role: "separator" })
    : h("button", { class: `menu-item ${it.danger ? "danger" : ""}`, role: "menuitem", disabled: Boolean(it.disabled), onclick: () => { closeMenu(); it.run(); } }, it.checked === undefined ? null : h("span", { class: "menu-check" }, it.checked ? "✓" : ""), it.label))));
  document.body.append(menu);
  const a = anchor.getBoundingClientRect();
  const m = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(6, Math.min(innerWidth - m.width - 6, a.right - m.width))}px`;
  menu.style.top = `${a.bottom + m.height + 6 > innerHeight ? Math.max(6, a.top - m.height - 4) : a.bottom + 4}px`;
  const keys = (e) => {
    const all = [...menu.querySelectorAll("button:not([disabled])")];
    const at = all.indexOf(document.activeElement);
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeMenu(); }
    else if (e.key === "ArrowDown") { e.preventDefault(); all[(at + 1) % all.length]?.focus(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); all[(at - 1 + all.length) % all.length]?.focus(); }
  };
  const away = (e) => { if (!menu.contains(e.target)) closeMenu(); };
  document.addEventListener("keydown", keys, true);
  document.addEventListener("pointerdown", away, true);
  menu.__done = () => {
    document.removeEventListener("keydown", keys, true);
    document.removeEventListener("pointerdown", away, true);
    if (menu.contains(document.activeElement) && before?.isConnected) before.focus({ preventScroll: true });
  };
  menu.querySelector("button")?.focus();
}
export function closeMenu() {
  const menu = document.querySelector(".menu");
  menu?.__done?.();
  menu?.remove();
}

/** The line a part shows when its route is not in this copy. */
export const notReady = (what) => h("div", { class: "mono not-ready" }, hasDeviceKey() ? `${what}: only on the home computer.` : `${what} is not ready in this copy of Catbot yet.`);

/** Loads into `box`: a word while it waits, the content, or why not. */
export async function showLoaded(box, what, work) {
  fill(box, h("div", { class: "mono", role: "status" }, "Loading…"));
  try {
    fill(box, await work());
  } catch (e) {
    fill(box, e.missing ? notReady(what) : h("div", { class: "problem", role: "alert" }, e.message, " ", h("button", { class: "btn btn-sm", onclick: () => showLoaded(box, what, work) }, "Try again")));
  }
}
