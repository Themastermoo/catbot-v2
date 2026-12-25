// How full a chat is for its AI, and making it shorter.
import { h, fill } from "../dom.js";
import { on } from "../events.js";
import { get, post, id } from "../api.js";
import { openDialog, attempt, showLoaded, toast } from "../dialogs.js";
import { tokens } from "../words.js";

const partList = (parts) => (Array.isArray(parts) ? parts.map((p) => [p.name || p.label, p.tokens ?? p.used_tokens]) : Object.entries(parts || {})).filter(([, n]) => Number.isFinite(n));

export function createGauge({ threadId, onCompacted }) {
  const ring = h("span", { class: "gauge-ring" });
  const words = h("span");
  const button = h("button", { class: "btn btn-sm gauge", title: "How full this chat is", hidden: true, onclick: () => openContext(threadId(), onCompacted) }, ring, words);
  return {
    button,
    async refresh() {
      const want = threadId();
      if (!want) { button.hidden = true; return; }
      try {
        const c = await get(`/rpc/v1/threads/${id(want)}/context`);
        if (want !== threadId()) return;
        const p = Math.round(c.percent ?? 0);
        button.hidden = !c.limit_tokens;
        words.textContent = `${p}%`;
        button.setAttribute("aria-label", `This chat is ${p} percent full`);
        ring.style.setProperty("--part", `${Math.min(100, p)}%`);
        button.classList.toggle("full", p >= 80);
      } catch { button.hidden = true; }
    },
  };
}

/** The `/context` card; `compact` starts `/compact` at once. */
export function openContext(threadId, onCompacted, compact = false) {
  if (!threadId) return;
  const body = h("div", { class: "dialog-body" });
  const shorten = h("button", { class: "btn btn-accent", onclick: () => run() }, "Shorten this chat");
  const run = async () => {
    shorten.disabled = true;
    shorten.textContent = "Writing the summary…";
    if (!(await attempt(() => post(`/rpc/v1/threads/${id(threadId)}/compact`), { failed: "Could not shorten this chat" }))) rest();
  };
  const rest = () => { shorten.disabled = false; shorten.textContent = "Shorten this chat"; };
  // An AI writes the summary, so its end comes over the feed.
  const stop = on("thread.compacted", (e) => {
    if (e.thread_id !== threadId) return;
    rest();
    draw();
    onCompacted?.();
    toast(e.ok ? "The older part is now a summary." : `Could not shorten this chat: ${e.error}`, e.ok ? "info" : "error");
  });
  const draw = () => showLoaded(body, "The chat meter", async () => {
    const c = await get(`/rpc/v1/threads/${id(threadId)}/context`);
    return [
      h("div", { class: "card-row" }, h("strong", null, `${c.estimated ? "About " : ""}${tokens(c.used_tokens)}${c.limit_tokens ? ` of ${tokens(c.limit_tokens)}` : ""} tokens`), c.percent == null ? null : h("span", { class: "mono" }, `${Math.round(c.percent)}%`)),
      c.percent == null ? null : bar(c.percent),
      ...partList(c.parts).map(([name, n]) => h("div", { class: "card-row mono" }, h("span", null, String(name).replace(/_/g, " ")), h("span", null, tokens(n)))),
      h("p", { class: "mono" }, "Shorten makes a summary of the older messages for the AI. You still see them all."),
    ];
  });
  openDialog({ title: "How full this chat is", body: [body], actions: [shorten], onClose: stop });
  draw();
  if (compact) run();
}

export function bar(percent) {
  const p = Math.max(0, Math.min(100, Math.round(percent || 0)));
  return h("div", { class: `vram-bar ${p >= 90 ? "over" : ""}`, role: "meter", "aria-valuenow": p, "aria-valuemin": 0, "aria-valuemax": 100 }, h("div", { class: "vram-fill", style: `width:${Math.max(2, p)}%` }));
}
