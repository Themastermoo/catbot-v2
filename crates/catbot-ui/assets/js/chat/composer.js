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
    const stampName = (file) => {
      const n = (file.name || "").trim();
      const generic = !n || /^image\.(png|jpe?g|webp)$/i.test(n) || /^pasted/i.test(n);
      if (!generic) return file;
      const ext = (file.type.split("/")[1] || "png").replace("jpeg", "jpg").replace(/[^a-z0-9]/gi, "") || "png";
      const d = new Date();
      const pad = (v) => String(v).padStart(2, "0");
      const name = `screenshot-${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}-${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}.${ext}`;
      try { return new File([file], name, { type: file.type || "image/png" }); } catch { return file; }
    };

    const clipboardFiles = (cd) => {
      const out = [];
      const seen = new Set();
      const push = (f) => {
        if (!f) return;
        const key = `${f.type}:${f.size}:${f.name}`;
        if (seen.has(key)) return;
        seen.add(key);
        out.push(stampName(f));
      };
      for (const f of cd?.files || []) push(f);
      for (const item of cd?.items || []) {
        if (item.kind === "file") push(item.getAsFile?.());
      }
      return out;
    };

    const requestNativeImagePaste = () => {
      try { window.ipc?.postMessage?.("win:paste-image"); } catch { /* web */ }
    };

    let sawPasteAt = 0;
    const handlePaste = (e) => {
      sawPasteAt = performance.now();
      const got = clipboardFiles(e.clipboardData);
      if (got.length) {
        e.preventDefault();
        tray.add(got);
        box.focus();
        return;
      }
      // On Linux Wayland + WebKitGTK, image-only clipboard entries often arrive empty on `paste`.
      const hasText = Boolean(e.clipboardData?.getData?.("text/plain"));
      if (!hasText && window.ipc?.postMessage) {
        requestNativeImagePaste();
      }
    };

    box.addEventListener("paste", handlePaste);
    box.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "v" && window.ipc?.postMessage) {
        const pressedAt = performance.now();
        // If WebKitGTK suppresses the `paste` event completely for an image-only clipboard, ask GTK directly.
        setTimeout(() => {
          if (sawPasteAt < pressedAt) requestNativeImagePaste();
        }, 35);
      }
    });

    // Also allow Ctrl+V anywhere while this chat pane is visible and no other input/textarea has focus.
    document.addEventListener("paste", (e) => {
      if (e.target === box || !form.offsetParent) return;
      if (e.target?.closest?.("input,textarea,[contenteditable='true'],[contenteditable='']")) return;
      handlePaste(e);
    });
    document.addEventListener("keydown", (e) => {
      if (e.target === box || !form.offsetParent) return;
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.key.toLowerCase() !== "v") return;
      if (e.target?.closest?.("input,textarea,[contenteditable='true'],[contenteditable='']")) return;
      if (!window.ipc?.postMessage) return;
      const pressedAt = performance.now();
      setTimeout(() => {
        if (sawPasteAt < pressedAt) requestNativeImagePaste();
      }, 35);
    });

    document.addEventListener("catbot:clipboard-image", (e) => {
      if (!form.offsetParent) return;
      const { base64, mime = "image/png", name = "screenshot.png" } = e.detail || {};
      if (!base64) return;
      try {
        const bin = atob(base64);
        const bytes = new Uint8Array(bin.length);
        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        const file = new File([bytes], name, { type: mime });
        tray.add([file]);
        box.focus();
      } catch (err) {
        toast(`Could not paste screenshot: ${err.message}`, "error");
      }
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
