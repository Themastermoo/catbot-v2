// Draws the board: boxes in columns, that dock, stack, resize, fold, and open/close from the top
// bar. Each box's inside belongs to the brick that registered it, is made once, and only moves; so
// a layout change never empties a message box or restarts a game.
import { h, fill } from "./dom.js";
import { get, put } from "./api.js";
import * as model from "./board_model.js";
import { bindDocking, bindColumnBar, bindRowBar } from "./docking.js";

const SAVED = "catbot_v2_board_2d";
const PHONE = matchMedia("(max-width: 760px)");
// Compact cards hug their natural height when sharing a column with a scrolling box (like Bots or Chat).
const HUG_CONTENT = new Set(["chief", "gpus", "inbox", "skydive"]);

let board = model.defaultBoard();
try { board = model.normalizeBoard(JSON.parse(localStorage.getItem(SAVED))); } catch { /* start fresh */ }

const widgets = new Map(); // id -> { meta, section, head parts, body }
const homes = new Map(); // id -> last { colIdx, widgetIdx, weight }
const listeners = new Set();
let grid = null;
let shown = "";
let phoneBox = "chat";
let saving = 0;
let expansionEl = null;
let expansionRatio = 0.28;

function notify() {
  for (const fn of listeners) fn();
}

export function onBoardChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** `{ id, icon, title(), badge(), actions?, mount(body), onOpen?(params), onClose?() }`. */
export function registerWidget(meta) {
  const parts = { title: h("span"), badge: h("span", { class: "pill pill-muted" }), moves: h("span", { class: "panel-moves" }) };
  const headId = `box-${meta.id}`;
  parts.title.id = headId;
  const head = h("div", { class: "panel-head", title: "Drag to stack over or under any box, or drop on a side edge for its own column" },
    h("span", { class: "panel-title" }, h("span", { class: meta.id === "chief" ? "chief-star" : "", "aria-hidden": "true" }, meta.icon), parts.title, parts.badge),
    h("div", { class: "panel-head-actions" }, meta.actions?.() || null, parts.moves));
  const body = h("div", { class: "panel-body" });
  const section = h("section", { class: "panel widget-box", "aria-labelledby": headId, data: { widget: meta.id } }, head, body);
  widgets.set(meta.id, { meta, section, body, parts });
  bindDocking(head, meta.id, {
    title: (id) => `${widgets.get(id).meta.icon} ${widgets.get(id).meta.title()}`,
    name: (id) => widgets.get(id)?.meta.title() || id,
    drop: (id, target) => change((b) => model.moveTo(b, id, target)),
    // A click on a folded box opens it.
    click: (id) => { if (model.find(board, id)?.widget.collapsed) toggle(id); },
  });
  meta.mount(body);
}

/** Says a box's title or badge again. */
export function refreshHead(id) {
  const w = widgets.get(id);
  if (!w) return;
  const badge = String(w.meta.badge?.() || "");
  w.parts.title.textContent = w.meta.title();
  w.parts.badge.textContent = badge;
  w.parts.badge.hidden = !badge;
}

export function startBoard(el) {
  grid = el;
  PHONE.addEventListener("change", () => { draw(); notify(); });
  draw();
  for (const col of board.columns) for (const w of col.widgets) widgets.get(w.id)?.meta.onOpen?.();
  notify();
  // The server's board wins over this device's copy, once, at the start.
  get("/rpc/v1/board").then((r) => {
    if (!r.board) return;
    const prevOpen = new Set(board.columns.flatMap((c) => c.widgets.map((w) => w.id)));
    board = model.normalizeBoard(r.board);
    draw();
    const nextOpen = new Set(board.columns.flatMap((c) => c.widgets.map((w) => w.id)));
    for (const id of prevOpen) if (!nextOpen.has(id)) widgets.get(id)?.meta.onClose?.();
    for (const id of nextOpen) if (!prevOpen.has(id)) widgets.get(id)?.meta.onOpen?.();
    notify();
  }).catch(() => {});
}

