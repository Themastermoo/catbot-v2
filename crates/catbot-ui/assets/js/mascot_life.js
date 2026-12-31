// Gives the drawing that something touches its life: breath, blinks, glances, eyes that follow the
// pointer. Also the robots' colours.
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
    const clocks = new WeakMap();
    const centre = (cat, clock) => {
      if (!clock.glancing) return;
      clock.glancing = false;
      set(cat, ".cat-glance", { "--glance-x": null, "--glance-y": null });
      cat.removeAttribute("data-glance");
    };
    // The one picture that something touches. The rest hold still, and nothing ticks for them.
    let awake = null, ticking = 0, sleepAt = 0, byKeys = false, frame = 0, px = 0, py = 0, under = null;
    const tick = () => {
      const cat = awake, now = performance.now();
      if (!cat) return;
      if (!cat.isConnected || now >= sleepAt) return rest();
      if (cat.dataset.mark === "letter") return;
      const clock = clocks.get(cat), st = cat.dataset.state || "idle";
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
    };
    /** Back to stillness, from wherever its breath or hop was. */
    const rest = () => {
      const cat = awake;
      awake = null;
      clearInterval(ticking);
      ticking = sleepAt = 0;
      if (!cat) return;
      const { scale, translate, rotate } = getComputedStyle(cat);
      for (const name of ["data-awake", "data-blink", "data-look"]) cat.removeAttribute(name);
      set(cat, ".cat-look", { "--look-x": null, "--look-y": null });
      centre(cat, clocks.get(cat));
      if (cat.isConnected && !still.matches) cat.animate([{ scale, translate, rotate }, { scale: "1", translate: "0px", rotate: "0deg" }], { duration: 320, easing: "ease-out" });
    };
    const wake = (cat, forMs = 15000) => {
      if (cat === awake) { sleepAt = cat ? performance.now() + forMs : 0; return; }
      rest();
      if (!cat || still.matches || document.hidden) return;
      const now = performance.now();
      clocks.set(cat, { blinkAt: now + between(300, 1200), openAt: 0, glanceAt: now + between(1200, 4000), backAt: 0, glancing: false });
      awake = cat;
      sleepAt = now + forMs; // A pointer left lying on it doesn't keep it moving.
      cat.setAttribute("data-awake", "");
      ticking = setInterval(tick, 250);
    };
    /** The picture that is touched, or the one of the row that is. */
    const catAt = (el) => (el instanceof Element ? el.closest(".catbot-mark") || el.closest("[data-cat-follow]")?.querySelector(".catbot-mark") || null : null);
    const updateLook = () => {
      frame = 0;
      const next = catAt(under);
      if (!next && byKeys) return;
      byKeys = false;
      wake(next);
      if (!awake || awake.localName !== "svg") return;
      const box = awake.getBoundingClientRect();
      const dx = px - (box.left + box.width / 2), dy = py - (box.top + box.height / 2);
      const reach = Math.max(Math.max(box.width / 2, 1), Math.hypot(dx, dy));
      set(awake, ".cat-look", { "--look-x": (dx / reach).toFixed(3), "--look-y": (dy / reach).toFixed(3) });
      awake.setAttribute("data-look", "");
    };
    const soonLook = () => { if (!frame) frame = requestAnimationFrame(updateLook); };
    const moved = (e) => {
      if (e.pointerType === "touch") return; // A finger wakes it for a while, below.
      px = e.clientX; py = e.clientY; under = e.target;
      if (e.type === "pointermove") byKeys = false; // The page redrawn under a still pointer is not a touch.
      soonLook();
    };
    document.addEventListener("pointermove", moved, { passive: true });
    document.addEventListener("pointerover", moved, { passive: true }); // A row scrolled or drawn under it.
    document.documentElement.addEventListener("pointerleave", (e) => { if (e.pointerType !== "touch") { under = null; soonLook(); } });
    document.addEventListener("pointerdown", (e) => { if (e.pointerType === "touch") wake(catAt(e.target), 4000); }, { passive: true });
    document.addEventListener("focusin", (e) => { if (e.target.matches(":focus-visible") && e.target.matches("button, a, summary, [tabindex]")) { wake(catAt(e.target)); byKeys = Boolean(awake); } });
    document.addEventListener("focusout", (e) => { if (awake && catAt(e.target) === awake && catAt(under) !== awake) { byKeys = false; rest(); } });
    window.addEventListener("blur", rest);
    document.addEventListener("visibilitychange", () => document.hidden && rest());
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
