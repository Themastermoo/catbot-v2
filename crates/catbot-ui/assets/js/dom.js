// Builds the page out of elements. Words always go in as text nodes, so nothing a bot, a file or a
// web page says can become HTML. Only mascots.js parses markup, and only its own drawings.

const PROPS = new Set(["value", "checked", "disabled", "selected", "hidden", "open", "readOnly", "multiple", "indeterminate"]);

/** `h("button", { class: "btn", onclick }, "Send")`. `null`, `false` and `undefined` children are skipped. */
export function h(tag, props, ...children) {
  const el = document.createElement(tag);
  if (tag === "button") el.type = "button";
  for (const [key, value] of Object.entries(props || {})) set(el, key, value);
  append(el, children);
  // An option can only be chosen once it is there.
  if (tag === "select" && props && props.value !== undefined) el.value = props.value ?? "";
  return el;
}

function set(el, key, value) {
  if (value === null || value === undefined) return;
  if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
  else if (key === "style") el.style.cssText = value; // Allowed by the page's policy; a style attribute is not.
  else if (key === "class") el.className = value;
  else if (key === "data") for (const [k, v] of Object.entries(value)) { if (v !== null && v !== undefined && v !== false) el.dataset[k] = v === true ? "" : v; }
  else if (key === "ref") value(el);
  else if (PROPS.has(key)) el[key] = value;
  else if (value !== false) el.setAttribute(key, value === true ? "" : value);
}

function append(el, children) {
  for (const child of children) {
    if (child === null || child === undefined || child === false || child === true) continue;
    if (Array.isArray(child)) append(el, child);
    else el.append(child instanceof Node ? child : String(child));
  }
}

/** Puts `children` in place of what `el` holds. */
export function fill(el, ...children) {
  el.replaceChildren();
  append(el, children);
  return el;
}

const SVG = "http://www.w3.org/2000/svg";
/** One path as a small icon, or several. */
export function icon(paths, size = 14, extra = {}) {
  const svg = document.createElementNS(SVG, "svg");
  const attrs = { viewBox: "0 0 24 24", width: size, height: size, fill: "none", stroke: "currentColor", "stroke-width": 2, "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true", ...extra };
  for (const [k, v] of Object.entries(attrs)) svg.setAttribute(k, v);
  for (const d of [].concat(paths)) {
    const p = document.createElementNS(SVG, "path");
    p.setAttribute("d", d);
    svg.append(p);
  }
  return svg;
}

/**
 * Makes `box` show `items` in order, and touches only what changed: an item whose `key` and `sig`
 * are the same keeps its element, with its focus, scroll and open folds.
 */
export function reconcile(box, items, key, sig, make) {
  const old = new Map();
  for (const el of [...box.children]) if (el.__key !== undefined) old.set(el.__key, el); else el.remove();
  let at = box.firstElementChild;
  for (const item of items) {
    const k = key(item);
    const s = sig(item);
    let el = old.get(k);
    old.delete(k);
    if (!el || el.__sig !== s) {
      const fresh = make(item, el);
      fresh.__key = k;
      fresh.__sig = s;
      if (el && el !== fresh) {
        if (at === el) at = fresh;
        el.replaceWith(fresh);
      }
      el = fresh;
    }
    if (el === at) at = at.nextElementSibling;
    else box.insertBefore(el, at);
  }
  for (const el of old.values()) el.remove();
}

/** Calls `fn` once, soon, however often it is asked. A timer, because a hidden window draws no frames. */
export function soon(fn, wait = 0) {
  let timer = 0;
  return () => {
    if (!timer) timer = setTimeout(() => { timer = 0; fn(); }, wait);
  };
}

export const options = (list, chosen) => list.map(([value, label]) => h("option", { value, selected: value === (chosen ?? "") }, label));

/** Marks a label and its box as one row of a form. */
export const field = (label, control, hint) =>
  h("label", { class: "field" }, h("span", null, label), control, hint ? h("small", null, hint) : null);