export function change(fn) {
  const prevOpen = new Set(board.columns.flatMap((c) => c.widgets.map((w) => w.id)));
  board = model.normalizeBoard(fn(board));
  draw();
  const nextOpen = new Set(board.columns.flatMap((c) => c.widgets.map((w) => w.id)));
  for (const id of prevOpen) if (!nextOpen.has(id)) widgets.get(id)?.meta.onClose?.();
  for (const id of nextOpen) if (!prevOpen.has(id)) widgets.get(id)?.meta.onOpen?.();
  save();
  notify();
}
export const presets = {
  equal: () => change(model.equalWidths),
  chat: () => change((b) => model.widen(b, "chat")),
  stage: () => change((b) => model.widen(b, "stage")),
  reset: () => { homes.clear(); change(model.defaultBoard); },
};

export const isOpen = (id) => (PHONE.matches ? phoneBox === id : model.isOpen(board, id));

/** Opens a full center+right expansion workspace beside a single left Bot Chat card, or restores the board. */
export function setExpansionWorkspace(el, { animate = true } = {}) {
  const had = Boolean(expansionEl);
  const chat = widgets.get("chat")?.section;
  const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
  const before = animate && !reduced && chat?.isConnected ? chat.getBoundingClientRect() : null;

  expansionEl = el || null;
  shown = "";
  draw();
  notify();

  if (before && chat?.isConnected) {
    const after = chat.getBoundingClientRect();
    const dx = before.left - after.left;
    const dy = before.top - after.top;
    if (Math.abs(dx) > 1 || Math.abs(dy) > 1) {
      grid?.classList.add("is-transitioning");
      chat.style.transition = "none";
      chat.style.transform = `translate3d(${dx}px, ${dy}px, 0)`;
      chat.style.willChange = "transform";
      chat.style.zIndex = "30";
      // Wait two frames so WebKitGTK finishes text reflow before starting the GPU slide.
      requestAnimationFrame(() => requestAnimationFrame(() => {
        chat.style.transition = "transform 360ms cubic-bezier(0.22, 1, 0.36, 1)";
        chat.style.transform = "translate3d(0, 0, 0)";
        const clean = () => {
          chat.style.transition = "";
          chat.style.transform = "";
          chat.style.willChange = "";
          chat.style.zIndex = "";
          grid?.classList.remove("is-transitioning");
          chat.removeEventListener("transitionend", onEnd);
        };
        const onEnd = (e) => { if (e.target === chat && e.propertyName === "transform") clean(); };
        chat.addEventListener("transitionend", onEnd);
        setTimeout(clean, 440);
      }));
    }
  }
  if (had && !expansionEl) document.dispatchEvent(new CustomEvent("catbot:expansion-closed"));
}

export const isExpansionOpen = () => Boolean(expansionEl);

export function openCard(id, params) {
  if (expansionEl && id !== "chat") setExpansionWorkspace(null);
  if (PHONE.matches) {
    phoneBox = id;
    draw();
    widgets.get(id)?.meta.onOpen?.(params);
    notify();
    return;
  }
  const wasOpen = model.isOpen(board, id);
  board = model.openCard(board, id, homes);
  draw();
  if (!wasOpen || params !== undefined) widgets.get(id)?.meta.onOpen?.(params);
  save();
  notify();
}

export function closeCard(id) {
  if (PHONE.matches) return;
  if (!model.isOpen(board, id)) return;
  board = model.closeCard(board, id, homes);
  widgets.get(id)?.meta.onClose?.();
  draw();
  save();
  notify();
}

export function toggleCard(id, params) {
  if (PHONE.matches) { openCard(id, params); return; }
  if (model.isOpen(board, id)) closeCard(id);
  else openCard(id, params);
}

/** Makes sure a box can be seen: opened, unfolded, and on a phone the one on screen. */
export function show(id, params) {
  openCard(id, params);
}

function toggle(id) {
  const at = model.find(board, id);
  if (!at) return;
  at.widget.collapsed = !at.widget.collapsed;
  draw();
  save();
}

function save() {
  try { localStorage.setItem(SAVED, JSON.stringify(board)); } catch { /* full or off */ }
  if (PHONE.matches) return; // A phone's one box at a time is not the desk's layout.
  clearTimeout(saving);
  saving = setTimeout(() => put("/rpc/v1/board", board).catch((e) => console.warn(`The layout was not saved: ${e.message}`)), 250);
}

