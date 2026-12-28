// Where each box stands: columns of stacked boxes, with their widths and heights, plus closed
// boxes waiting in the top bar. Numbers only; board.js draws it.

export const ALL = [
  "chief", "bots", "chat", "projects", "stage",
  "generations", "apps", "pdfs", "audit",
  "gpus", "inbox", "skydive", "models", "modules", "remote",
  "team", "auto", "settings",
];

const DEFAULT_HIDDEN = new Set([
  "generations", "apps", "pdfs", "audit",
  "gpus", "inbox", "skydive", "models", "modules", "remote",
  "team", "auto", "settings",
]);

export function defaultBoard() {
  return {
    columns: [
      {
        width: 0.25,
        widgets: [
          { id: "chief", weight: 0.16, collapsed: false },
          { id: "bots", weight: 0.84, collapsed: false },
        ],
      },
      { width: 0.43, widgets: [{ id: "chat", weight: 1, collapsed: false }] },
      {
        width: 0.32,
        widgets: [
          { id: "projects", weight: 0.46, collapsed: false },
          { id: "stage", weight: 0.54, collapsed: false },
        ],
      },
    ],
    hidden: [...DEFAULT_HIDDEN],
  };
}

/** A saved board made whole: no unknown or doubled boxes, widths that add up to 1. */
export function normalizeBoard(raw) {
  if (!raw || !Array.isArray(raw.columns)) return defaultBoard();
  const seen = new Set();
  const cols = [];
  for (const c of raw.columns) {
    const widgets = [];
    for (const w of Array.isArray(c?.widgets) ? c.widgets : []) {
      const id = typeof w === "string" ? w : w?.id;
      if (!ALL.includes(id) || seen.has(id)) continue;
      seen.add(id);
      widgets.push({ id, weight: Math.max(0.08, Number(w.weight) || 0.3), collapsed: Boolean(w.collapsed) });
    }
    if (widgets.length) cols.push({ width: Math.max(0.12, Number(c.width) || 0.25), widgets });
  }
  const hidden = [];
  const hasExplicitHidden = Array.isArray(raw.hidden);
  for (const id of hasExplicitHidden ? raw.hidden : []) {
    if (!ALL.includes(id) || seen.has(id)) continue;
    seen.add(id);
    hidden.push(id);
  }
  if (!cols.length && !hidden.length) return defaultBoard();
  for (const id of ALL) {
    if (seen.has(id)) continue;
    seen.add(id);
    if (DEFAULT_HIDDEN.has(id) || hasExplicitHidden) hidden.push(id);
    else if (cols.length) cols[0].widgets.push({ id, weight: 0.28, collapsed: false });
    else cols.push({ width: 1, widgets: [{ id, weight: 1, collapsed: false }] });
  }
  const sum = cols.reduce((n, c) => n + c.width, 0);
  if (sum > 0) for (const c of cols) c.width /= sum;
  return { columns: cols, hidden };
}

export function find(board, id) {
  for (let colIdx = 0; colIdx < board.columns.length; colIdx++) {
    const col = board.columns[colIdx];
    const widgetIdx = col.widgets.findIndex((w) => w.id === id);
    if (widgetIdx !== -1) return { colIdx, widgetIdx, col, widget: col.widgets[widgetIdx] };
  }
  return null;
}

export const isOpen = (board, id) => Boolean(find(board, id));

/** Closes a card from the board and remembers where it was so reopening brings it back. */
export function closeCard(board, id, homes) {
  const at = find(board, id);
  if (!at) return board;
  homes?.set(id, { colIdx: at.colIdx, widgetIdx: at.widgetIdx, weight: at.widget.weight });
  at.col.widgets.splice(at.widgetIdx, 1);
  if (!at.col.widgets.length) board.columns.splice(at.colIdx, 1);
  if (!board.hidden.includes(id)) board.hidden.push(id);
  return normalizeBoard(board);
}

