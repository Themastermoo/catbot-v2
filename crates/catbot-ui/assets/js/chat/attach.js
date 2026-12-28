// Files for the next message: chosen, dropped or pasted. Each shows how far it is, and can be taken off.
import { h, reconcile, icon } from "../dom.js";
import { upload } from "../api.js";

export function createTray({ onChange }) {
  let items = []; // { key, name, state: "sending" | "ready" | "failed", part, asset, problem, cancel }
  let n = 0;
  const box = h("div", { class: "tray", hidden: true, role: "list", "aria-label": "Files for this message" });
  const picker = h("input", { type: "file", multiple: true, hidden: true, "aria-label": "Choose files", onchange: () => { add([...picker.files]); picker.value = ""; } });

  const draw = () => {
    box.hidden = !items.length;
    reconcile(box, items, (i) => i.key, (i) => `${i.state}${i.problem || ""}`, (i) => h("div", { class: `tray-item ${i.state} ${i.thumb ? "has-thumb" : ""}`, role: "listitem" },
      i.thumb ? h("img", { class: "tray-thumb", src: i.thumb, alt: i.name }) : null,
      h("span", { class: "tray-name", title: i.name }, i.name),
      i.state === "sending" ? h("progress", { max: "1", value: i.part, "aria-label": `Sending ${i.name}` }) : null,
      i.state === "failed" ? h("span", { class: "problem", role: "alert" }, i.problem) : null,
      i.state === "failed" && i.file ? h("button", { class: "btn btn-sm", onclick: () => { remove(i); add([i.file]); } }, "Try again") : null,
      h("button", { class: "icon-btn", title: "Take off", "aria-label": `Take off ${i.name}`, onclick: () => remove(i) }, "✕")));
    onChange();
  };
  const revoke = (item) => { if (item.thumb) { try { URL.revokeObjectURL(item.thumb); } catch {} item.thumb = null; } };
  const remove = (item) => { item.cancel?.(); revoke(item); items = items.filter((i) => i !== item); draw(); };

  function add(files) {
    for (const file of files) {
      const name = file.name || (file.type.startsWith("image/") ? "Pasted picture.png" : "Pasted file");
      const thumb = file.type?.startsWith("image/") ? URL.createObjectURL(file) : null;
      const item = { key: ++n, name, state: "sending", part: 0, file, thumb };
      items.push(item);
      const sent = upload(file, name, (part) => {
        item.part = part;
        const bar = box.children[items.indexOf(item)]?.querySelector("progress");
        if (bar) bar.value = part;
      });
      item.cancel = sent.cancel;
      sent.promise.then((asset) => Object.assign(item, { state: "ready", asset, cancel: null }), (e) => Object.assign(item, { state: "failed", problem: e.missing ? "Files are not ready in this copy of Catbot yet." : e.message, cancel: null })).then(draw);
    }
    draw();
  }

  return {
    box, picker, add,
    button: h("button", { class: "icon-btn tool-btn", title: "Add files", "aria-label": "Add files", onclick: () => picker.click() }, icon("M21 11.5l-8.6 8.6a5.5 5.5 0 0 1-7.8-7.8l8.9-8.9a3.7 3.7 0 0 1 5.2 5.2l-8.9 8.9a1.8 1.8 0 0 1-2.6-2.6l8-8", 15)),
    get sending() { return items.some((i) => i.state === "sending"); },
    /** Files that arrived, as a message keeps them. */
    ready: () => items.filter((i) => i.state === "ready").map((i) => ({ asset_id: i.asset.asset_id, name: i.asset.filename || i.name, mime: i.asset.mime_type || "", bytes: i.asset.size_bytes || 0 })),
    clear() { for (const i of items) { i.cancel?.(); revoke(i); } items = []; draw(); },
    restore(files) { items = files.map((f) => ({ key: ++n, name: f.name, state: "ready", asset: { asset_id: f.asset_id, filename: f.name, mime_type: f.mime, size_bytes: f.bytes } })); draw(); },
  };
}

/** Files dropped anywhere on `zone` go to `add`. */
export function bindDrop(zone, add) {
  let depth = 0;
  const files = (e) => [...(e.dataTransfer?.types || [])].includes("Files");
  const mark = (on) => zone.classList.toggle("drop-files", on);
  zone.addEventListener("dragenter", (e) => { if (files(e)) { e.preventDefault(); depth++; mark(true); } });
  zone.addEventListener("dragover", (e) => { if (files(e)) { e.preventDefault(); e.dataTransfer.dropEffect = "copy"; } });
  zone.addEventListener("dragleave", (e) => { if (files(e) && --depth <= 0) { depth = 0; mark(false); } });
  zone.addEventListener("drop", (e) => {
    if (!files(e)) return;
    e.preventDefault();
    depth = 0;
    mark(false);
    add([...e.dataTransfer.files]);
  });
}
// A file dropped beside the box must not replace the page.
for (const what of ["dragover", "drop"]) window.addEventListener(what, (e) => { if ([...(e.dataTransfer?.types || [])].includes("Files")) e.preventDefault(); });
