// Lightweight glass hover tooltips across Catbot V2.
// Automatically enhances any element with `data-tip` or native `title`, suppressing slow
// OS/WebKitGTK tooltips and clamping neatly inside the viewport.
import { h, fill } from "./dom.js";

const INITIAL_DELAY_MS = 380;
const WARM_DELAY_MS = 90;
const WARM_WINDOW_MS = 420;

let tipEl = null;
let target = null;
let timer = null;
let lastHideAt = 0;

function ensureEl() {
  if (!tipEl) {
    tipEl = h("div", { class: "catbot-tip", role: "tooltip", "aria-hidden": "true" });
    document.body.append(tipEl);
  }
  return tipEl;
}

function readTip(el) {
  if (!el) return null;
  // Promote native `title` once so the browser doesn't double-render a slow yellow/grey box.
  const native = el.getAttribute("title");
  if (native && native.trim()) {
    if (!el.dataset.tip) el.dataset.tip = native.trim();
    el.removeAttribute("title");
  }
  const text = (el.dataset.tip || "").trim();
  const title = (el.dataset.tipTitle || "").trim();
  const key = (el.dataset.tipKey || "").trim();
  if (!text && !title) return null;
  return { title, text, key };
}

function findTipHost(node) {
  let cur = node instanceof Element ? node : node?.parentElement;
  while (cur && cur !== document.body) {
    if (cur.hasAttribute("data-tip") || cur.hasAttribute("data-tip-title") || cur.hasAttribute("title")) {
      return cur;
    }
    cur = cur.parentElement;
  }
  return null;
}

function positionTip(el, anchor) {
  const pad = 8;
  const r = anchor.getBoundingClientRect();
  // Measure off-screen first
  el.style.left = "0px";
  el.style.top = "0px";
  const w = el.offsetWidth;
  const hh = el.offsetHeight;

  let left = r.left + r.width / 2 - w / 2;
  left = Math.max(pad, Math.min(window.innerWidth - w - pad, left));

  let top = r.bottom + 7;
  let above = false;
  if (top + hh + pad > window.innerHeight && r.top - hh - 7 >= pad) {
    top = r.top - hh - 7;
    above = true;
  }
  el.classList.toggle("above", above);
  el.style.left = `${Math.round(left)}px`;
  el.style.top = `${Math.round(top)}px`;
}

function showFor(el) {
  if (!el || !el.isConnected) return hide();
  const info = readTip(el);
  if (!info) return hide();
  const box = ensureEl();
  fill(box,
    info.title || info.key
      ? h("div", { class: "catbot-tip-head" },
        info.title ? h("strong", null, info.title) : null,
        info.key ? h("kbd", { class: "catbot-tip-key" }, info.key) : null)
      : null,
    info.text ? h("div", { class: "catbot-tip-body" }, info.text) : null);
  box.setAttribute("aria-hidden", "false");
  box.classList.add("visible");
  positionTip(box, el);
}

export function hideTooltips() {
  hide();
}

function hide() {
  if (timer) {
    clearTimeout(timer);
    timer = null;
  }
  if (tipEl && tipEl.classList.contains("visible")) {
    tipEl.classList.remove("visible");
    tipEl.setAttribute("aria-hidden", "true");
    lastHideAt = performance.now();
  }
  target = null;
}

export function startTooltips() {
  // Skip on coarse-pointer (phone/touch) devices so taps never leave floating tooltips behind.
  if (window.matchMedia?.("(pointer: coarse)").matches) return;

  document.addEventListener("pointerover", (e) => {
    if (e.pointerType && e.pointerType !== "mouse" && e.pointerType !== "pen") return;
    if (document.body.classList.contains("is-dragging") || document.body.classList.contains("is-resizing")) return;
    const host = findTipHost(e.target);
    if (!host) {
      if (target) hide();
      return;
    }
    if (host === target) return;
    // Immediately strip native title before browser timer can queue it
    readTip(host);
    target = host;
    if (timer) clearTimeout(timer);
    const warm = (tipEl && tipEl.classList.contains("visible")) || (performance.now() - lastHideAt < WARM_WINDOW_MS);
    timer = setTimeout(() => {
      timer = null;
      if (target === host) showFor(host);
    }, warm ? WARM_DELAY_MS : INITIAL_DELAY_MS);
  }, true);

  document.addEventListener("pointerout", (e) => {
    if (!target) return;
    if (e.relatedTarget && target.contains(e.relatedTarget)) return;
    const next = findTipHost(e.relatedTarget);
    if (next && next === target) return;
    hide();
  }, true);

  document.addEventListener("pointerdown", hide, true);
  document.addEventListener("keydown", hide, true);
  window.addEventListener("scroll", hide, true);
  window.addEventListener("blur", hide);
}
