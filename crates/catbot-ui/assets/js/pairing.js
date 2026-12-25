// The remote door's first page: a device without a key types its pairing code.
import { h } from "./dom.js";
import { post, setDeviceKey } from "./api.js";
import { openDialog, attempt } from "./dialogs.js";

let shown = false;
export function askPairing() {
  if (shown) return;
  shown = true;
  const code = h("input", { type: "text", required: true, autocomplete: "one-time-code", autofocus: true });
  const name = h("input", { type: "text", required: true, value: /Android|iPhone|iPad/.test(navigator.userAgent) ? "Phone" : "Other computer" });
  openDialog({ title: "Pair this device", onClose: () => { shown = false; }, body: [
    h("p", { class: "dialog-words" }, "On your home computer, open Catbot, press Remote, then Pairing Code. Type that code here."),
    h("form", { onsubmit: async (e) => {
      e.preventDefault();
      const r = await attempt(() => post("/rpc/v1/devices/pair", { code: code.value.trim(), name: name.value.trim() }), { button: e.submitter, failed: "Not paired" });
      if (r?.key) { setDeviceKey(r.key); location.reload(); }
    } }, h("label", null, h("span", null, "Pairing code"), code), h("label", null, h("span", null, "Name of this device"), name), h("div", { class: "modal-actions" }, h("button", { class: "btn btn-accent", type: "submit" }, "Pair"))),
  ] });
}