/** Opens a closed card onto the board (in its previous spot or a sensible home column). */
export function openCard(board, id, homes) {
  const existing = find(board, id);
  if (existing) {
    existing.widget.collapsed = false;
    return board;
  }
  if (!ALL.includes(id)) return board;
  board.hidden = (board.hidden || []).filter((x) => x !== id);
  const cols = board.columns;
  const saved = homes?.get(id);
  if (!cols.length) {
    cols.push({ width: 1, widgets: [{ id, weight: 1, collapsed: false }] });
    return normalizeBoard(board);
  }
  if (saved) {
    const colIdx = Math.max(0, Math.min(cols.length - 1, saved.colIdx));
    const list = cols[colIdx].widgets;
    const at = Math.max(0, Math.min(list.length, saved.widgetIdx));
    list.splice(at, 0, { id, weight: Math.max(0.14, saved.weight || 0.35), collapsed: false });
    return normalizeBoard(board);
  }
  const wideTool = id === "team" || id === "auto" || id === "settings";
  if (wideTool && cols.length <= 2) {
    const width = 0.4;
    for (const c of cols) c.width *= 1 - width;
    cols.push({ width, widgets: [{ id, weight: 1, collapsed: false }] });
    return normalizeBoard(board);
  }
  let colIdx = cols.length - 1;
  let at = cols[colIdx].widgets.length;
  let weight = 0.38;
  if (id === "chief") { colIdx = 0; at = 0; weight = 0.16; }
  else if (id === "bots") { colIdx = 0; at = cols[0].widgets[0]?.id === "chief" ? 1 : 0; weight = 0.72; }
  else if (id === "gpus" || id === "inbox") { colIdx = 0; at = cols[0].widgets.length; weight = 0.22; }
  else if (id === "chat") { colIdx = Math.min(1, cols.length - 1); at = 0; weight = 0.65; }
  else if (id === "projects") { colIdx = cols.length - 1; at = 0; weight = 0.46; }
  else if (id === "stage") { colIdx = cols.length - 1; at = cols[colIdx].widgets.length; weight = 0.54; }
  else if (wideTool) { colIdx = cols.length - 1; at = 0; weight = 0.62; }
  cols[colIdx].widgets.splice(at, 0, { id, weight, collapsed: false });
  return normalizeBoard(board);
}

/** Puts a box at `target`: `{mode: "new-col", colIdx}` or `{mode: "above"/"below", colIdx, widgetIdx}`. Answers the new board. */
export function moveTo(board, id, target) {
  const src = find(board, id);
  if (!src || !target) return board;
  const cols = board.columns;
  if (target.mode === "new-col") {
    const [item] = src.col.widgets.splice(src.widgetIdx, 1);
    item.collapsed = false;
    item.weight = 1;
    let insertAt = target.colIdx;
    if (!src.col.widgets.length) {
      cols.splice(src.colIdx, 1);
      if (src.colIdx < insertAt) insertAt -= 1;
    }
    const width = Math.max(0.18, Math.min(0.32, 1 / (cols.length + 1)));
    for (const c of cols) c.width *= 1 - width;
    cols.splice(Math.max(0, Math.min(cols.length, insertAt)), 0, { width, widgets: [item] });
    return normalizeBoard(board);
  }
  const to = cols[target.colIdx];
  if (!to || (target.colIdx === src.colIdx && target.widgetIdx === src.widgetIdx)) return board;
  const [item] = src.col.widgets.splice(src.widgetIdx, 1);
  let at = target.widgetIdx;
  if (src.colIdx === target.colIdx && src.widgetIdx < at) at -= 1;
  if (target.mode === "below") at += 1;
  if (src.colIdx !== target.colIdx) {
    item.collapsed = false;
    item.weight = Math.max(0.25, 1 / (to.widgets.length + 1));
  }
  to.widgets.splice(Math.max(0, Math.min(to.widgets.length, at)), 0, item);
  if (!src.col.widgets.length) cols.splice(src.colIdx, 1);
  return normalizeBoard(board);
}

/** One step with the arrows in a box's heading. */
export function step(board, id, dir) {
  const at = find(board, id);
  if (!at) return board;
  const cols = board.columns;
  if (dir === "up" || dir === "down") {
    const to = at.widgetIdx + (dir === "up" ? -1 : 1);
    const list = at.col.widgets;
    if (list[to]) [list[at.widgetIdx], list[to]] = [list[to], list[at.widgetIdx]];
    return board;
  }
  const next = at.colIdx + (dir === "left" ? -1 : 1);
  if (!cols[next]) return at.col.widgets.length > 1 ? moveTo(board, id, { mode: "new-col", colIdx: dir === "left" ? 0 : cols.length }) : board;
  if (at.col.widgets.length === 1 && cols[next].widgets.length === 1) {
    [cols[at.colIdx], cols[next]] = [cols[next], cols[at.colIdx]];
    return board;
  }
  return moveTo(board, id, { mode: "below", colIdx: next, widgetIdx: cols[next].widgets.length - 1 });
}

export const popOut = (board, id) => {
  const at = find(board, id);
  return at && at.col.widgets.length > 1 ? moveTo(board, id, { mode: "new-col", colIdx: at.colIdx + 1 }) : board;
};

export function equalWidths(board) {
  for (const c of board.columns) c.width = 1 / board.columns.length;
  return board;
}

/** Gives one box's column just over half the width. */
export function widen(board, id) {
  const at = find(board, id);
  if (!at || board.columns.length < 2) return board;
  const rest = (1 - 0.54) / (board.columns.length - 1);
  board.columns.forEach((c, i) => { c.width = i === at.colIdx ? 0.54 : rest; });
  at.widget.collapsed = false;
  return board;
}
