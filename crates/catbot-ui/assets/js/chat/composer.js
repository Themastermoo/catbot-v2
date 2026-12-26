// The message box. It is made once and never drawn again, so it keeps its words, its cursor and its
// focus whatever else happens on the board.
import { h, icon } from "../dom.js";
import { createTray, bindDrop } from "./attach.js";
import { createSuggest } from "./suggest.js";
import { createMic } from "./mic.js";
import { draftOf, saveDraft } from "./drafts.js";
import { toast } from "../dialogs.js";

/**
 * `send(text, files)` answers a promise; when it fails, the words come back into the box.
 * `sources(kind)` gives suggestions. `extras` are more buttons. `files: false` leaves files out.
 */
export function createComposer({ label, send, stop, sources, extras = [], files = true, dropZone }) {
  let threadId = null;
  let busy = false;
  const box = h("textarea", { rows: "1", "aria-label": label, autocomplete: "off", spellcheck: "true" });
  const suggest = createSuggest(box, sources);
  const tray = files ? createTray({ onChange: changed }) : null;
  const mic = createMic({ onWords: (words) => insert(words) });
  const sendButton = h("button", { class: "btn btn-accent", type: "submit" }, "Send");
  const stopButton = h("button", { class: "btn btn-danger", hidden: true, onclick: () => stop?.() }, "■ Stop");
  const form = h("form", { class: "composer", onsubmit: (e) => { e.preventDefault(); submit(); } },
    tray?.box, suggest.list,
    h("div", { class: "composer-row" },
      h("div", { class: "composer-box" }, box, h("div", { class: "composer-tools" }, tray?.button, tray?.picker, mic.button, extras)),
      sendButton, stopButton));

  function grow() {
    box.style.height = "auto";
    // Hidden, it has no height to read: it then keeps its one line.
    if (box.scrollHeight) box.style.height = `${Math.min(box.scrollHeight + 2, 180)}px`;
  }
  function changed() {
    grow();
    const something = box.value.trim() || tray?.ready().length;
    // While the bot works, an empty box offers Stop; words can still be sent, and wait their turn.
    stopButton.hidden = !busy;
    sendButton.hidden = busy && !something;
    if (threadId) saveDraft(threadId, box.value, tray?.ready() || []);
  }
  function put(text, end = true) {
    box.value = text;
    if (end) box.setSelectionRange(text.length, text.length);
    changed();
  }
  function insert(words) {
    const at = box.selectionStart ?? box.value.length;
    const before = box.value.slice(0, at);
    box.setRangeText((before && !/\s$/.test(before) ? " " : "") + words, at, box.selectionEnd ?? at, "end");
    changed();
    box.focus();
  }
  async function submit() {
    const text = box.value.trim();
    const kept = tray?.ready() || [];
    if (!text && !kept.length) return;
    if (tray?.sending) return void toast("Wait a moment: a file is still on its way.");
    const from = threadId;
    put("");
    tray?.clear();
    suggest.hide();
    try {
      await send(text, kept);
    } catch (e) {
      toast(`Not sent: ${e.message}`, "error");
      // Give the words back, ahead of anything typed since, in the chat they came from.
      if (from === threadId) {
        put(box.value.trim() ? `${text}\n${box.value}` : text);
        if (kept.length) tray.restore([...kept, ...tray.ready()]);
      } else if (from) saveDraft(from, text, kept);
    }
  }

  box.addEventListener("input", changed);
  box.addEventListener("keydown", (e) => {
    if (suggest.key(e)) return;
    // Enter while an input method writes a word finishes that word.
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing && e.keyCode !== 229) { e.preventDefault(); submit(); }
  });
  if (tray) {
    box.addEventListener("paste", (e) => {
      const got = [...(e.clipboardData?.files || [])];
      if (!got.length) return;
      e.preventDefault();
      tray.add(got);
    });
    if (dropZone) bindDrop(dropZone, (got) => { tray.add(got); box.focus(); });
  }

  return {
    form, box, insert,
    get text() { return box.value; },
    clear: () => put(""),
    focus: () => box.focus(),
    /** Puts words at the front, as after a failed send or a taken-back message. */
    giveBack: (words) => { put(box.value.trim() ? `${words}\n${box.value}` : words); box.focus(); },
    setBusy(on) { if (on !== busy) { busy = on; changed(); } },
    setPlaceholder(words) { box.placeholder = words; },
    /** Swaps to another chat's draft. */
    open(next, serverDraft) {
      if (next === threadId) return;
      if (threadId) saveDraft(threadId, box.value, tray?.ready() || []);
      const was = threadId;
      const words = box.value;
      threadId = null; // so filling the box saves nothing
      const draft = next ? draftOf(next, serverDraft) : { text: "", files: [] };
      // Words typed before the first chat had loaded belong to it.
      put(!was && words && next ? words : draft.text);
      tray?.restore(draft.files || []);
      threadId = next;
      changed();
    },
  };
}

export const toolButton = (paths, title, onclick) => h("button", { class: "icon-btn tool-btn", title, "aria-label": title, onclick }, icon(paths, 15));
