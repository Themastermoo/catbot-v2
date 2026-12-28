// Looking at a file from the Asset Bus. Pages and drawings that can hold scripts show as text here;
// they never open as pages at Catbot's own address.
import { h, fill } from "./dom.js";
import { assetUrl, assetText } from "./api.js";
import { state } from "./store.js";
import { openDialog } from "./dialogs.js";

const PLAIN_PICTURE = /^image\/(?:png|jpeg|gif|webp|avif|bmp)$/;
const OPENS = /^(?:image\/(?:png|jpeg|gif|webp|avif|bmp)|application\/pdf|text\/plain|audio\/[\w.+-]+|video\/[\w.+-]+)$/;
const WORDS = /^text\/|json|xml|javascript|yaml|toml|x-sh/;

export async function openAsset(assetId, name = "File", mime = "") {
  const known = state.assets.find((a) => a.asset_id === assetId);
  const type = (known?.mime_type || mime || "").split(";")[0].trim().toLowerCase();
  const body = h("div", { class: "dialog-body" }, h("div", { class: "mono" }, "Loading…"));
  openDialog({ title: known?.filename || name, width: 900, body: [body] });
  try {
    const url = await assetUrl(assetId);
    const save = h("a", { class: "btn btn-sm", href: url, download: known?.filename || name }, "↓ Save");
    const away = OPENS.test(type) ? h("a", { class: "btn btn-sm", href: url, target: "_blank", rel: "noopener" }, "↗ Open") : null;
    let view;
    if (PLAIN_PICTURE.test(type) || (!type && known?.kind === "image")) view = h("img", { class: "asset-big", src: url, alt: name });
    else if (type === "application/pdf") view = h("iframe", { class: "asset-big asset-pdf", src: url, title: known?.filename || name });
    else if (type.startsWith("audio/")) view = h("audio", { controls: true, src: url });
    else if (type.startsWith("video/")) view = h("video", { controls: true, src: url, class: "asset-big" });
    else if (WORDS.test(type)) view = h("pre", { class: "ask-detail tall", tabindex: "0" }, await assetText(assetId));
    else view = h("div", { class: "mono" }, `Catbot cannot show this kind of file (${type || "unknown"}). Save it to open it.`);
    fill(body, view, h("div", { class: "card-row" }, h("span", { class: "mono" }, type), h("span", { class: "chat-banner-row" }, away, save)));
  } catch (e) {
    fill(body, h("div", { class: "problem", role: "alert" }, e.message));
  }
}
