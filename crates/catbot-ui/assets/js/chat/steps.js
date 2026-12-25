// A turn's steps: folded into one line, each opening to what went in and what came out.
import { h, reconcile, fill } from "../dom.js";
import { stepWords, describeRun } from "./step_words.js";

const show = (value) => (typeof value === "string" ? value : JSON.stringify(value, null, 2));
const empty = (args) => args === null || args === undefined || args === "" || (typeof args === "object" && !Object.keys(args).length);

function stepEl(step, old) {
  const words = stepWords(step.tool, step.summary, step.args);
  const running = step.state === "running";
  const mark = running ? "●" : step.ok === false ? "✕" : "✓";
  const part = (title, text) => [h("div", { class: "step-label" }, title), h("pre", { tabindex: "0" }, text)];
  return h("details", { class: `step ${running ? "running" : step.ok === false ? "failed" : ""}`, open: old?.open },
    h("summary", null,
      h("span", { class: "step-mark", "aria-label": running ? "Running" : step.ok === false ? "Failed" : "Done" }, mark),
      h("span", { class: "step-words" }, running ? words.now : words.done), h("span", { class: "mono" }, step.tool)),
    h("div", { class: "step-body" },
      empty(step.args) ? (step.summary ? part("What it was given", step.summary) : null) : part("What it was given", show(step.args)),
      running ? null : part("What came back", step.preview || "(nothing)")));
}

/** Shows `steps` in `box`, one fold for them all. `live` says what runs now. */
export function showSteps(box, steps, live) {
  box.hidden = !steps.length;
  if (!steps.length) return;
  let fold = box.firstElementChild;
  if (!fold) {
    fold = h("details", { class: "steps" }, h("summary"), h("div", { class: "steps-list" }));
    fill(box, fold);
  }
  const now = live && steps.findLast((s) => s.state === "running");
  const failed = steps.filter((s) => s.ok === false).length;
  const last = steps.length === 1 ? stepWords(steps[0].tool, steps[0].summary, steps[0].args).done : describeRun(steps.map((s) => s.tool));
  const line = (now ? stepWords(now.tool, now.summary, now.args).now : last) + (failed ? ` · ${failed} failed` : "");
  if (fold.firstChild.textContent !== line) fold.firstChild.textContent = line;
  reconcile(fold.lastChild, steps.map((s, n) => ({ ...s, n })), (s) => s.call_id || s.n, (s) => `${s.state}${s.ok}${s.preview?.length || 0}`, stepEl);
}

/** A saved message's steps in the same shape as a live turn's. */
export const savedSteps = (trace) => (trace || []).map((t) => ({ tool: t.tool, args: t.args, summary: t.summary || "", ok: t.ok, preview: t.output_preview ?? t.preview, state: "done" }));
