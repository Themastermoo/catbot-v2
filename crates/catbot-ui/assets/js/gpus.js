// The graphics cards' box: live hardware VRAM usage + active Catbot leases.
import { h, fill } from "./dom.js";
import { state, watch, load } from "./store.js";
import { bar } from "./chat/context.js";

const fmtGb = (mib) => (mib >= 1024 ? `${(mib / 1024).toFixed(1)} GiB` : `${mib} MiB`);

export const gpusWidget = {
  id: "gpus", icon: "⚡", short: "GPUs",
  title: () => "Dual-GPU VRAM Deck",
  badge: () => `${state.gpus.devices.length} GPUs`,
  mount(body) {
    const draw = () => fill(body, state.gpus.devices.length ? state.gpus.devices.map((d) => {
      const leased = state.gpus.leases.filter((l) => l.gpu_id === d.id).reduce((n, l) => n + l.vram_mb, 0);
      const live = typeof d.used_vram_mb === "number" ? d.used_vram_mb : null;
      const shown = live !== null ? Math.max(live, leased) : leased;
      const pct = Math.min(100, (shown / Math.max(1, d.total_vram_mb)) * 100);
      const leftLabel = live !== null
        ? `${fmtGb(live)} / ${fmtGb(d.total_vram_mb)} used (${Math.round(pct)}%)${leased ? ` · ${leased} MiB leased` : ""}`
        : `${leased} / ${Math.max(0, d.total_vram_mb - d.reserved_headroom_mb)} MiB lent`;
      return h("div", { class: "card" },
        h("div", { class: "card-row" }, h("strong", null, d.name), h("span", { class: "mono" }, d.id)),
        h("div", { class: "card-row mono" }, h("span", null, leftLabel), h("span", null, `${d.total_vram_mb} MiB total`)),
        bar(pct));
    }) : h("div", { class: "mono" }, "No graphics cards found."));
    watch("gpus", draw);
    draw();
    const timer = setInterval(() => {
      if (!document.hidden && body.isConnected) load("gpus");
    }, 3000);
    return () => clearInterval(timer);
  },
};
