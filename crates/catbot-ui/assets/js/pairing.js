// The remote door's pairing & server connection switcher (Phone & Work PC).
import { h } from "./dom.js";
import { post, setDeviceKey, hasDeviceKey } from "./api.js";
import { openDialog, attempt, toast } from "./dialogs.js";

let shown = false;

export function askPairing(prefillCode = "") {
  if (shown) return;
  shown = true;
  const fromUrl = new URLSearchParams(location.search).get("pair") || "";
  const code = h("input", {
    type: "text",
    required: true,
    autocomplete: "one-time-code",
    placeholder: "XXXX-XXXX",
    value: prefillCode || fromUrl,
    autofocus: true,
  });
  const guess = window.CatbotAndroid ? "Android Phone" : /Android|iPhone|iPad/.test(navigator.userAgent) ? "Phone" : "Work PC";
  const name = h("input", { type: "text", required: true, value: guess });
  openDialog({
    title: "Pair this device",
    onClose: () => { shown = false; },
    body: [
      h("p", { class: "dialog-words" }, "On your home computer, open Catbot V2, open the Remote card, and click + Pairing Code. Enter that code below."),
      h("form", {
        onsubmit: async (e) => {
          e.preventDefault();
          const r = await attempt(
            () => post("/rpc/v1/devices/pair", { code: code.value.trim().toUpperCase(), name: name.value.trim() }),
            { button: e.submitter, failed: "Not paired" },
          );
          if (r?.key) {
            setDeviceKey(r.key);
            const url = new URL(location.href);
            url.searchParams.delete("pair");
            location.replace(url.toString());
          }
        },
      },
      h("label", null, h("span", null, "Pairing code"), code),
      h("label", null, h("span", null, "Name of this device"), name),
      h("div", { class: "modal-actions" },
        window.CatbotAndroid ? h("button", { type: "button", class: "btn", onclick: () => window.CatbotAndroid.openServerPicker() }, "Change Server URL") : null,
        h("button", { class: "btn btn-accent", type: "submit" }, "Pair"))),
    ],
  });
}

/** Switch between Home PC and a Remote Door URL (Work PC or Android companion). */
export function openConnectionDialog() {
  if (window.CatbotAndroid?.openServerPicker) {
    window.CatbotAndroid.openServerPicker();
    return;
  }
  const current = location.origin;
  const target = h("input", { type: "url", required: true, value: current, placeholder: "https://your-pc.tailnet.ts.net or http://127.0.0.1:8798" });
  const close = openDialog({
    title: "Switch Catbot Server (Home / Work PC)",
    body: [
      h("p", { class: "dialog-words" }, `Connected to ${current}${hasDeviceKey() ? " (paired device key active)" : " (home door)"}.`),
      h("form", {
        onsubmit: (e) => {
          e.preventDefault();
          const raw = target.value.trim().replace(/\/+$/, "");
          if (!/^https?:\/\//i.test(raw)) {
            toast("Enter a full http:// or https:// address.", "error");
            return;
          }
          location.href = raw;
        },
      },
      h("label", null, h("span", null, "Catbot address"), target),
      h("div", { class: "modal-actions" },
        hasDeviceKey() ? h("button", {
          type: "button",
          class: "btn btn-danger",
          onclick: () => { setDeviceKey(""); close(); location.reload(); },
        }, "Forget device key") : null,
        h("button", { type: "button", class: "btn", onclick: () => { close(); askPairing(); } }, "Enter pairing code"),
        h("button", { type: "submit", class: "btn btn-accent" }, "Connect"))),
    ],
  });
}