const structure = () => (expansionEl ? "expansion" : PHONE.matches ? "phone" : board.columns.map((c) => c.widgets.map((w) => w.id + (w.collapsed ? "-" : "")).join(",")).join("|"));

function draw() {
  if (!grid) return;
  const next = structure();
  if (next !== shown) {
    shown = next;
    const focused = document.activeElement;
    place();
    if (focused?.isConnected && focused !== document.activeElement) focused.focus({ preventScroll: true });
  }
  if (expansionEl) sizeExpansion();
  else if (PHONE.matches) drawPhone();
  else size();
  for (const id of widgets.keys()) refreshHead(id);
}

function sizeExpansion() {
  const cols = grid.querySelectorAll(":scope > .board-col");
  if (cols.length < 2) return;
  const left = Math.max(0.18, Math.min(0.48, expansionRatio));
  const right = 1 - left;
  cols[0].style.flex = `0 0 calc(${(left * 100).toFixed(2)}% - 6px)`;
  cols[1].style.flex = `0 0 calc(${(right * 100).toFixed(2)}% - 6px)`;
  const chat = widgets.get("chat");
  if (chat) {
    chat.section.hidden = false;
    chat.section.classList.remove("collapsed", "hug-box");
    chat.section.style.flex = "1 1 0%";
    fill(chat.parts.moves);
  }
  expansionEl.style.flex = "1 1 0%";
}

function place() {
  grid.classList.toggle("one-box", PHONE.matches);
  // Remember how far each part was scrolled: moving an element forgets it.
  const scrolled = [...grid.querySelectorAll("*")].filter((el) => el.scrollTop).map((el) => [el, el.scrollTop]);
  if (expansionEl) {
    const chat = widgets.get("chat");
    const splitProxy = { columns: [{ width: expansionRatio }, { width: 1 - expansionRatio }] };
    const bar = bindColumnBar(
      h("div", { class: "resizer", title: "Drag to resize Bot Chat and Studio workspace" }),
      () => splitProxy,
      0,
      () => { expansionRatio = splitProxy.columns[0].width; sizeExpansion(); },
      () => {},
      () => { expansionRatio = 0.28; splitProxy.columns[0].width = 0.28; splitProxy.columns[1].width = 0.72; sizeExpansion(); },
    );
    fill(grid,
      h("div", { class: "board-col", data: { colIdx: 0 } }, chat ? [chat.section] : []),
      bar,
      h("div", { class: "board-col expansion-col", data: { colIdx: 1 } }, [expansionEl]));
  } else if (PHONE.matches) {
    const tabs = h("nav", { class: "phone-tabs", "aria-label": "Boxes" }, [...widgets.values()].map((w) =>
      h("button", { class: "phone-tab", data: { box: w.meta.id }, "aria-label": w.meta.title(), onclick: () => { openCard(w.meta.id); } }, h("span", { "aria-hidden": "true" }, w.meta.icon), h("span", null, w.meta.short || w.meta.title()))));
    fill(grid, h("div", { class: "board-col" }, [...widgets.values()].map((w) => w.section)), tabs);
  } else if (!board.columns.length) {
    fill(grid, h("div", { class: "empty-board" },
      h("strong", null, "All cards are closed"),
      h("p", { class: "mono" }, "Click any button in the top bar above to open its card here."),
      h("button", { class: "btn btn-sm btn-accent", onclick: presets.reset }, "↺ Restore default layout")));
  } else {
    fill(grid, board.columns.flatMap((col, ci) => [
      h("div", { class: "board-col", data: { colIdx: ci } }, col.widgets.flatMap((w, wi) => {
        const entry = widgets.get(w.id);
        if (!entry) return [];
        const { section } = entry;
        section.dataset.widx = wi;
        const below = col.widgets[wi + 1];
        if (!below) return [section];
        return [section, w.collapsed || below.collapsed || HUG_CONTENT.has(w.id) || HUG_CONTENT.has(below.id) ? h("div", { class: "widget-gap" }) : bindRowBar(h("div", { class: "h-resizer", title: "Drag to change the boxes' heights" }), () => board.columns[ci], wi, size, save)];
      })),
      ci < board.columns.length - 1
        ? bindColumnBar(h("div", { class: "resizer", title: "Drag to change the widths. Double-click to make them equal." }), () => board, ci, size, save, presets.equal)
        : null,
    ]));
  }
  for (const [el, top] of scrolled) if (el.isConnected) el.scrollTop = top;
}

