// Where each box stands: columns of stacked boxes, with their widths and heights. Numbers only;
// board.js draws it.

export function defaultBoard() {
  return {
    columns: [
      {
        width: 0.27,
        widgets: [
          { id: "chief", weight: 0.16, collapsed: false },
          { id: "bots", weight: 0.48, collapsed: false },
          { id: "projects", weight: 0.36, collapsed: false },
          { id: "gpus", weight: 0.16, collapsed: true },
          { id: "inbox", weight: 0.14, collapsed: true },
        ],
      },
      { width: 0.39, widgets: [{ id: "chat", weight: 1, collapsed: false }] },
      { width: 0.34, widgets: [{ id: "stage", weight: 1, collapsed: false }] },
    ],
  };
}
const ALL = defaultBoard().columns.flatMap((c) => c.widgets.map((w) => w.id));

/** A saved board made whole: no unknown or doubled boxes, none left out, widths that add up to 1. */
export function normalizeBoard(raw) {
  const seen = new Set();
  const cols = [];
  for (const c of Array.isArray(raw?.columns) ? raw.columns : []) {
    const widgets = [];
    for (const w of Array.isArray(c?.widgets) ? c.widgets : []) {
      const id = typeof w === "string" ? w : w?.id;
      if (!ALL.includes(id) || seen.has(id)) continue;
      seen.add(id);
      widgets.push({ id, weight: Math.max(0.08, Number(w.weight) || 0.3), collapsed: Boolean(w.collapsed) });
    }
    if (widgets.length) cols.push({ width: Math.max(0.12, Number(c.width) || 0.25), widgets });
  }
  if (!cols.length) return defaultBoard();
  for (const id of ALL) if (!seen.has(id)) cols[0].widgets.push({ id, weight: 0.22, collapsed: id === "inbox" || id === "gpus" });
  const sum = cols.reduce((n, c) => n + c.width, 0);
  for (const c of cols) c.width /= sum;
  return { columns: cols };
}

export function find(board, id) {
  for (let colIdx = 0; colIdx < board.columns.length; colIdx++) {
    const col = board.columns[colIdx];
    const widgetIdx = col.widgets.findIndex((w) => w.id === id);
    if (widgetIdx !== -1) return { colIdx, widgetIdx, col, widget: col.widgets[widgetIdx] };
  }
  return null;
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
