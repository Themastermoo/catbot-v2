// Suggestions while typing: `@` names a bot, `/` at the start names a command.
import { h, reconcile } from "../dom.js";

/** `sources(kind)` answers `[{ insert, label, hint, icon? }]` for "@" or "/". */
export function createSuggest(box, sources) {
  let items = [];
  let at = 0;
  let from = 0;
  let closedAt = null; // the word Esc closed the list for
  const list = h("div", { class: "suggest", role: "listbox", id: `suggest-${Math.random().toString(36).slice(2)}`, "aria-label": "Suggestions", hidden: true });
  box.setAttribute("aria-controls", list.id);
  box.setAttribute("aria-autocomplete", "list");

  function word() {
    const before = box.value.slice(0, box.selectionStart);
    const m = /(?:^|\s)([@/])([\w.-]*)$/.exec(before);
    if (!m || (m[1] === "/" && before.trimStart() !== m[1] + m[2])) return null;
    return { kind: m[1], typed: m[2].toLowerCase(), from: before.length - m[2].length - 1 };
  }
  function update() {
    const w = word();
    if (!w || closedAt === w.from) { if (!w) closedAt = null; return hide(); }
    from = w.from;
    items = sources(w.kind).filter((i) => i.insert.slice(1).toLowerCase().startsWith(w.typed) || (w.typed && i.label.toLowerCase().includes(w.typed))).slice(0, 8);
    if (!items.length) return hide();
    at = Math.min(at, items.length - 1);
    draw();
  }
  function draw() {
    list.hidden = false;
    reconcile(list, items.map((i, n) => ({ ...i, n })), (i) => i.insert, (i) => `${i.n === at}${i.label}${i.hint}`, (i) => h("div", { class: `suggest-item ${i.n === at ? "active" : ""}`, role: "option", id: `${list.id}-${i.n}`, "aria-selected": String(i.n === at), onpointerdown: (e) => { e.preventDefault(); pick(i); } }, i.icon?.() || null, h("strong", null, i.insert), h("span", { class: "mono" }, i.hint)));
    box.setAttribute("aria-activedescendant", `${list.id}-${at}`);
  }
  function hide() {
    at = 0;
    list.hidden = true;
    items = [];
    box.removeAttribute("aria-activedescendant");
  }
  function pick(item) {
    const end = box.selectionStart;
    box.setRangeText(`${item.insert} `, from, end, "end");
    hide();
    box.focus();
    box.dispatchEvent(new Event("input", { bubbles: true }));
  }
  box.addEventListener("input", update);
  box.addEventListener("click", update);
  box.addEventListener("blur", hide);

  return {
    list, hide,
    /** Answers true when the list used the key. */
    key(e) {
      if (list.hidden) return false;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") { at = (at + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length; draw(); } else if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        // A command typed in full is sent, not finished.
        if (e.key === "Enter" && box.value.trim() === items[at].insert) { hide(); return false; }
        pick(items[at]);
      } else if (e.key === "Escape") { closedAt = from; hide(); } else return false;
      e.preventDefault();
      e.stopPropagation();
      return true;
    },
  };
}