function drawPhone() {
  for (const [id, w] of widgets) {
    w.section.hidden = id !== phoneBox;
    w.section.classList.remove("collapsed");
    w.section.style.flex = "1 1 0%";
    fill(w.parts.moves);
  }
  for (const tab of grid.querySelectorAll(".phone-tab")) {
    const on = tab.dataset.box === phoneBox;
    tab.classList.toggle("active", on);
    tab.setAttribute("aria-current", on ? "true" : "false");
  }
}

function size() {
  const n = board.columns.length;
  if (!n) return;
  const reserve = ((n - 1) * 12) / n;
  board.columns.forEach((col, ci) => {
    const colEl = grid.querySelector(`.board-col[data-col-idx="${ci}"]`);
    if (!colEl) return;
    colEl.style.flex = `0 0 calc(${(col.width * 100).toFixed(2)}% - ${reserve.toFixed(2)}px)`;
    const expanded = col.widgets.filter((w) => !w.collapsed);
    const hasFlex = expanded.some((w) => !HUG_CONTENT.has(w.id));
    const isHug = (w) => !w.collapsed && hasFlex && HUG_CONTENT.has(w.id);
    const sum = expanded.filter((w) => !isHug(w)).reduce((a, w) => a + w.weight, 0) || 1;
    col.widgets.forEach((w, wi) => {
      const entry = widgets.get(w.id);
      if (!entry) return;
      const { section, parts } = entry;
      section.hidden = false;
      section.classList.toggle("collapsed", w.collapsed);
      const hug = isHug(w);
      section.classList.toggle("hug-box", hug);
      section.style.flex = w.collapsed || hug ? "" : `${(w.weight / sum).toFixed(4)} 1 0%`;
      moves(parts.moves, w, ci, wi, col);
    });
  });
}

function moves(box, w, ci, wi, col) {
  const many = col.widgets.length > 1;
  const sig = `${ci},${wi},${col.widgets.length},${board.columns.length},${w.collapsed}`;
  if (box.__sig === sig) return;
  box.__sig = sig;
  const had = document.activeElement?.closest?.(".panel-moves") === box ? document.activeElement.dataset.do : null;
  const name = widgets.get(w.id).meta.title();
  const button = (what, face, words, ok, run) => h("button", { class: "icon-btn panel-move-btn", disabled: !ok, title: words, "aria-label": `${name}: ${words}`, data: { do: what }, onclick: run }, face);
  const go = (dir) => () => change((b) => model.step(b, w.id, dir));
  fill(box,
    button("left", "←", "Move left, or into its own left column", ci > 0 || many, go("left")),
    many ? button("up", "↑", "Move up", wi > 0, go("up")) : null,
    many ? button("down", "↓", "Move down", wi < col.widgets.length - 1, go("down")) : null,
    button("right", "→", "Move right, or into its own right column", ci < board.columns.length - 1 || many, go("right")),
    many ? button("pop", "⧉", "Its own column", true, () => change((b) => model.popOut(b, w.id))) : null,
    button("fold", w.collapsed ? "▸" : "▾", w.collapsed ? "Open box" : "Fold box", true, () => toggle(w.id)),
    button("close", "✕", "Close card", true, () => closeCard(w.id)));
  if (had) box.querySelector(`[data-do="${had}"]`)?.focus();
}

/** Swaps the columns of two boxes. */
export const swapColumns = (a, b) => change((bd) => {
  const x = model.find(bd, a), y = model.find(bd, b);
  if (x && y && x.colIdx !== y.colIdx) [bd.columns[x.colIdx], bd.columns[y.colIdx]] = [bd.columns[y.colIdx], bd.columns[x.colIdx]];
  return bd;
});
