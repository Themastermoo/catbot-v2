// How a bot looks: a drawn mascot and its colour, or the person's own picture, framed with a zoom
// slider and by dragging.
import { h, fill } from "../dom.js";
import { upload, assetUrl } from "../api.js";
import { botMark, MASCOT_MARKS, IDENTITY_COLORS } from "../mascots.js";
import { openDialog, toast } from "../dialogs.js";

const SIDE = 256;

/** Frames a chosen picture. Answers the framed picture as a PNG, or null. */
function frame(file) {
  return new Promise((answer) => {
    const url = URL.createObjectURL(file);
    const img = new Image();
    let result = null;
    let zoom = 1;
    let x = 0;
    let y = 0;
    const canvas = h("canvas", { class: "framer", width: SIDE, height: SIDE, tabindex: "0", role: "img", "aria-label": "The picture's frame. Drag it, or use the arrow keys." });
    const draw = () => {
      const scale = Math.max(SIDE / img.width, SIDE / img.height) * zoom;
      const w = img.width * scale;
      const t = img.height * scale;
      x = Math.min(0, Math.max(SIDE - w, x));
      y = Math.min(0, Math.max(SIDE - t, y));
      const c = canvas.getContext("2d");
      c.clearRect(0, 0, SIDE, SIDE);
      c.drawImage(img, x, y, w, t);
    };
    const move = (dx, dy) => { x += dx; y += dy; draw(); };
    canvas.addEventListener("pointerdown", (e) => {
      canvas.setPointerCapture(e.pointerId);
      canvas.onpointermove = (m) => move(m.movementX * (SIDE / canvas.clientWidth), m.movementY * (SIDE / canvas.clientHeight));
      canvas.onpointerup = canvas.onpointercancel = () => { canvas.onpointermove = null; };
    });
    canvas.addEventListener("keydown", (e) => { const d = { ArrowLeft: [-8, 0], ArrowRight: [8, 0], ArrowUp: [0, -8], ArrowDown: [0, 8] }[e.key]; if (d) { e.preventDefault(); move(...d); } });
    const slider = h("input", { type: "range", min: "1", max: "4", step: "0.05", value: "1", "aria-label": "Zoom", oninput: () => {
      const next = Number(slider.value);
      // Zoom about the middle of the frame.
      x = SIDE / 2 - ((SIDE / 2 - x) * next) / zoom;
      y = SIDE / 2 - ((SIDE / 2 - y) * next) / zoom;
      zoom = next;
      draw();
    } });
    const d = openDialog({
      title: "Frame the picture", width: 340, body: [canvas, h("label", null, h("span", null, "Zoom"), slider)], onClose: () => { URL.revokeObjectURL(url); answer(result); },
      actions: [h("button", { class: "btn", onclick: () => d.close() }, "Cancel"), h("button", { class: "btn btn-accent", onclick: () => canvas.toBlob((blob) => { result = blob; d.close(); }, "image/png") }, "Use it")],
    });
    img.onload = () => { x = (SIDE - Math.max(SIDE / img.width, SIDE / img.height) * img.width) / 2; y = (SIDE - Math.max(SIDE / img.width, SIDE / img.height) * img.height) / 2; draw(); };
    img.onerror = () => { toast("That file is not a picture Catbot can read.", "error"); d.close(); };
    img.src = url;
  });
}

/** The pickers. `look` is `{ mark, color, picture }` and changes as the person picks. */
export function lookPickers(bot, look) {
  const marks = h("div", { class: "mascot-picker-grid", role: "group", "aria-label": "Mascot" });
  const colors = h("div", { class: "color-swatch-row", role: "group", "aria-label": "Colour" });
  const own = h("div", { class: "chat-banner-row" });
  const pick = h("input", { type: "file", accept: "image/*", hidden: true, onchange: async () => {
    const file = pick.files[0];
    pick.value = "";
    const framed = file && await frame(file);
    if (!framed) return;
    try {
      const asset = await upload(framed, `${bot.bot_id || "bot"}-picture.png`).promise;
      look.picture = asset.asset_id;
      draw();
    } catch (e) { toast(`The picture was not kept: ${e.message}`, "error"); }
  } });
  const draw = () => {
    const as = (extra) => ({ ...bot, picture: null, ...look, ...extra });
    fill(marks, MASCOT_MARKS.map(([key, label]) => h("button", { class: `mascot-tile ${!look.picture && key === look.mark ? "selected" : ""}`, "aria-pressed": String(!look.picture && key === look.mark), onclick: () => { look.mark = key; look.picture = null; draw(); } }, botMark(as({ mark: key, picture: null, bot_id: `${bot.bot_id}-${key}` }), 28), h("span", null, label))));
    fill(colors, Object.entries(IDENTITY_COLORS).map(([name, hex]) => h("button", { class: `color-swatch ${look.color === name ? "selected" : ""}`, style: `background:${hex}`, title: name, "aria-label": name, "aria-pressed": String(look.color === name), onclick: () => { look.color = name; draw(); } })));
    fill(own, look.picture ? botMark(as({}), 56) : null, h("button", { class: "btn btn-sm", onclick: () => pick.click() }, look.picture ? "Another picture..." : "Your own picture..."),
      look.picture ? h("button", { class: "btn btn-sm", onclick: async () => { const framed = await frame(await (await fetch(await assetUrl(look.picture))).blob()); if (framed) { look.picture = (await upload(framed, "picture.png").promise).asset_id; draw(); } } }, "Zoom and move") : null,
      look.picture ? h("button", { class: "btn btn-sm", onclick: () => { look.picture = null; draw(); } }, "Back to the mascot") : null, pick);
  };
  draw();
  return h("div", { class: "stack" }, h("span", { class: "field-label" }, "Mascot"), marks, own, h("span", { class: "field-label" }, "Colour"), colors);
}
