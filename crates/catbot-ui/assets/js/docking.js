// The pointer's part of the board: dragging a box by its heading, and the bars between boxes.
// Plain pointer events, because WebKitGTK's own drag and drop stops over an iframe.

const MARKS = ["drop-above", "drop-below", "drop-col-left", "drop-col-right"];
const ghost = () => document.getElementById("drag-ghost");
const hud = () => document.getElementById("resize-hud");

function clearMarks() {
  for (const el of document.querySelectorAll(MARKS.map((m) => `.${m}`).join(","))) el.classList.remove(...MARKS);
}

/** Follows the pointer until it lets go. `up(true)` when the system took the pointer away. */
function follow(move, up) {
  const end = (e) => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", end);
    window.removeEventListener("pointercancel", end);
    up(e.type === "pointercancel");
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", end);
  window.addEventListener("pointercancel", end);
}

function targetAt(x, y, name) {
  const cols = [...document.querySelectorAll(".board-col")];
  if (!cols.length) return null;
  const newCol = (colIdx, el, cls, label) => ({ mode: "new-col", colIdx, el, cls, label });
  if (x <= cols[0].getBoundingClientRect().left + 18) return newCol(0, cols[0], "drop-col-left", "New column (left)");
  if (x >= cols.at(-1).getBoundingClientRect().right - 18) return newCol(cols.length, cols.at(-1), "drop-col-right", "New column (right)");
  for (const [ci, col] of cols.entries()) {
    const r = col.getBoundingClientRect();
    if (x < r.left - 8 || x > r.right + 8) continue;
    const edge = Math.min(34, r.width * 0.16);
    if (x - r.left < edge) return newCol(ci, col, "drop-col-left", "New column here");
    if (r.right - x < edge) return newCol(ci + 1, col, "drop-col-right", "New column here");
    const boxes = [...col.querySelectorAll(".widget-box")];
    for (const [wi, box] of boxes.entries()) {
      const b = box.getBoundingClientRect();
      if (y < b.top - 10 || y > b.bottom + 10) continue;
      const above = y < b.top + b.height / 2;
      return { mode: above ? "above" : "below", colIdx: ci, widgetIdx: wi, el: box, cls: above ? "drop-above" : "drop-below", label: `${above ? "Above" : "Below"} ${name(box.dataset.widget)}` };
    }
    if (boxes.length) return { mode: "below", colIdx: ci, widgetIdx: boxes.length - 1, el: boxes.at(-1), cls: "drop-below", label: "Bottom of column" };
  }
  return null;
}

export function bindDocking(head, id, { title, name, drop, click }) {
  head.addEventListener("pointerdown", (ev) => {
    if (ev.button !== 0 || ev.target.closest("button,select,input,a") || document.querySelector(".one-box")) return;
    ev.preventDefault();
    getSelection()?.removeAllRanges();
    const box = head.parentElement;
    let dragging = false;
    let target = null;
    follow((m) => {
      if (!dragging && Math.hypot(m.clientX - ev.clientX, m.clientY - ev.clientY) < 6) return;
      if (!dragging) {
        dragging = true;
        document.body.classList.add("is-dragging");
        box.classList.add("dragging-source");
        ghost().classList.remove("hidden");
      }
      clearMarks();
      target = targetAt(m.clientX, m.clientY, name);
      target?.el.classList.add(target.cls);
      ghost().style.left = `${m.clientX + 14}px`;
      ghost().style.top = `${m.clientY + 14}px`;
      ghost().textContent = title(id) + (target ? ` → ${target.label}` : "");
    }, (cancelled) => {
      if (!dragging) return cancelled ? undefined : click(id);
      document.body.classList.remove("is-dragging");
      box.classList.remove("dragging-source");
      ghost().classList.add("hidden");
      clearMarks();
      if (target && !cancelled) drop(id, target);
    });
  });
}

function bindBar(bar, bodyClass, words, start) {
  bar.addEventListener("pointerdown", (ev) => {
    if (ev.button !== 0) return;
    ev.preventDefault();
    const move = start(ev);
    bar.classList.add("active");
    document.body.classList.add(bodyClass);
    const tell = () => { hud().textContent = words(); hud().classList.remove("hidden"); };
    tell();
    follow((m) => { move(m); tell(); }, () => {
      bar.classList.remove("active");
      document.body.classList.remove(bodyClass);
      hud().classList.add("hidden");
      bar.__done();
    });
  });
  return bar;
}

/** Shares `total` between two neighbours, neither under `least`. */
function share(a, b, by, least) {
  const total = a + b;
  const first = Math.max(least, Math.min(total - least, a + by));
  return [first, total - first];
}

/** The bar between two columns. */
export function bindColumnBar(bar, board, left, size, save, equal) {
  bar.__done = save;
  bar.addEventListener("dblclick", equal);
  return bindBar(bar, "is-resizing", () => `Column widths: ${board().columns.map((c) => `${Math.round(c.width * 100)}%`).join("  |  ")}`, (ev) => {
    const cols = board().columns;
    const [a, b] = [cols[left].width, cols[left + 1].width];
    const width = bar.parentElement.clientWidth || 1200;
    return (m) => {
      [cols[left].width, cols[left + 1].width] = share(a, b, (m.clientX - ev.clientX) / width, 0.12);
      size();
    };
  });
}

/** The bar between two boxes of one column. */
export function bindRowBar(bar, column, top, size, save) {
  bar.__done = save;
  return bindBar(bar, "is-resizing-row", () => "Changing the boxes' heights…", (ev) => {
    const list = column().widgets;
    const sum = list.filter((w) => !w.collapsed).reduce((n, w) => n + w.weight, 0) || 1;
    const [a, b] = [list[top].weight, list[top + 1].weight];
    const height = bar.parentElement.clientHeight || 600;
    return (m) => {
      [list[top].weight, list[top + 1].weight] = share(a, b, ((m.clientY - ev.clientY) / height) * sum, 0.1 * sum);
      size();
    };
  });
}
