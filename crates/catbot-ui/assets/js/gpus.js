// The graphics cards' box: how much memory each has lent out.
import { h, fill } from "./dom.js";
import { state, watch } from "./store.js";
import { bar } from "./chat/context.js";

export const gpusWidget = {
  id: "gpus", icon: "⚡", short: "GPUs",
  title: () => "Dual-GPU VRAM Deck",
  badge: () => `${state.gpus.devices.length} GPUs`,
  mount(body) {
    const draw = () => fill(body, state.gpus.devices.length ? state.gpus.devices.map((d) => {
      const used = state.gpus.leases.filter((l) => l.gpu_id === d.id).reduce((n, l) => n + l.vram_mb, 0);
      return h("div", { class: "card" },
        h("div", { class: "card-row" }, h("strong", null, d.name), h("span", { class: "mono" }, d.id)),
        h("div", { class: "card-row mono" }, h("span", null, `${used} / ${Math.max(0, d.total_vram_mb - d.reserved_headroom_mb)} MiB lent`), h("span", null, `${d.total_vram_mb} MiB in all`)),
        bar((used / Math.max(1, d.total_vram_mb)) * 100));
    }) : h("div", { class: "mono" }, "No graphics cards found."));
    watch("gpus", draw);
    draw();
  },
};
