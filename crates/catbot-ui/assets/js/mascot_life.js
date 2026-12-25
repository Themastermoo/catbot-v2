// Gives the drawings life: blinks, glances, eyes that follow the pointer, and the robots' colours.
// WebKitGTK is slow at blending layers, so each robot is coloured once and kept as one picture.

export function startMascots() {
  {
    const still = matchMedia("(prefers-reduced-motion: reduce)");
    const between = (low, high) => low + Math.random() * (high - low);
    const set = (cat, part, values) => {
      for (const el of cat.querySelectorAll(part)) {
        for (const [k, v] of Object.entries(values)) {
          if (v === null) el.style.removeProperty(k);
          else el.style.setProperty(k, v);
        }
      }
    };
    const BLINK = { idle: [5000, 12000], working: [2800, 5500], waiting: [2000, 4000] };
    const cats = document.getElementsByClassName("catbot-mark");
    const clocks = new WeakMap();
    const centre = (cat, clock) => {
      if (!clock.glancing) return;
      clock.glancing = false;
      set(cat, ".cat-glance", { "--glance-x": null, "--glance-y": null });
      cat.removeAttribute("data-glance");
    };
    const root = document.documentElement;
    const resting = () => root.hasAttribute("data-cats-rest");
    let ticking = 0;
    const tick = () => {
      if (document.hidden || resting()) return;
      const now = performance.now();
      for (const cat of cats) {
        if (cat.dataset.mark === "letter") continue;
        let clock = clocks.get(cat);
        if (!clock) {
          clock = { blinkAt: now + between(500, 9000), openAt: 0, glanceAt: now + between(1500, 8000), backAt: 0, glancing: false };
          clocks.set(cat, clock);
        }
        if (still.matches) { cat.removeAttribute("data-blink"); centre(cat, clock); continue; }
        const st = cat.dataset.state || "idle";
        if (clock.openAt && now >= clock.openAt) {
          clock.openAt = 0;
          cat.removeAttribute("data-blink");
        } else if (!clock.openAt && now >= clock.blinkAt) {
          cat.setAttribute("data-blink", "");
          clock.openAt = now + 360;
          const [low, high] = BLINK[st] || BLINK.idle;
          clock.blinkAt = Math.random() < 0.15 ? clock.openAt + 150 : now + between(low, high);
        }
        if (st !== "idle" || cat.hasAttribute("data-look")) {
          centre(cat, clock);
          clock.glanceAt = Math.max(clock.glanceAt, now + 1500);
        } else if (clock.glancing && now >= clock.backAt) {
          centre(cat, clock);
        } else if (!clock.glancing && now >= clock.glanceAt) {
          const side = Math.random() < 0.5 ? -1 : 1;
          set(cat, ".cat-glance", { "--glance-x": (side * between(0.55, 1)).toFixed(2), "--glance-y": between(-0.8, 0.5).toFixed(2) });
          if (cat.classList.contains("catbot-robot")) cat.dataset.glance = side < 0 ? "near" : "far";
          clock.glancing = true;
          clock.backAt = now + between(700, 2200);
          clock.glanceAt = clock.backAt + (Math.random() < 0.3 ? between(300, 900) : between(3500, 9000));
        }
      }
    };
    const startTicking = () => { if (!ticking) ticking = setInterval(tick, 250); };
    const stopTicking = () => { if (ticking) { clearInterval(ticking); ticking = 0; } };
    const rest = () => { stopTicking(); root.setAttribute("data-cats-rest", ""); };
    const wake = () => { if (!document.hidden && document.hasFocus()) { root.removeAttribute("data-cats-rest"); startTicking(); } };
    window.addEventListener("blur", rest);
    window.addEventListener("focus", wake);
    document.addEventListener("visibilitychange", () => (document.hidden ? rest() : wake()));
    startTicking();

    let curCat = null, frame = 0, px = 0, py = 0, under = null;
    const release = () => {
      if (!curCat) return;
      set(curCat, ".cat-look", { "--look-x": null, "--look-y": null });
      curCat.removeAttribute("data-look");
      curCat = null;
    };
    const updateLook = () => {
      frame = 0;
      if (still.matches || !(under instanceof Element)) { release(); return; }
      const area = under.closest("[data-cat-follow]");
      const next = under.closest("svg.catbot-mark") || (area ? area.querySelector("svg.catbot-mark") : null);
      if (next !== curCat) release();
      if (!next) return;
      curCat = next;
      const box = curCat.getBoundingClientRect();
      const dx = px - (box.left + box.width / 2), dy = py - (box.top + box.height / 2);
      const reach = Math.max(Math.max(box.width / 2, 1), Math.hypot(dx, dy));
      set(curCat, ".cat-look", { "--look-x": (dx / reach).toFixed(3), "--look-y": (dy / reach).toFixed(3) });
      curCat.setAttribute("data-look", "");
    };
    document.addEventListener("pointermove", (e) => { px = e.clientX; py = e.clientY; under = e.target; if (!frame) frame = requestAnimationFrame(updateLook); }, { passive: true });
    document.documentElement.addEventListener("pointerleave", () => { under = null; if (!frame) frame = requestAnimationFrame(updateLook); });
  }

  {
    const images = new Map();
    const loadImg = (url) => {
      if (!images.has(url)) {
        images.set(url, new Promise((ok, no) => {
          const im = new Image();
          im.onload = () => ok(im);
          im.onerror = no;
          im.src = url;
        }));
      }
      return images.get(url);
    };
    const baked = new Map();
    const bake = (base, mask, gloss, colour) => {
      const key = `${base}|${colour}`;
      if (!baked.has(key)) {
        baked.set(key, Promise.all([loadImg(base), loadImg(mask), loadImg(gloss)]).then(([b, m, g]) => {
          const w = b.naturalWidth, h = b.naturalHeight;
          if (!w || !h) return null;
          const tint = document.createElement("canvas");
          tint.width = w; tint.height = h;
          const t = tint.getContext("2d");
          t.fillStyle = colour;
          t.fillRect(0, 0, w, h);
          t.globalCompositeOperation = "destination-in";
          t.drawImage(m, 0, 0, w, h);
          const out = document.createElement("canvas");
          out.width = w; out.height = h;
          const o = out.getContext("2d");
          o.drawImage(b, 0, 0, w, h);
          o.globalCompositeOperation = "multiply";
          o.drawImage(tint, 0, 0);
          o.globalCompositeOperation = "screen";
          o.drawImage(g, 0, 0, w, h);
          o.globalCompositeOperation = "destination-in";
          o.drawImage(b, 0, 0, w, h);
          return out.toDataURL("image/png");
        }).catch(() => null));
      }
      return baked.get(key);
    };
    const paintRobots = () => {
      for (const el of document.getElementsByClassName("catbot-robot")) {
        const { robotBase: base, robotMask: mask, robotGloss: gloss, robotColor: colour } = el.dataset;
        const strip = el.querySelector(".robot-looks");
        if (!base || !mask || !gloss || !colour || !strip) continue;
        const want = `${base}|${colour}`;
        if (el.__tintFor === want) continue;
        el.__tintFor = want;
        bake(base, mask, gloss, colour).then((url) => {
          if (el.__tintFor !== want || !url) return;
          strip.style.setProperty("--robot-baked", `url("${url}")`);
          strip.setAttribute("data-baked", "");
        });
      }
    };
    let f = 0;
    const soon = () => { if (!f) f = requestAnimationFrame(() => { f = 0; paintRobots(); }); };
    new MutationObserver(soon).observe(document.body, { childList: true, subtree: true });
    soon();
  }
}
