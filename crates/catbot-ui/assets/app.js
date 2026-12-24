const IDENTITY_COLORS = {
  green: "#009957",
  blue: "#377FE6",
  red: "#D94B52",
  orange: "#E78531",
  purple: "#8d69ce",
  cyan: "#0EA5C6",
  pink: "#D84F8B",
  yellow: "#D8A729",
  teal: "#01A492",
  coral: "#E5634E",
  silver: "#A8ADB4",
  chrome: "#B3BAC4",
};

const MASCOT_MARKS = [
  ["cat-head", "Cat Head"],
  ["cat-sitting", "Sitting Cat"],
  ["cat-visor", "Visor Cat"],
  ["robot-head", "Robot Cat Head"],
  ["robot-full", "Robot Cat"],
  ["dog-head", "Dog Head"],
  ["robot-dog-head", "Robot Dog Head"],
  ["robot-dog-full", "Robot Dog"],
  ["letter", "Letter"],
];

let mascotSeq = 1;

function resolveColorCss(color) {
  const raw = (color || "teal").trim();
  if (raw.startsWith("#")) return raw;
  const key = raw.toLowerCase();
  return IDENTITY_COLORS[key] ? `var(--identity-${key})` : "var(--identity-teal)";
}

function resolveColorHex(color) {
  const raw = (color || "teal").trim();
  if (raw.startsWith("#")) return raw;
  return IDENTITY_COLORS[raw.toLowerCase()] || IDENTITY_COLORS.teal;
}

function mascotVary(seedStr) {
  let h = 17;
  for (let i = 0; i < seedStr.length; i++) h = (h * 31 + seedStr.charCodeAt(i)) & 0xffff;
  const frac = (x) => x - Math.floor(x);
  const k = (0.85 + 0.35 * frac(h * 0.618034)).toFixed(3);
  const phase = (4.0 * frac(h * 0.754878)).toFixed(2);
  return `--cat-k:${k};--cat-phase:-${phase}s`;
}

function renderBotMark(bot, size = 28, botState = "idle", hop = false) {
  const mark = (bot && bot.mark) || "cat-head";
  const color = (bot && bot.color) || "teal";
  const name = (bot && (bot.name || bot.bot_id)) || "C";
  const initial = name.trim().slice(0, 1).toUpperCase() || "C";
  const vary = mascotVary((bot && bot.bot_id) || name);
  const fillCss = resolveColorCss(color);
  const fillHex = resolveColorHex(color);
  const light = `color-mix(in srgb, ${fillCss} 82%, #ffffff)`;
  const dark = `color-mix(in srgb, ${fillCss} 82%, #000000)`;
  const hopAttr = hop ? `data-hop="true"` : "";
  const id = `cm-${mascotSeq++}`;
  const ink = "#14171d";

  if (mark === "letter") {
    const fs = Math.max(10, Math.round(size * 0.42));
    return `<span aria-hidden="true" class="catbot-mark catbot-letter-mark" data-mark="letter" data-state="${botState}" ${hopAttr} style="${vary};width:${size}px;height:${size}px;font-size:${fs}px;background:linear-gradient(160deg,${light},${fillCss} 55%,${dark})">${escapeHtml(initial)}</span>`;
  }

  if (mark === "robot-head" || mark === "robot-full" || mark === "robot-dog-head" || mark === "robot-dog-full") {
    const kind = mark.endsWith("-full") ? "full" : "head";
    const px = size <= 40 ? 64 : 256;
    const dog = mark.startsWith("robot-dog-") ? "dog/" : "";
    const base = `/assets/marks/${dog}marklife_${kind}_base_${px}.png`;
    const mask = `/assets/marks/${dog}marklife_${kind}_mask_${px}.png`;
    const gloss = `/assets/marks/${dog}marklife_${kind}_gloss_${px}.png`;
    const ask = Math.max(10, Math.min(22, size * 0.42)).toFixed(1);
    const layer = "position:absolute;inset:0;background-size:100% 100%";
    return `<div aria-hidden="true" class="catbot-mark catbot-robot" data-mark="${mark}" data-state="${botState}" ${hopAttr} data-robot-base="${base}" data-robot-mask="${mask}" data-robot-gloss="${gloss}" data-robot-color="${escapeHtml(fillHex)}" style="${vary};position:relative;flex-shrink:0;user-select:none;width:${size}px;height:${size}px"><div style="position:absolute;inset:0;overflow:hidden"><div class="robot-looks" style="width:800%;isolation:isolate;-webkit-mask:url(${base}) 0 0/100% 100% no-repeat;mask:url(${base}) 0 0/100% 100% no-repeat"><div style="${layer};background-image:url(${base})"></div><div style="${layer};background:${fillHex};mix-blend-mode:multiply;-webkit-mask:url(${mask}) 0 0/100% 100% no-repeat;mask:url(${mask}) 0 0/100% 100% no-repeat"></div><div style="${layer};background-image:url(${gloss});mix-blend-mode:screen"></div></div></div><span class="cat-ask" style="--ask:${ask}px">?</span></div>`;
  }

  const grad = `<defs><linearGradient id="${id}" gradientUnits="userSpaceOnUse" x1="42" y1="2" x2="22" y2="62"><stop offset="0" stop-color="${light}"/><stop offset="0.55" stop-color="${fillCss}"/><stop offset="1" stop-color="${dark}"/></linearGradient></defs>`;
  const dAsk = Math.max(10, Math.min(22, size * 0.42)) * 64 / Math.max(1, size);
  const acx = (64 - dAsk * 0.25).toFixed(2);
  const acy = (dAsk * 0.25).toFixed(2);
  const askSvg = `<g class="cat-ask" style="transform-origin:${acx}px ${acy}px"><circle class="cat-ask-disc" cx="${acx}" cy="${acy}" r="${(dAsk / 2).toFixed(2)}" stroke-width="${(dAsk * 0.1).toFixed(2)}"/><text x="${acx}" y="${(dAsk * 0.25 + dAsk * 0.29).toFixed(2)}" font-size="${(dAsk * 0.82).toFixed(2)}" font-weight="800" text-anchor="middle" fill="${ink}">?</text></g>`;

  if (mark === "cat-visor") {
    return `<svg aria-hidden="true" class="catbot-mark" data-mark="cat-visor" data-state="${botState}" ${hopAttr} style="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path class="cat-ear cat-ear-l" fill="url(#${id})" d="M7 9Q7 4 11.5 6.2L24 13L7 21Z"/><path class="cat-ear cat-ear-r" fill="url(#${id})" d="M57 9Q57 4 52.5 6.2L40 13L57 21Z"/><path fill="url(#${id})" d="M7 9Q7 4 11.5 6.2L24 13L40 13L52.5 6.2Q57 4 57 9L57 46Q57 60 43 60L21 60Q7 60 7 46Z"/><rect x="13" y="24" width="38" height="24" rx="10" fill="${ink}"/><g class="cat-look"><g class="cat-glance"><g class="cat-blink"><rect x="20.5" y="30" width="6" height="11" rx="3" fill="#ffffff"/><rect x="37.5" y="30" width="6" height="11" rx="3" fill="#ffffff"/></g><path fill="#ffffff" d="M30 40.5L34 40.5Q34.8 40.7 34.3 41.5L32.6 43.3Q32 43.8 31.4 43.3L29.7 41.5Q29.2 40.7 30 40.5Z"/></g></g>${askSvg}</svg>`;
  }

  if (mark === "cat-sitting") {
    return `<svg aria-hidden="true" class="catbot-mark" data-mark="cat-sitting" data-state="${botState}" ${hopAttr} style="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path class="cat-ear cat-ear-l" fill="url(#${id})" d="M12.5 5.5Q12.2 2.5 15.2 3.5L24.5 8L12.2 15Z"/><path class="cat-ear cat-ear-r" fill="url(#${id})" d="M43.5 5.5Q43.8 2.5 40.8 3.5L31.5 8L43.8 15Z"/><path fill="none" stroke="url(#${id})" stroke-width="7.5" stroke-linecap="round" d="M42 56Q57 58 57.5 46Q57.8 40 53 37"/><ellipse cx="28" cy="45" rx="19" ry="16.5" fill="url(#${id})"/><path fill="url(#${id})" d="M12.5 5.5Q12.2 2.5 15.2 3.5L24.5 8Q28 7 31.5 8L40.8 3.5Q43.8 2.5 43.5 5.5L43.8 16Q45 19 45 22Q45 36 28 36Q11 36 11 22Q11 19 12.2 16Z"/><ellipse cx="28" cy="49" rx="9.5" ry="10.5" fill="#ffffff" fill-opacity="0.25"/><g class="cat-look"><g class="cat-glance"><g class="cat-blink"><ellipse cx="20.5" cy="22.5" rx="3.6" ry="4.6" fill="${ink}"/><ellipse cx="35.5" cy="22.5" rx="3.6" ry="4.6" fill="${ink}"/><circle cx="21.7" cy="20.7" r="1.3" fill="#ffffff"/><circle cx="36.7" cy="20.7" r="1.3" fill="#ffffff"/></g></g></g>${askSvg}</svg>`;
  }

  if (mark === "dog-head") {
    const dx = botState === "working" ? 2.0 : 0.0;
    const dy = botState === "working" ? 1.0 : 0.0;
    const pr = botState === "waiting" ? 4.4 : 3.3;
    return `<svg aria-hidden="true" class="catbot-mark" data-mark="dog-head" data-state="${botState}" ${hopAttr} style="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path fill="url(#${id})" d="M32 7Q49 7 52 24Q54.5 39 49 49Q43 60 32 60Q21 60 15 49Q9.5 39 12 24Q15 7 32 7Z"/><ellipse cx="32" cy="47.5" rx="11.5" ry="9.5" fill="#ffffff" fill-opacity="0.3"/><g class="cat-blink"><ellipse cx="23.5" cy="30" rx="5.6" ry="6.4" fill="#ffffff"/><ellipse cx="40.5" cy="30" rx="5.6" ry="6.4" fill="#ffffff"/><g class="cat-look"><g class="cat-glance"><circle cx="${23.5 + dx}" cy="${30 + dy}" r="${pr}" fill="${ink}"/><circle cx="${40.5 + dx}" cy="${30 + dy}" r="${pr}" fill="${ink}"/></g></g></g><path fill="${ink}" d="M27.2 41.6Q32 39.8 36.8 41.6Q38.4 42.5 37.2 44.3L33.7 47.6Q32 48.8 30.3 47.6L26.8 44.3Q25.6 42.5 27.2 41.6Z"/><path fill="none" stroke="${ink}" stroke-width="1.7" stroke-linecap="round" d="M32 48.5L32 51.2M32 51.2Q29.4 54.8 25.8 52.8M32 51.2Q34.6 54.8 38.2 52.8"/><g class="cat-ear cat-ear-l"><path fill="url(#${id})" d="M19 9.5Q8.5 6.5 5 18Q2 30 5.5 40Q8.5 46.5 12.5 41Q15.5 31 21.5 16Z"/><path fill="#000000" fill-opacity="0.22" d="M19 9.5Q8.5 6.5 5 18Q2 30 5.5 40Q8.5 46.5 12.5 41Q15.5 31 21.5 16Z"/></g><g class="cat-ear cat-ear-r"><path fill="url(#${id})" d="M45 9.5Q55.5 6.5 59 18Q62 30 58.5 40Q55.5 46.5 51.5 41Q48.5 31 42.5 16Z"/><path fill="#000000" fill-opacity="0.22" d="M45 9.5Q55.5 6.5 59 18Q62 30 58.5 40Q55.5 46.5 51.5 41Q48.5 31 42.5 16Z"/></g>${askSvg}</svg>`;
  }

  // Default: chunky Cat Head
  const dx = botState === "working" ? 3.0 : 0.0;
  const dy = botState === "working" ? 1.5 : 0.0;
  const prx = botState === "waiting" ? 4.6 : 2.8;
  return `<svg aria-hidden="true" class="catbot-mark" data-mark="cat-head" data-state="${botState}" ${hopAttr} style="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path class="cat-ear cat-ear-l" fill="url(#${id})" d="M8 11Q8 6 12.5 8L25 15.5L7.4 26Z"/><path class="cat-ear cat-ear-r" fill="url(#${id})" d="M56 11Q56 6 51.5 8L39 15.5L56.6 26Z"/><path fill="url(#${id})" d="M8 11Q8 6 12.5 8L25 15.5Q32 13.5 39 15.5L51.5 8Q56 6 56 11L57 30Q60 37 58 44Q54 59 32 59Q10 59 6 44Q4 37 7 30Z"/><path fill="#000000" fill-opacity="0.2" d="M12 13.5L20.5 18.5Q15.5 21 13 25.5ZM52 13.5L43.5 18.5Q48.5 21 51 25.5Z"/><g class="cat-blink"><ellipse cx="20.5" cy="37" rx="7" ry="8" fill="#ffffff"/><ellipse cx="43.5" cy="37" rx="7" ry="8" fill="#ffffff"/><g class="cat-look"><g class="cat-glance"><ellipse cx="${20.5 + dx}" cy="${37 + dy}" rx="${prx}" ry="5.6" fill="${ink}"/><ellipse cx="${43.5 + dx}" cy="${37 + dy}" rx="${prx}" ry="5.6" fill="${ink}"/></g></g></g><path fill="${ink}" d="M29.2 47.2Q32 46.2 34.8 47.2Q35.6 47.7 35 48.6L32.8 51Q32 51.7 31.2 51L29 48.6Q28.4 47.7 29.2 47.2Z"/>${askSvg}</svg>`;
}

// Live mascot eye blinks, glances, pointer-following, and WebKitGTK 3-pass robot color baker.
function initMascotEngines() {
  if (!window.__catbotMascotLife) {
    window.__catbotMascotLife = true;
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

  if (!window.__catbotRobotTint) {
    window.__catbotRobotTint = true;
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
    window.__paintCatbotRobots = soon;
    soon();
  }
}

const DEFAULT_TEAMS = ["studio", "headquarters"];

const state = {
  layout: { order: ["left_sidebar", "chat", "artifact_stage"], widths: [0.26, 0.39, 0.35] },
  minimizedPanels: new Set(),
  // Collapse Team Inbox by default when empty; Teams & Bots, Projects, and Dual-GPU stay expanded.
  collapsedFences: new Set(["inbox"]),
  collapsedTeams: new Set(),
  botViewMode: "teams", // "teams" | "all"
  inboxUserToggled: false,
  openPopover: null, // "skydive" | "models" | "remote" | null
  botFilter: "",
  projectFilter: "",
  expandedProjects: new Set(),
  projectsDir: "~/Projects",
  projectEntries: [],
  projects: [],
  devices: [],
  lastPairingCode: null,
  pages: [],
  mcpServers: [],
  voiceStatus: null,
  autoSpeak: false,
  speaking: false,
  driveTargets: null,
  driveFrame: null,
  teams: [],
  engines: [],
  osCapabilities: null,
  botTools: [],
  activeLogin: null,
  liveToolStatus: "",
  channels: [],
  activeChannelId: null,
  channelMessages: [],
  triggers: [],
  jobs: [],
  cloudSlots: [],
  deviceKey: localStorage.getItem("catbot_v2_device_key") || "",
  gpus: { devices: [], leases: [] },
  slots: [],
  bots: [],
  chiefBotId: null,
  editingChief: false,
  activeBot: "codemonkey",
  justRepliedBot: null,
  activeSlot: "",
  activeThreadId: null,
  threads: [],
  messages: [],
  pendingApproval: null,
  sendingChat: false,
  producingStudio: false,
  studioHealth: { online: false },
  studioResult: null,
  assets: [],
  bricks: [],
  inbox: [],
  audit: [],
  drive: { hud: { active: false, halted: false, intent: "" }, blocked_apps: [], environment: null },
  stageTab: "artifacts",
  artifactFilter: "",
  activeStagePageSlug: null,
  stageFrameNonce: 0,
  stageConsole: ["[stage] Sandboxed Artifact & Simulator Stage ready (opaque origin)."],
  dragPanelRole: null,
};

async function api(path, opts = {}) {
  const headers = { "Content-Type": "application/json", ...(opts.headers || {}) };
  if (state.deviceKey) {
    headers["Authorization"] = `Bearer ${state.deviceKey}`;
  }
  const res = await fetch(path, {
    ...opts,
    headers,
  });
  if (res.status === 401 && !path.endsWith("/devices/pair")) {
    const code = prompt("Catbot V2 Remote Door requires pairing. Enter your 8-character pairing code from home PC:");
    if (code && code.trim()) {
      const name = prompt("Name this device (e.g. Work PC or Phone):", "Remote Browser") || "Remote Browser";
      const pairRes = await fetch("/rpc/v1/devices/pair", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ code: code.trim(), name }),
      });
      if (!pairRes.ok) throw new Error(await pairRes.text());
      const paired = await pairRes.json();
      state.deviceKey = paired.key;
      localStorage.setItem("catbot_v2_device_key", paired.key);
      return api(path, opts);
    }
  }
  if (!res.ok) throw new Error(await res.text());
  return res.json();
}

async function persistLayout() {
  try {
    await api("/rpc/v1/layout", { method: "PUT", body: JSON.stringify(state.layout) });
  } catch (e) {
    logStage("err", "Failed to save layout: " + e.message);
  }
}

function logStage(level, msg) {
  state.stageConsole.push(`[${level}] ${msg}`);
  if (state.stageConsole.length > 60) state.stageConsole.shift();
  const box = document.getElementById("stage-console-box");
  if (box) {
    box.innerHTML = state.stageConsole
      .map((l) => `<div class="console-line ${l.startsWith("[err]") ? "err" : ""}">${escapeHtml(l)}</div>`)
      .join("");
    box.scrollTop = box.scrollHeight;
  }
}

function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function swapSlots(a, b) {
  const o = state.layout.order;
  [o[a], o[b]] = [o[b], o[a]];
  renderWorkspace();
  persistLayout();
}

function swapRoles(r1, r2) {
  const i = state.layout.order.indexOf(r1);
  const j = state.layout.order.indexOf(r2);
  if (i >= 0 && j >= 0 && i !== j) swapSlots(i, j);
}

function renderFence(id, title, badge, innerHtml) {
  const collapsed = state.collapsedFences.has(id) ? "collapsed" : "";
  return `
    <section class="fence ${collapsed}" data-fence="${id}">
      <div class="fence-header" data-toggle-fence="${id}">
        <span class="fence-title">${collapsed ? "▸" : "▾"} ${title}</span>
        <span class="pill pill-muted">${badge}</span>
      </div>
      <div class="fence-content">${innerHtml}</div>
    </section>
  `;
}

function renderBotRowHtml(b, chiefBotId = null) {
  const active = b.bot_id === state.activeBot ? "active" : "";
  const hasTitle = Boolean(b.title && b.title.trim());
  const role = hasTitle ? b.title : `@${b.bot_id}`;
  const isChief = chiefBotId && b.bot_id === chiefBotId;
  const botState = b.bot_id === state.activeBot && state.sendingChat ? "working" : "idle";
  const hop = b.bot_id === state.justRepliedBot;
  return `
    <button type="button" class="bot-row ${active}" data-select-bot="${escapeHtml(b.bot_id)}" data-cat-follow="1">
      <span class="catbot-mark-wrap">${renderBotMark(b, 28, botState, hop)}</span>
      <span class="bot-info">
        <span class="bot-name">${escapeHtml(b.name || b.bot_id)}${isChief ? `<span class="chief-star" title="Team Chief">★</span>` : ""}</span>
        <span class="bot-role">${escapeHtml(role)}</span>
      </span>
      ${hasTitle ? `<span class="bot-handle" title="@${escapeHtml(b.bot_id)}">@${escapeHtml(b.bot_id)}</span>` : ""}
    </button>`;
}

function renderChiefOfStaffCard() {
  const collapsed = state.collapsedFences.has("chief") ? "collapsed" : "";
  const chiefBot = state.chiefBotId
    ? state.bots.find((b) => b.bot_id === state.chiefBotId) || null
    : null;

  const botOpts = [
    `<option value="">— No Chief of Staff —</option>`,
    ...state.bots.map(
      (b) =>
        `<option value="${escapeHtml(b.bot_id)}" ${b.bot_id === state.chiefBotId ? "selected" : ""}>${escapeHtml(b.name || b.bot_id)}${b.title ? ` — ${escapeHtml(b.title)}` : ""}</option>`
    ),
  ].join("");

  let innerHtml = "";
  if (chiefBot) {
    const active = chiefBot.bot_id === state.activeBot ? "active" : "";
    const botState = chiefBot.bot_id === state.activeBot && state.sendingChat ? "working" : "idle";
    const hop = chiefBot.bot_id === state.justRepliedBot;
    const engMeta = state.engines.find((e) => e.id === (chiefBot.engine_id || "ollama"));
    const modelLine = `${engMeta ? engMeta.name : chiefBot.engine_id || "ollama"}${chiefBot.model ? ` · ${chiefBot.model}` : ""}`;
    innerHtml = `
      <button type="button" class="chief-spotlight ${active}" data-select-bot="${escapeHtml(chiefBot.bot_id)}" data-cat-follow="1" title="Chat with Chief of Staff ${escapeHtml(chiefBot.name || chiefBot.bot_id)}">
        <span class="catbot-mark-wrap">${renderBotMark(chiefBot, 40, botState, hop)}</span>
        <span class="chief-meta">
          <span class="chief-name-row">
            <span class="chief-name">${escapeHtml(chiefBot.name || chiefBot.bot_id)}</span>
            <span class="chief-pill">★ Chief</span>
          </span>
          <span class="chief-sub">${escapeHtml(chiefBot.title || "Chief of Staff")}</span>
          <span class="mono" style="font-size:10.5px">${escapeHtml(modelLine)}</span>
        </span>
      </button>`;
  } else {
    innerHtml = `
      <div class="chief-empty">
        <div class="mono">No Chief of Staff pinned up top yet.</div>
        <div class="chief-picker-row">
          <select id="chief-bot-select" aria-label="Choose Chief of Staff">${botOpts}</select>
        </div>
      </div>`;
  }

  if (chiefBot && state.editingChief) {
    innerHtml += `
      <div class="chief-picker-row">
        <select id="chief-bot-select" aria-label="Change Chief of Staff">${botOpts}</select>
        <button type="button" class="btn btn-sm" id="btn-close-chief-picker">Done</button>
      </div>`;
  }

  return `
    <section class="fence fence-chief ${collapsed}" data-fence="chief">
      <div class="fence-header" data-toggle-fence="chief">
        <span class="fence-title">${collapsed ? "▸" : "▾"} <span class="chief-star">★</span> Chief of Staff</span>
        <button type="button" class="btn btn-sm" id="btn-toggle-chief-picker" title="Assign or swap Chief of Staff">${state.editingChief ? "Close" : "⇄ Change"}</button>
      </div>
      <div class="fence-content">${innerHtml}</div>
    </section>
  `;
}

function renderBotsListHtml() {
  const q = state.botFilter.trim().toLowerCase();
  const bots = state.bots.length
    ? state.bots
    : [{ bot_id: "codemonkey", name: "Codemonkey", title: "Systems & Rust Engineer", color: "orange", mark: "robot-full" }];
  const filtered = q
    ? bots.filter((b) =>
        (b.name || "").toLowerCase().includes(q) ||
        (b.bot_id || "").toLowerCase().includes(q) ||
        (b.title || "").toLowerCase().includes(q) ||
        (b.team_id || "").toLowerCase().includes(q)
      )
    : bots;
  if (!filtered.length) {
    return `<div class="mono">No bots match "${escapeHtml(state.botFilter)}".</div>`;
  }

  // Flat list when toggled to "All" or when no teams exist yet.
  if (state.botViewMode === "all" || !state.teams.length) {
    return filtered.map((b) => renderBotRowHtml(b)).join("");
  }

  const byId = new Map(filtered.map((b) => [b.bot_id, b]));
  const placed = new Set();
  const sections = [];

  for (const team of state.teams) {
    const members = [];
    for (const mid of team.members || []) {
      const b = byId.get(mid);
      if (b) {
        members.push(b);
        placed.add(mid);
      }
    }
    // Also catch bots whose team_id matches this team
    for (const b of filtered) {
      if (!placed.has(b.bot_id) && b.team_id === team.team_id) {
        members.push(b);
        placed.add(b.bot_id);
      }
    }
    // Sort each team's own Team Chief first so leadership stands out at the top of each team.
    if (team.chief_bot_id && members.length > 1) {
      members.sort((a, b) => {
        if (a.bot_id === team.chief_bot_id) return -1;
        if (b.bot_id === team.chief_bot_id) return 1;
        return 0;
      });
    }
    if (q && !members.length && !(team.name || "").toLowerCase().includes(q)) continue;
    const collapsed = !q && state.collapsedTeams.has(team.team_id) ? "collapsed" : "";
    const badgeColor = resolveColorHex(team.color || "teal");
    const chiefBot = team.chief_bot_id ? byId.get(team.chief_bot_id) || state.bots.find((x) => x.bot_id === team.chief_bot_id) : null;
    sections.push(`
      <div class="team-group ${collapsed}" data-team-group="${escapeHtml(team.team_id)}">
        <div class="team-head" data-toggle-team="${escapeHtml(team.team_id)}">
          <div class="team-head-left">
            <span class="team-badge" style="background:linear-gradient(150deg,color-mix(in srgb,${badgeColor} 80%,#fff),${badgeColor})">#</span>
            <span class="team-name">${collapsed ? "▸" : "▾"} ${escapeHtml(team.name)}</span>
          </div>
          <span class="pill pill-muted" title="${chiefBot ? `Chief: ${escapeHtml(chiefBot.name)}` : ""}">${members.length}</span>
        </div>
        <div class="team-members">
          ${members.length ? members.map((b) => renderBotRowHtml(b, team.chief_bot_id)).join("") : `<div class="mono" style="padding:3px 5px">No members yet</div>`}
        </div>
      </div>`);
  }

  const unassigned = filtered.filter((b) => !placed.has(b.bot_id));
  if (unassigned.length) {
    const collapsed = !q && state.collapsedTeams.has("__unassigned") ? "collapsed" : "";
    sections.push(`
      <div class="team-group ${collapsed}" data-team-group="__unassigned">
        <div class="team-head" data-toggle-team="__unassigned">
          <div class="team-head-left">
            <span class="team-badge" style="background:#475569">•</span>
            <span class="team-name">${collapsed ? "▸" : "▾"} Unassigned</span>
          </div>
          <span class="pill pill-muted">${unassigned.length}</span>
        </div>
        <div class="team-members">
          ${unassigned.map((b) => renderBotRowHtml(b)).join("")}
        </div>
      </div>`);
  }

  return sections.join("");
}

function renderProjectsListHtml() {
  const q = state.projectFilter.trim().toLowerCase();
  const botIds = state.bots.length
    ? state.bots.slice(0, 8).map((b) => b.bot_id)
    : ["codemonkey", "palette", "gamewright", "moxie"];
  const filtered = q
    ? state.projectEntries.filter((e) =>
        (e.name || "").toLowerCase().includes(q) ||
        (e.root_path || "").toLowerCase().includes(q)
      )
    : state.projectEntries;

  if (!filtered.length) {
    return `<div class="mono" style="grid-column:1/-1">${q ? `No projects match "${escapeHtml(state.projectFilter)}".` : `No folders found in ${escapeHtml(state.projectsDir)}.`}</div>`;
  }

  const folderSvg = `<svg class="proj-tile-icon" viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M3 6.5A2.5 2.5 0 0 1 5.5 4h4.1l2 2.2H18.5A2.5 2.5 0 0 1 21 8.7v8.8a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5v-11Z" fill="currentColor" fill-opacity="0.22" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/></svg>`;

  return filtered
    .map((entry) => {
      const expanded = state.expandedProjects.has(entry.root_path);
      const proj = entry.project;
      const ownerSet = new Set(proj ? proj.owners.map((o) => `${o.kind}:${o.id}`) : []);
      const statusPill = entry.saved
        ? `<span class="pill pill-ok">open</span>`
        : `<span class="pill pill-muted">folder</span>`;

      if (!expanded) {
        const ownerBadge = ownerSet.size > 0
          ? `<span class="proj-tile-dot" title="${ownerSet.size} assigned owner(s)">${ownerSet.size}</span>`
          : entry.saved
            ? `<span class="proj-tile-dot" title="Open project">●</span>`
            : "";
        return `
          <div class="proj-tile ${entry.saved ? "saved" : ""}">
            <button type="button" class="proj-tile-btn" data-toggle-project="${escapeHtml(entry.root_path)}" title="${escapeHtml(entry.name)} — ${escapeHtml(entry.root_path)}">
              ${ownerBadge}
              ${folderSvg}
              <span class="proj-tile-name">${escapeHtml(entry.name)}</span>
            </button>
          </div>`;
      }

      const teamIds = state.teams.length ? state.teams.map((t) => t.team_id) : DEFAULT_TEAMS;
      const checks = [
        ...botIds.map((b) => ({ kind: "bot", id: b, label: `@${b}` })),
        ...teamIds.map((t) => ({ kind: "team", id: t, label: `#${t}` })),
      ]
        .map((o) => {
          const checked = ownerSet.has(`${o.kind}:${o.id}`) ? "checked" : "";
          const pidAttr = proj ? proj.project_id : "";
          return `<label class="check-chip"><input type="checkbox" data-owner-proj="${escapeHtml(pidAttr)}" data-owner-path="${escapeHtml(entry.root_path)}" data-owner-name="${escapeHtml(entry.name)}" data-owner-kind="${o.kind}" data-owner-id="${escapeHtml(o.id)}" ${checked} />${escapeHtml(o.label)}</label>`;
        })
        .join("");

      const actionRow = proj
        ? `<div class="card-row">
             <input class="btn-sm filter-input" style="flex:1" placeholder="Quick task inside project..." data-task-input="${escapeHtml(proj.project_id)}" />
             <button type="button" class="btn btn-sm" data-add-task="${escapeHtml(proj.project_id)}">+ Task</button>
           </div>`
        : `<div class="card-row">
             <span class="mono">Not registered yet (toggle any owner or open).</span>
             <button type="button" class="btn btn-sm btn-accent" data-open-folder-path="${escapeHtml(entry.root_path)}" data-open-folder-name="${escapeHtml(entry.name)}">Open</button>
           </div>`;

      return `
        <div class="proj-tile expanded ${entry.saved ? "saved" : ""}">
          <div class="proj-row-head" data-toggle-project="${escapeHtml(entry.root_path)}">
            <span class="proj-row-name">▾ ${escapeHtml(entry.name)}</span>
            <div style="display:flex;align-items:center;gap:5px">${statusPill}<span class="mono">✕</span></div>
          </div>
          <div class="proj-row-body">
            <div class="mono" style="word-break:break-all">${escapeHtml(entry.root_path)}</div>
            <div class="checks-grid">${checks}</div>
            ${actionRow}
          </div>
        </div>`;
    })
    .join("");
}

function renderPopoverHtml() {
  if (!state.openPopover) return "";

  if (state.openPopover === "skydive") {
    const hud = state.drive.hud || { active: false, halted: false, intent: "" };
    const env = state.drive.environment;
    const envLine = env
      ? `${env.os} · ${env.session_type} · ${env.desktop} · pipewire=${env.has_pipewire} · docker=${env.has_docker}`
      : "probing desktop...";
    return `
      <div class="popout-card" role="dialog" aria-label="Local Skydive controls">
        <div class="popout-head">
          <strong style="font-size:12.5px">⚡ Local Skydive (Drive)</strong>
          <div style="display:flex;align-items:center;gap:6px">
            <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${hud.active ? "HUD ON" : hud.halted ? "HALTED" : "SAFE"}</span>
            <button type="button" class="icon-btn" data-close-popover="1" title="Close">✕</button>
          </div>
        </div>
        <div class="popout-body">
          <div class="card-row">
            <strong>${hud.active ? "Driving Active" : hud.halted ? "Halted (Kill Switch)" : "Standby (Safe)"}</strong>
          </div>
          <div class="mono">${escapeHtml(envLine)}</div>
          ${hud.intent ? `<div class="mono">Intent: ${escapeHtml(hud.intent)}</div>` : ""}
          <div class="card-row">
            <button type="button" class="btn btn-sm btn-accent" id="btn-drive-start">▶ Start Virtual Drive</button>
            <button type="button" class="btn btn-sm btn-danger" id="btn-drive-halt">■ Kill Switch (Esc×2)</button>
          </div>
          ${
            hud.active
              ? `<div class="card-row">
                   <input id="drive-steer-input" class="filter-input" style="flex:1" placeholder="Steer mid-flight..." />
                   <button type="button" class="btn btn-sm" id="btn-drive-steer">Steer</button>
                 </div>`
              : ""
          }
          <div class="mono">Blocked apps (${(state.drive.blocked_apps || []).length}): ${escapeHtml((state.drive.blocked_apps || []).slice(0, 6).join(", "))}</div>
        </div>
      </div>`;
  }

  if (state.openPopover === "models") {
    const modelsList = state.slots.length
      ? state.slots
          .map(
            (s) => `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(s.slot.model_name)}</strong>
                <span class="pill ${s.slot.supports_vision ? "pill-ok" : "pill-muted"}">${escapeHtml(s.slot.tier)}</span>
              </div>
              <div class="mono">gpu=${escapeHtml(s.preferred_gpu_id || "auto")} · ${s.slot.vram_mb} MiB · ctx=${s.slot.context_tokens}</div>
            </div>`
          )
          .join("")
      : `<div class="mono">No local models registered yet. Click "↻ Discover Models" below.</div>`;

    return `
      <div class="popout-card" role="dialog" aria-label="Local Models">
        <div class="popout-head">
          <strong style="font-size:12.5px">⚙ Local Models (${state.slots.length})</strong>
          <button type="button" class="icon-btn" data-close-popover="1" title="Close">✕</button>
        </div>
        <div class="popout-body">
          <button type="button" class="btn btn-sm btn-accent" id="btn-discover-models" title="Probe local Ollama models (no cloning)">↻ Discover Models</button>
          ${modelsList}
        </div>
      </div>`;
  }

  if (state.openPopover === "remote") {
    const activeDevs = state.devices.filter((d) => d.active);
    const devsHtml = activeDevs.length
      ? activeDevs
          .map(
            (d) => `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(d.name)}</strong>
                <button type="button" class="btn btn-sm btn-danger" data-unpair-device="${escapeHtml(d.device_id)}">Unpair</button>
              </div>
              <div class="mono">paired ${escapeHtml(d.paired_at || "")}</div>
            </div>`
          )
          .join("")
      : `<div class="mono">No active paired remote devices yet.</div>`;

    const codeBox = state.lastPairingCode
      ? `<div class="card">
           <div class="card-row">
             <strong>Pairing Code (10m, 1-use)</strong>
             <span class="pill pill-ok">${escapeHtml(state.lastPairingCode.code)}</span>
           </div>
           <div class="mono">Enter this on your phone or work PC connected to the Remote Door (:8789).</div>
         </div>`
      : "";

    const pagesHtml = state.pages.length
      ? state.pages
          .slice(0, 5)
          .map((p) => `<a class="mono" style="color:var(--accent)" href="/pages/${encodeURIComponent(p.slug)}" target="_blank">/pages/${escapeHtml(p.slug)} — ${escapeHtml(p.title)}</a>`)
          .join("")
      : `<div class="mono">No published pages yet · MCP servers: ${state.mcpServers.length}</div>`;

    return `
      <div class="popout-card" role="dialog" aria-label="Remote Door and Apps">
        <div class="popout-head">
          <strong style="font-size:12.5px">📡 Remote Door &amp; Apps</strong>
          <button type="button" class="icon-btn" data-close-popover="1" title="Close">✕</button>
        </div>
        <div class="popout-body">
          <div class="card-row">
            <button type="button" class="btn btn-sm btn-accent" id="btn-create-pair-code">+ Pairing Code</button>
            <button type="button" class="btn btn-sm" id="btn-import-v1-history">⬇ Import V1 History</button>
          </div>
          ${codeBox}
          ${devsHtml}
          <div class="card">
            <strong style="font-size:11.5px">Published Pages &amp; MCP (${state.mcpServers.length})</strong>
            ${pagesHtml}
          </div>
        </div>
      </div>`;
  }

  return "";
}

function renderLeftPanelBody() {
  // 1. Teams & Bots card (default V1-style Teams + animated Bots sidebar, resizable vertically)
  const botsBody = `
    <div class="card-row">
      <input id="bot-filter-input" class="filter-input" style="flex:1" type="text" placeholder="Filter teams or bots..." value="${escapeHtml(state.botFilter)}" />
      <button type="button" class="btn btn-sm ${state.botViewMode === "teams" ? "btn-accent" : ""}" id="btn-toggle-bot-view" title="Toggle Grouped by Team vs All Bots">${state.botViewMode === "teams" ? "Teams" : "All"}</button>
      <button type="button" class="btn btn-sm" id="btn-new-team" title="Create a new bot team">+ Team</button>
    </div>
    <div id="bots-list-container" class="sidebar-scroll-list bots-list" title="Drag bottom-right corner to resize taller or shorter">${renderBotsListHtml()}</div>
  `;

  // 2. Projects card (reads ~/Projects folder read-only)
  const projectsBody = `
    <div class="mono" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis" title="${escapeHtml(state.projectsDir)}">${escapeHtml(state.projectsDir)}</div>
    <input id="project-filter-input" class="filter-input" type="text" placeholder="Filter projects..." value="${escapeHtml(state.projectFilter)}" />
    <div id="projects-list-container" class="sidebar-scroll-list projects-list projects-grid">${renderProjectsListHtml()}</div>
  `;

  // 3. Standalone Dual-GPU VRAM Deck card
  const gpuHtml = state.gpus.devices.length
    ? state.gpus.devices
        .map((d) => {
          const used = state.gpus.leases
            .filter((l) => l.gpu_id === d.id)
            .reduce((acc, l) => acc + l.vram_mb, 0);
          const pct = Math.min(100, Math.round((used / Math.max(1, d.total_vram_mb)) * 100));
          const alloc = Math.max(0, d.total_vram_mb - d.reserved_headroom_mb);
          return `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(d.name)}</strong>
                <span class="mono">${d.id}</span>
              </div>
              <div class="card-row mono">
                <span>${used} / ${alloc} MiB allocatable</span>
                <span>${d.total_vram_mb} MiB total</span>
              </div>
              <div class="vram-bar"><div class="vram-fill" style="width:${Math.max(4, pct)}%"></div></div>
            </div>`;
        })
        .join("")
    : `<div class="mono">No GPUs detected.</div>`;

  // 4. Team Inbox & Branches card (collapsed by default when empty)
  const inboxHtml = state.inbox.length
    ? state.inbox
        .slice(0, 6)
        .map(
          (i) => `
          <div class="card">
            <div class="card-row">
              <span>${escapeHtml(i.title)}</span>
              <span class="pill pill-muted">${escapeHtml(i.status)}</span>
            </div>
            ${
              i.status === "running"
                ? `<button type="button" class="btn btn-sm btn-danger" data-stop-branch="${i.ref_id}">Stop Branch</button>`
                : ""
            }
          </div>`
        )
        .join("")
    : `<div class="mono">No active team hand-offs. Use "/delegate &lt;goal&gt;" in Chat.</div>`;

  const hud = state.drive.hud || { active: false, halted: false };
  const driveBadge = hud.active ? "HUD ON" : hud.halted ? "HALTED" : "SAFE";

  const botsBadge = state.teams.length
    ? `${state.teams.length} teams · ${state.bots.length || 1}`
    : `${state.bots.length || 1}`;
  const cardsHtml = [
    renderChiefOfStaffCard(),
    renderFence("bots", "Teams & Bots", botsBadge, botsBody),
    renderFence("projects", "Projects", `${state.projectEntries.length}`, projectsBody),
    renderFence("gpus", "Dual-GPU VRAM Deck", `${state.gpus.devices.length} GPUs`, gpuHtml),
    renderFence("inbox", "Team Inbox & Branches", `${state.inbox.length}`, inboxHtml),
  ].join("");

  return `
    <div class="sidebar-cards">${cardsHtml}</div>
    <div class="sidebar-dock">
      ${renderPopoverHtml()}
      <button type="button" class="btn btn-sm dock-btn ${state.openPopover === "skydive" ? "active" : ""}" data-toggle-popover="skydive">
        <span>⚡ Skydive</span>
        <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${driveBadge}</span>
      </button>
      <button type="button" class="btn btn-sm dock-btn ${state.openPopover === "models" ? "active" : ""}" data-toggle-popover="models">
        <span>⚙ Models (${state.slots.length})</span>
      </button>
      <button type="button" class="btn btn-sm dock-btn ${state.openPopover === "remote" ? "active" : ""}" data-toggle-popover="remote">
        <span>📡 Remote</span>
      </button>
    </div>
  `;
}

let activeAudio = null;
let audioQueue = [];

function stopLocalAudio() {
  audioQueue = [];
  if (activeAudio) {
    try { activeAudio.pause(); } catch (_) {}
    activeAudio = null;
  }
  state.speaking = false;
}

function playNextAudioChunk() {
  if (!audioQueue.length) {
    state.speaking = false;
    activeAudio = null;
    return;
  }
  const next = audioQueue.shift();
  const audio = new Audio(`data:${next.mime_type || "audio/wav"};base64,${next.audio_base64}`);
  activeAudio = audio;
  audio.onended = () => playNextAudioChunk();
  audio.onerror = () => playNextAudioChunk();
  audio.play().catch(() => playNextAudioChunk());
}

async function speakText(text) {
  if (!text || !text.trim()) return;
  stopLocalAudio();
  state.speaking = true;
  try {
    const res = await api("/rpc/v1/voice/speak", {
      method: "POST",
      body: JSON.stringify({ text, bot_id: state.activeBot, interrupt: true }),
    });
    const chunks = res.chunks || [];
    if (!chunks.length) {
      state.speaking = false;
      return;
    }
    audioQueue = chunks;
    playNextAudioChunk();
  } catch (e) {
    state.speaking = false;
    logStage("err", "Voice speak failed: " + e.message);
  }
}

async function interruptVoice() {
  stopLocalAudio();
  try {
    await api("/rpc/v1/voice/interrupt", { method: "POST" });
  } catch (_) {}
}

function renderChatPanelBody() {
  const activeBotObj =
    state.bots.find((b) => b.bot_id === state.activeBot) ||
    { bot_id: state.activeBot, name: state.activeBot, title: "", color: "teal", mark: "cat-head" };
  const activeTeamObj = activeBotObj.team_id
    ? state.teams.find((t) => t.team_id === activeBotObj.team_id)
    : null;

  const msgs = state.messages.length
    ? state.messages
        .map((m, idx) => {
          const traces = (m.tool_trace || [])
            .map((t) => `<span class="tool-badge">⚙ ${escapeHtml(t.tool)} ${t.ok ? "✓" : "✕"}</span>`)
            .join("");
          const usageStr =
            m.usage && (m.usage.prompt_tokens || m.usage.completion_tokens)
              ? `<span class="mono">${m.usage.prompt_tokens}p / ${m.usage.completion_tokens}c</span>`
              : "";
          const speakBtn =
            m.role !== "user"
              ? `<button type="button" class="icon-btn" data-speak-msg="${idx}" title="Speak with local Kokoro/Piper">🔊</button>`
              : "";
          const senderSlug = String(m.sender || "").replace(/^@/, "");
          const senderBot = m.role !== "user"
            ? state.bots.find((b) => b.bot_id === senderSlug) || activeBotObj
            : null;
          const avatarHtml = senderBot
            ? `<span class="catbot-mark-wrap">${renderBotMark(senderBot, 22, "idle", false)}</span>`
            : "";
          return `
          <div class="msg ${m.role === "user" ? "msg-user" : "msg-bot"}" ${senderBot ? `data-cat-follow="1"` : ""}>
            <div class="msg-meta">
              ${avatarHtml}
              <strong>${escapeHtml(m.sender || m.who || m.role)}</strong>
              ${m.slot_id ? `<span class="mono">${escapeHtml(m.slot_id)}</span>` : ""}
              ${usageStr}
              ${speakBtn}
            </div>
            ${traces ? `<div>${traces}</div>` : ""}
            <div style="white-space:pre-wrap">${escapeHtml(m.content || m.text || "")}</div>
            ${(() => {
              const linkedPages = [];
              const seen = new Set();
              const rawText = `${m.content || m.text || ""} ${(m.tool_trace || []).map((t) => t.output_preview || "").join(" ")}`;
              for (const p of state.pages || []) {
                if (!seen.has(p.slug) && (rawText.includes(`/pages/${p.slug}`) || rawText.includes(`"${p.slug}"`))) {
                  seen.add(p.slug);
                  linkedPages.push(p);
                }
              }
              if (!linkedPages.length) return "";
              return `<div style="margin-top:7px;display:flex;gap:6px;flex-wrap:wrap">${linkedPages
                .map((p) => `<button type="button" class="btn btn-sm btn-accent" data-open-stage-page="${escapeHtml(p.slug)}">▶ Open "${escapeHtml(p.title)}" in Stage</button>`)
                .join("")}</div>`;
            })()}
          </div>`;
        })
        .join("")
    : `<div class="mono">Live thread ready for @${escapeHtml(state.activeBot)}. Send a message to chat with your local Ollama model, use <b>/studio &lt;prompt&gt;</b> for live ComfyUI concept art, or <b>/delegate &lt;goal&gt;</b> for team hand-offs.</div>`;

  const botList = state.bots.length ? state.bots : [{ bot_id: "codemonkey", name: "Codemonkey" }];
  const botOpts = botList
    .map((b) => `<option value="${escapeHtml(b.bot_id)}" ${b.bot_id === state.activeBot ? "selected" : ""}>@${escapeHtml(b.bot_id)} — ${escapeHtml(b.name)}</option>`)
    .join("");

  const threadOpts = state.threads.length
    ? state.threads
        .map((t) => `<option value="${escapeHtml(t.thread_id)}" ${t.thread_id === state.activeThreadId ? "selected" : ""}>${escapeHtml(t.title || "Thread")}</option>`)
        .join("")
    : `<option value="">Main Thread</option>`;

  const engId = activeBotObj.engine_id || "ollama";
  const engMeta = state.engines.find((e) => e.id === engId);
  const engLabel = `${engMeta ? engMeta.name : engId}${activeBotObj.model ? ` · ${activeBotObj.model}` : ""}${activeBotObj.effort ? ` (${activeBotObj.effort})` : ""}`;
  const engReady = !engMeta || engMeta.ready;

  const approvalBanner = state.pendingApproval
    ? `<div class="approval-bar">
         <div><strong>Approval needed:</strong> ${escapeHtml(state.pendingApproval.summary)}</div>
         <button class="btn btn-sm btn-accent" id="btn-approve-rule">Allow Always</button>
       </div>`
    : "";

  const authWarnBanner = !engReady && engMeta
    ? `<div class="approval-bar">
         <div><strong>${escapeHtml(engMeta.name)} not ready:</strong> ${escapeHtml(engMeta.status_note)}</div>
         <button type="button" class="btn btn-sm btn-accent" id="btn-fix-engine-auth">Sign In / Set Key</button>
       </div>`
    : "";

  const bannerState = state.sendingChat ? "working" : state.pendingApproval ? "waiting" : "idle";
  const bannerHop = state.justRepliedBot === activeBotObj.bot_id;

  return `
    <div class="chat-bot-banner" data-cat-follow="1">
      <span class="catbot-mark-wrap">${renderBotMark(activeBotObj, 36, bannerState, bannerHop)}</span>
      <div style="flex:1;min-width:0">
        <div style="display:flex;align-items:center;gap:6px;flex-wrap:wrap">
          <strong style="font-size:13.5px">${escapeHtml(activeBotObj.name || activeBotObj.bot_id)}</strong>
          ${activeTeamObj ? `<span class="pill pill-muted">#${escapeHtml(activeTeamObj.name)}</span>` : ""}
          <span class="pill ${engReady ? "pill-ok" : "pill-muted"}" title="Bot's configured AI engine">${escapeHtml(engLabel)}</span>
          <span class="pill pill-muted" title="Approval level">${escapeHtml(activeBotObj.approval_mode || "default")}</span>
        </div>
        <div style="display:flex;gap:5px;align-items:center;flex-wrap:wrap;margin-top:4px">
          <select id="bot-select">${botOpts}</select>
          <select id="thread-select" style="max-width:190px" title="Switch conversation thread">${threadOpts}</select>
          <button type="button" class="btn btn-sm" id="btn-edit-bot" title="Edit bot AI engine, model, approval level, team, mascot, and instructions">✎ Edit Bot &amp; AI</button>
        </div>
      </div>
    </div>
    <div class="card-row" style="flex-wrap:wrap">
      <div style="display:flex;gap:5px;flex-wrap:wrap">
        <button type="button" class="btn btn-sm ${state.autoSpeak ? "btn-accent" : ""}" id="btn-toggle-autospeak" title="Auto-speak replies via local Kokoro/Piper">${state.autoSpeak ? "🔊 Auto" : "🔇 Voice"}</button>
        <button type="button" class="btn btn-sm btn-danger" id="btn-stop-voice" title="Instant barge-in voice stop">■</button>
        <button type="button" class="btn btn-sm" id="btn-new-thread">+ Thread</button>
        <button type="button" class="btn btn-sm" id="btn-undo-turn" title="Undo last turn workspace changes via git checkpoint">↶ Undo</button>
      </div>
    </div>
    ${authWarnBanner}
    ${approvalBanner}
    ${state.liveToolStatus ? `<div class="mono" style="padding:2px 4px;color:var(--accent)">⚙ ${escapeHtml(state.liveToolStatus)}</div>` : ""}
    <div id="chat-stream" class="chat-stream">${msgs}</div>
    <form id="chat-form" class="composer">
      <div class="composer-row">
        <input id="chat-input" type="text" ${state.sendingChat ? "disabled" : ""} placeholder="${state.sendingChat ? `Running on ${engLabel}...` : `Message @${state.activeBot}, /studio <concept>, or /delegate <goal>...`}" />
        ${
          state.sendingChat
            ? `<button type="button" class="btn btn-danger" id="btn-stop-chat">■ Stop</button>`
            : `<button type="submit" class="btn btn-accent">Send</button>`
        }
      </div>
    </form>
  `;
}

function isStudioAsset(a) {
  return String((a && a.producer_id) || "").toLowerCase().includes("studio");
}

function renderArtifactsListHtml() {
  const q = (state.artifactFilter || "").trim().toLowerCase();
  const list = (state.assets || []).filter((a) => {
    if (!q) return true;
    return (
      String(a.filename || "").toLowerCase().includes(q) ||
      String(a.producer_id || "").toLowerCase().includes(q) ||
      String(a.kind || "").toLowerCase().includes(q)
    );
  });
  if (!list.length) {
    return `<div class="mono">${q ? `No artifacts match "${escapeHtml(state.artifactFilter)}".` : "No artifacts saved yet. Images, documents, and renders produced by your bots appear here."}</div>`;
  }
  return list
    .slice(0, 24)
    .map((a) => {
      const kb = Math.max(1, Math.round((a.size_bytes || 0) / 1024));
      const url = `/rpc/v1/assets/${encodeURIComponent(a.asset_id)}/blob`;
      const preview = a.kind === "image"
        ? `<img class="studio-img" src="${url}" alt="${escapeHtml(a.filename)}" loading="lazy" />`
        : `<a class="btn btn-sm" href="${url}" target="_blank" style="align-self:flex-start;text-decoration:none">↗ Open ${escapeHtml(a.kind || "file")}</a>`;
      return `
        <div class="card">
          <div class="card-row">
            <strong style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="${escapeHtml(a.filename)}">${escapeHtml(a.filename)}</strong>
            <div style="display:flex;align-items:center;gap:5px;flex-shrink:0">
              <span class="pill pill-muted">${escapeHtml(a.producer_id || "asset")}</span>
              <span class="mono">${kb} KB</span>
            </div>
          </div>
          ${preview}
        </div>`;
    })
    .join("");
}

function renderStagePanelBody() {
  const studioBadge = state.studioHealth.online ? "ONLINE" : "OFFLINE";
  const tabs = `
    <div class="stage-tabs">
      <button class="btn btn-sm ${state.stageTab === "artifacts" ? "active" : ""}" data-stage-tab="artifacts">Artifacts (${state.assets.length})</button>
      <button class="btn btn-sm ${state.stageTab === "studio" ? "active" : ""}" data-stage-tab="studio">Studio V2 (${studioBadge})</button>
      <button class="btn btn-sm ${state.stageTab === "simulator" ? "active" : ""}" data-stage-tab="simulator">Apps &amp; Games (${state.pages.length})</button>
      <button class="btn btn-sm ${state.stageTab === "skydive" ? "active" : ""}" data-stage-tab="skydive">Skydive View</button>
      <button class="btn btn-sm ${state.stageTab === "channels" ? "active" : ""}" data-stage-tab="channels">Channels (${state.channels.length})</button>
      <button class="btn btn-sm ${state.stageTab === "audit" ? "active" : ""}" data-stage-tab="audit">Audit</button>
      <button class="btn btn-sm" id="btn-focus-stage" title="Swap Artifact Stage into the Center slot">⇄ Center</button>
    </div>`;

  if (state.stageTab === "artifacts") {
    return `
      ${tabs}
      <input id="artifact-filter-input" class="filter-input" type="text" placeholder="Filter artifacts by filename or source..." value="${escapeHtml(state.artifactFilter)}" />
      <div id="artifacts-list-container" style="display:flex;flex-direction:column;gap:8px">${renderArtifactsListHtml()}</div>`;
  }

  if (state.stageTab === "studio") {
    const sh = state.studioHealth;
    const ckpts = (sh.studio && sh.studio.checkpoints) ? sh.studio.checkpoints.join(", ") : "none";
    const critic = (sh.studio && sh.studio.critic_model) ? sh.studio.critic_model : "qwen3-vl:4b-instruct";
    const imgAssets = state.assets.filter((a) => a.kind === "image" && isStudioAsset(a)).slice(0, 6);
    const verdictHtml = state.studioResult && state.studioResult.outcome && state.studioResult.outcome.verdicts
      ? state.studioResult.outcome.verdicts
          .map((v) => `
            <div class="card">
              <div class="card-row">
                <strong>Round ${v.iteration} · VLM Critic Score: ${v.score}/100</strong>
                <span class="pill ${v.passed ? "pill-ok" : "pill-muted"}">${v.passed ? "PASSED" : "ITERATED"}</span>
              </div>
              ${v.issues && v.issues.length ? `<div class="mono">Issues: ${escapeHtml(v.issues.join("; "))}</div>` : ""}
              ${v.prompt_delta ? `<div class="mono">Next tweak: ${escapeHtml(v.prompt_delta)}</div>` : ""}
            </div>`)
          .join("")
      : "";

    const galleryHtml = imgAssets.length
      ? imgAssets
          .map((a) => `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(a.filename)}</strong>
                <span class="mono">${Math.round(a.size_bytes / 1024)} KB</span>
              </div>
              <img class="studio-img" src="/rpc/v1/assets/${a.asset_id}/blob" alt="${escapeHtml(a.filename)}" />
            </div>`)
          .join("")
      : `<div class="mono">No Studio V2 renders yet. Run a concept brief above to generate one!</div>`;

    return `
      ${tabs}
      <div class="card">
        <div class="card-row">
          <strong>Catbot Studio V2 (ComfyUI + Local VLM)</strong>
          <span class="pill ${sh.online ? "pill-ok" : "pill-muted"}">${studioBadge}</span>
        </div>
        <div class="mono">Checkpoints: ${escapeHtml(ckpts)} · Critic: ${escapeHtml(critic)}</div>
        <form id="studio-form" style="display:flex;flex-direction:column;gap:6px;margin-top:4px">
          <input id="studio-prompt" class="filter-input" placeholder="Concept art brief (e.g. bioluminescent cybernetic cat workshop)..." required />
          <div class="card-row">
            <input id="studio-style" class="filter-input" style="flex:1" value="painterly concept art, dramatic volumetric lighting" />
            <select id="studio-rounds" class="btn btn-sm">
              <option value="1" selected>1 round</option>
              <option value="2">2 rounds</option>
              <option value="3">3 rounds</option>
            </select>
            <button type="submit" class="btn btn-sm btn-accent" ${state.producingStudio ? "disabled" : ""}>${state.producingStudio ? "Rendering..." : "▶ Produce"}</button>
          </div>
        </form>
      </div>
      ${verdictHtml}
      ${galleryHtml}`;
  }

  if (state.stageTab === "simulator") {
    const pages = state.pages || [];
    const selectedPage =
      pages.find((p) => p.slug === state.activeStagePageSlug) || null;

    const launcherCards = pages.length
      ? `<div class="stage-apps-list">
           ${pages
             .map((p) => {
               const creator = state.bots.find((b) => b.bot_id === p.bot_id) || {
                 bot_id: p.bot_id,
                 name: p.bot_id,
                 color: "teal",
                 mark: "cat-head",
               };
               const isSelected = selectedPage && selectedPage.slug === p.slug;
               return `
                 <button type="button" class="stage-app-card ${isSelected ? "active" : ""}" data-open-stage-page="${escapeHtml(p.slug)}" data-cat-follow="1" title="Launch ${escapeHtml(p.title)} (/pages/${escapeHtml(p.slug)})">
                   <span class="catbot-mark-wrap">${renderBotMark(creator, 24, "idle", false)}</span>
                   <span class="stage-app-meta">
                     <span class="stage-app-title">${escapeHtml(p.title)}</span>
                     <span class="mono">@${escapeHtml(p.bot_id)} · /pages/${escapeHtml(p.slug)}</span>
                   </span>
                 </button>`;
             })
             .join("")}
         </div>`
      : `<div class="card">
           <strong>No Bot-Built Games or Interactive Apps Yet</strong>
           <div class="mono">Ask any bot to build a game, simulator, or interactive tool (e.g. "Build a playable puzzle game and publish it to the Stage"). When a bot publishes it via <code>page_publish</code>, it appears right here so you can click to launch and play it sandboxed.</div>
         </div>`;

    const runnerHtml = selectedPage
      ? `
        <div class="card-row">
          <strong style="font-size:12.5px">▶ ${escapeHtml(selectedPage.title)} <span class="mono">by @${escapeHtml(selectedPage.bot_id)}</span></strong>
          <div style="display:flex;gap:5px">
            <button type="button" class="btn btn-sm" id="btn-reload-sim">↻ Restart</button>
            <a class="btn btn-sm" href="/pages/${encodeURIComponent(selectedPage.slug)}" target="_blank" style="text-decoration:none">↗ Pop Out</a>
            <button type="button" class="btn btn-sm" id="btn-close-stage-app" title="Close running build">✕</button>
          </div>
        </div>
        <iframe id="stage-iframe" class="sim-frame" sandbox="allow-scripts" src="/pages/${encodeURIComponent(selectedPage.slug)}?v=${state.stageFrameNonce}"></iframe>
        <div id="stage-console-box" class="console-box">
          ${state.stageConsole.map((l) => `<div class="console-line">${escapeHtml(l)}</div>`).join("")}
        </div>`
      : "";

    return `
      ${tabs}
      ${launcherCards}
      ${runnerHtml}`;
  }

  if (state.stageTab === "skydive") {
    const hud = state.drive.hud || { active: false, halted: false, intent: "" };
    const dt = state.driveTargets || {};
    const displays = (dt.kde_wayland_live && dt.kde_wayland_live.displays) ? dt.kde_wayland_live.displays : [];
    const dispHtml = displays.length
      ? displays.map((d) => `<div class="mono">Display #${d.display_id}: ${d.logical_width}×${d.logical_height} @ (${d.offset_x},${d.offset_y}) scale ${d.scale_factor}x</div>`).join("")
      : `<div class="mono">No live KDE displays probed.</div>`;
    const dockerLine = dt.docker_sandbox
      ? `Docker: available=${dt.docker_sandbox.docker_available} · container=${dt.docker_sandbox.container_state}`
      : "Docker target unavailable";
    const frameHtml = state.driveFrame && state.driveFrame.data_url
      ? `<img class="studio-img" src="${state.driveFrame.data_url}" alt="Skydive live frame" />
         <div class="mono">Frame #${state.driveFrame.seq} · ${state.driveFrame.width || "?"}×${state.driveFrame.height || "?"} · changed=${state.driveFrame.changed}</div>`
      : `<div class="mono">Start a Local Skydive session and click "📷 Capture Frame" to inspect a gated live snapshot (strictly enforces Kill Switch &amp; blocked_apps).</div>`;
    return `
      ${tabs}
      <div class="card">
        <div class="card-row">
          <strong>Live Skydive Viewport</strong>
          <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${hud.active ? "HUD ON" : "SAFE"}</span>
        </div>
        ${dispHtml}
        <div class="mono">${escapeHtml(dockerLine)}</div>
        <div class="card-row">
          <button type="button" class="btn btn-sm btn-accent" id="btn-stage-capture">📷 Capture Frame</button>
          <button type="button" class="btn btn-sm btn-danger" id="btn-stage-halt">■ Kill Switch (Esc×2)</button>
        </div>
      </div>
      <div class="card">${frameHtml}</div>`;
  }

  if (state.stageTab === "channels") {
    const chList = state.channels.length
      ? state.channels
          .map(
            (c) => `
            <div class="card">
              <div class="card-row">
                <strong>#${escapeHtml(c.name)}</strong>
                <span class="pill ${c.burst_mode ? "pill-ok" : "pill-muted"}">${c.burst_mode ? "BURST ON" : "STANDARD"}</span>
              </div>
              <div class="mono">${escapeHtml(c.topic || "No topic")}</div>
              <div class="card-row">
                <input class="filter-input" style="flex:1" placeholder="Post to #${escapeHtml(c.name)}..." data-ch-msg-input="${escapeHtml(c.id)}" />
                <button type="button" class="btn btn-sm btn-accent" data-ch-post="${escapeHtml(c.id)}">Send</button>
              </div>
            </div>`
          )
          .join("")
      : `<div class="mono">No team channels yet. Create one below (enable Burst Mode for parallel bot fan-out!).</div>`;
    return `
      ${tabs}
      <div class="card">
        <strong>Create Team Channel</strong>
        <form id="channel-create-form" style="display:flex;flex-direction:column;gap:6px;margin-top:4px">
          <div class="card-row">
            <input id="ch-name" class="filter-input" style="flex:1" placeholder="e.g. architecture" required />
            <label class="check-chip"><input type="checkbox" id="ch-burst" checked />Burst Mode</label>
          </div>
          <div class="card-row">
            <input id="ch-topic" class="filter-input" style="flex:1" placeholder="Channel topic..." />
            <button type="submit" class="btn btn-sm btn-accent">+ Create</button>
          </div>
        </form>
      </div>
      ${chList}
      <div class="card">
        <div class="card-row">
          <strong>Automation &amp; Cloud Escalation</strong>
          <span class="mono">triggers=${state.triggers.length} · jobs=${state.jobs.length} · cloud=${state.cloudSlots.length}</span>
        </div>
        <div class="mono">Background scheduler ticks every 15s and listens to FoundationEvent topics automatically.</div>
      </div>`;
  }

  const auditRows = state.audit.length
    ? state.audit
        .map(
          (a) => `
          <div class="card">
            <div class="card-row"><strong>${escapeHtml(a.bot_id)} · ${escapeHtml(a.action_kind)}</strong><span class="pill pill-muted">${escapeHtml(a.decision)}</span></div>
            <div class="mono">${escapeHtml(a.summary)}</div>
          </div>`
        )
        .join("")
    : `<div class="mono">Append-only audit log has 0 entries yet.</div>`;
  return `${tabs}<div style="display:flex;flex-direction:column;gap:7px">${auditRows}</div>`;
}

const PANEL_META = {
  left_sidebar: { title: "Workspace", icon: "⊞", bodyClass: "sidebar-layout", render: renderLeftPanelBody },
  chat: { title: "Team Chat Stream", icon: "◈", bodyClass: "", render: renderChatPanelBody },
  artifact_stage: { title: "Artifact & Simulator Stage", icon: "◧", bodyClass: "", render: renderStagePanelBody },
};

function renderWorkspace() {
  const grid = document.getElementById("workspace-grid");
  const { order, widths } = state.layout;
  const openIndices = order.map((r, i) => (state.minimizedPanels.has(r) ? -1 : i)).filter((i) => i >= 0);
  const openWeightSum = openIndices.reduce((acc, i) => acc + widths[i], 0) || 1;
  let html = "";

  order.forEach((role, idx) => {
    const meta = PANEL_META[role];
    const minimized = state.minimizedPanels.has(role);
    const flexStyle = minimized
      ? ""
      : openIndices.length === 3
        ? `flex: 0 0 calc(${(widths[idx] * 100).toFixed(2)}% - 8px)`
        : `flex: ${(widths[idx] / openWeightSum).toFixed(4)} 1 0%`;
    html += `
      <section class="panel ${minimized ? "minimized" : ""}" data-panel-role="${role}" data-slot="${idx}" style="${flexStyle}">
        <div class="panel-head" draggable="true" data-drag-role="${role}" title="${minimized ? "Click to restore panel" : "Drag header onto another panel to swap positions"}">
          <span class="panel-title"><span>${meta.icon}</span> ${meta.title}</span>
          <div class="panel-head-actions">
            <button type="button" class="icon-btn panel-move-btn" data-move-panel-left="${idx}" ${idx === 0 ? "disabled" : ""} title="Move panel left">←</button>
            <button type="button" class="icon-btn panel-move-btn" data-move-panel-right="${idx}" ${idx === order.length - 1 ? "disabled" : ""} title="Move panel right">→</button>
            <span class="mono panel-head-meta">${Math.round(widths[idx] * 100)}%</span>
            <button type="button" class="icon-btn" data-minimize-panel="${role}" title="${minimized ? "Restore panel" : "Minimize panel to give others more room"}">${minimized ? "⊞" : "⊟"}</button>
          </div>
        </div>
        <div class="panel-body ${meta.bodyClass}">${meta.render()}</div>
      </section>
    `;
    if (idx < 2) {
      html += `<div class="resizer" data-resize-left="${idx}" title="Drag to resize windows · Double-click to equalize"></div>`;
    }
  });

  grid.innerHTML = html;
  const chatStream = document.getElementById("chat-stream");
  if (chatStream) chatStream.scrollTop = chatStream.scrollHeight;
  bindWorkspaceEvents();
  initMascotEngines();
  if (window.__paintCatbotRobots) window.__paintCatbotRobots();
}

async function openProjectFolder(name, rootPath) {
  const res = await api("/rpc/v1/projects", {
    method: "POST",
    body: JSON.stringify({
      name,
      root_path: rootPath,
      doc_standard: {
        standard_name: "VaultCodex-STE",
        spec_rel_path: "docs/SPEC.md",
        index_rel_path: "docs/INDEX.md",
        enforce_ste: true,
      },
    }),
  });
  return res.project;
}

async function loadActiveBotThread() {
  try {
    const res = await api(`/rpc/v1/bots/${encodeURIComponent(state.activeBot)}/threads`);
    state.threads = res.threads || [];
    if (state.threads.length) {
      if (!state.activeThreadId || !state.threads.some((t) => t.thread_id === state.activeThreadId)) {
        state.activeThreadId = state.threads[0].thread_id;
      }
      const mRes = await api(`/rpc/v1/threads/${state.activeThreadId}/messages`);
      state.messages = mRes.messages || [];
    } else {
      state.activeThreadId = null;
      state.messages = [];
    }
  } catch (e) {
    logStage("err", "Thread load failed: " + e.message);
  }
}

async function runStudioConcept(promptGoal, styleNotes, maxIterations) {
  state.producingStudio = true;
  state.stageTab = "studio";
  renderWorkspace();
  try {
    const res = await api("/rpc/v1/studio/produce", {
      method: "POST",
      body: JSON.stringify({
        title: promptGoal.slice(0, 48),
        prompt_goal: promptGoal,
        style_notes: styleNotes,
        max_iterations: maxIterations,
      }),
    });
    state.studioResult = res;
    logStage("log", `Studio V2 finished ${res.outcome.iterations_run} round(s), best score ${res.outcome.best_score}/100.`);
    await refreshAll();
  } catch (err) {
    logStage("err", "Studio V2 error: " + err.message);
    alert("Studio V2 error: " + err.message);
  } finally {
    state.producingStudio = false;
    renderWorkspace();
  }
}

function bindBotRowEvents() {
  document.querySelectorAll("[data-toggle-team]").forEach((head) => {
    head.addEventListener("click", () => {
      const tid = head.dataset.toggleTeam;
      if (state.collapsedTeams.has(tid)) state.collapsedTeams.delete(tid);
      else state.collapsedTeams.add(tid);
      const box = document.getElementById("bots-list-container");
      if (box) {
        box.innerHTML = renderBotsListHtml();
        bindBotRowEvents();
        if (window.__paintCatbotRobots) window.__paintCatbotRobots();
      }
    });
  });

  document.querySelectorAll("[data-select-bot]").forEach((btn) => {
    if (btn.dataset.boundSelect) return;
    btn.dataset.boundSelect = "1";
    btn.addEventListener("click", async () => {
      state.activeBot = btn.dataset.selectBot;
      state.activeThreadId = null;
      await loadActiveBotThread();
      renderWorkspace();
    });
  });
}

function bindProjectRowEvents() {
  document.querySelectorAll("[data-toggle-project]").forEach((head) => {
    head.addEventListener("click", () => {
      const path = head.dataset.toggleProject;
      if (state.expandedProjects.has(path)) state.expandedProjects.delete(path);
      else state.expandedProjects.add(path);
      const box = document.getElementById("projects-list-container");
      if (box) {
        box.innerHTML = renderProjectsListHtml();
        bindProjectRowEvents();
      }
    });
  });

  document.querySelectorAll("[data-open-folder-path]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        await openProjectFolder(btn.dataset.openFolderName, btn.dataset.openFolderPath);
        await refreshAll();
      } catch (e) {
        logStage("err", "Open project failed: " + e.message);
      }
    });
  });

  document.querySelectorAll("[data-owner-proj]").forEach((cb) => {
    cb.addEventListener("change", async () => {
      let pid = cb.dataset.ownerProj;
      const owner = { kind: cb.dataset.ownerKind, id: cb.dataset.ownerId };
      try {
        if (!pid) {
          const opened = await openProjectFolder(cb.dataset.ownerName, cb.dataset.ownerPath);
          pid = opened.project_id;
        }
        await api(`/rpc/v1/projects/${pid}/owners`, {
          method: "POST",
          body: JSON.stringify({ owner, assigned: cb.checked }),
        });
        await refreshAll();
      } catch (e) {
        logStage("err", e.message);
      }
    });
  });

  document.querySelectorAll("[data-add-task]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const pid = btn.dataset.addTask;
      const input = document.querySelector(`[data-task-input="${pid}"]`);
      if (!input || !input.value.trim()) return;
      try {
        await api(`/rpc/v1/projects/${pid}/tasks`, {
          method: "POST",
          body: JSON.stringify({ title: input.value.trim(), assigned_bot: state.activeBot }),
        });
        input.value = "";
        await refreshAll();
      } catch (e) {
        logStage("err", e.message);
      }
    });
  });
}

function bindWorkspaceEvents() {
  document.querySelectorAll("[data-drag-role]").forEach((head) => {
    head.addEventListener("dragstart", () => { state.dragPanelRole = head.dataset.dragRole; });
  });
  document.querySelectorAll(".panel").forEach((panel) => {
    panel.addEventListener("dragover", (e) => { e.preventDefault(); panel.classList.add("drag-over"); });
    panel.addEventListener("dragleave", () => panel.classList.remove("drag-over"));
    panel.addEventListener("drop", (e) => {
      e.preventDefault();
      panel.classList.remove("drag-over");
      const target = panel.dataset.panelRole;
      if (state.dragPanelRole && target && state.dragPanelRole !== target) {
        swapRoles(state.dragPanelRole, target);
      }
      state.dragPanelRole = null;
    });
  });

  document.querySelectorAll("[data-move-panel-left]").forEach((btn) => {
    btn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const idx = Number(btn.dataset.movePanelLeft);
      if (idx > 0) swapSlots(idx - 1, idx);
    });
  });

  document.querySelectorAll("[data-move-panel-right]").forEach((btn) => {
    btn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const idx = Number(btn.dataset.movePanelRight);
      if (idx < state.layout.order.length - 1) swapSlots(idx, idx + 1);
    });
  });

  document.querySelectorAll("[data-minimize-panel]").forEach((btn) => {
    btn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      const role = btn.dataset.minimizePanel;
      if (state.minimizedPanels.has(role)) {
        state.minimizedPanels.delete(role);
      } else if (state.minimizedPanels.size < 2) {
        state.minimizedPanels.add(role);
      }
      renderWorkspace();
    });
  });

  document.querySelectorAll(".panel.minimized .panel-head").forEach((head) => {
    head.addEventListener("click", () => {
      const role = head.dataset.dragRole;
      if (role && state.minimizedPanels.has(role)) {
        state.minimizedPanels.delete(role);
        renderWorkspace();
      }
    });
  });

  const resizeHud = document.getElementById("resize-hud");
  const showResizeHud = () => {
    if (!resizeHud) return;
    const p = state.layout.widths.map((w) => `${Math.round(w * 100)}%`).join("  |  ");
    resizeHud.textContent = `Window widths: ${p}`;
    resizeHud.classList.remove("hidden");
  };

  document.querySelectorAll(".resizer").forEach((bar) => {
    bar.addEventListener("dblclick", () => {
      state.minimizedPanels.clear();
      state.layout.widths = [0.3333, 0.3334, 0.3333];
      renderWorkspace();
      persistLayout();
    });

    bar.addEventListener("pointerdown", (ev) => {
      ev.preventDefault();
      state.minimizedPanels.clear();
      const leftIdx = Number(bar.dataset.resizeLeft);
      const rightIdx = leftIdx + 1;
      const startX = ev.clientX;
      const totalW = document.getElementById("workspace-grid").clientWidth || 1200;
      const startWidths = [...state.layout.widths];
      bar.classList.add("active");
      document.body.classList.add("is-resizing");
      try { bar.setPointerCapture(ev.pointerId); } catch (_) {}
      showResizeHud();

      const onMove = (m) => {
        const dx = (m.clientX - startX) / totalW;
        let wL = startWidths[leftIdx] + dx;
        let wR = startWidths[rightIdx] - dx;
        if (wL < 0.12) { wR -= 0.12 - wL; wL = 0.12; }
        if (wR < 0.12) { wL -= 0.12 - wR; wR = 0.12; }
        state.layout.widths[leftIdx] = wL;
        state.layout.widths[rightIdx] = wR;
        document.querySelectorAll(".panel").forEach((p, i) => {
          p.style.flex = `0 0 calc(${(state.layout.widths[i] * 100).toFixed(2)}% - 8px)`;
          const badge = p.querySelector(".panel-head-meta");
          if (badge) badge.textContent = `${Math.round(state.layout.widths[i] * 100)}%`;
        });
        showResizeHud();
      };
      const onUp = (u) => {
        bar.classList.remove("active");
        document.body.classList.remove("is-resizing");
        if (resizeHud) resizeHud.classList.add("hidden");
        try { bar.releasePointerCapture(u.pointerId); } catch (_) {}
        bar.removeEventListener("pointermove", onMove);
        bar.removeEventListener("pointerup", onUp);
        bar.removeEventListener("pointercancel", onUp);
        persistLayout();
      };
      bar.addEventListener("pointermove", onMove);
      bar.addEventListener("pointerup", onUp);
      bar.addEventListener("pointercancel", onUp);
    });
  });

  const toggleBotViewBtn = document.getElementById("btn-toggle-bot-view");
  if (toggleBotViewBtn) {
    toggleBotViewBtn.addEventListener("click", () => {
      state.botViewMode = state.botViewMode === "teams" ? "all" : "teams";
      renderWorkspace();
    });
  }

  const newTeamBtn = document.getElementById("btn-new-team");
  if (newTeamBtn) {
    newTeamBtn.addEventListener("click", () => {
      const chiefSel = document.getElementById("team-edit-chief");
      chiefSel.innerHTML = `<option value="">(no chief)</option>` + state.bots
        .map((b) => `<option value="${escapeHtml(b.bot_id)}">${escapeHtml(b.name || b.bot_id)}</option>`)
        .join("");
      const colorSel = document.getElementById("team-edit-color");
      colorSel.innerHTML = Object.keys(IDENTITY_COLORS)
        .map((c) => `<option value="${c}">${c}</option>`)
        .join("");
      document.getElementById("team-modal").classList.remove("hidden");
    });
  }

  const toggleChiefBtn = document.getElementById("btn-toggle-chief-picker");
  if (toggleChiefBtn) {
    toggleChiefBtn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      state.collapsedFences.delete("chief");
      state.editingChief = !state.editingChief;
      renderWorkspace();
    });
  }

  const closeChiefBtn = document.getElementById("btn-close-chief-picker");
  if (closeChiefBtn) {
    closeChiefBtn.addEventListener("click", () => {
      state.editingChief = false;
      renderWorkspace();
    });
  }

  const chiefSelect = document.getElementById("chief-bot-select");
  if (chiefSelect) {
    chiefSelect.addEventListener("change", async () => {
      const nextId = chiefSelect.value || null;
      try {
        const res = await api("/rpc/v1/chief", {
          method: "PUT",
          body: JSON.stringify({ bot_id: nextId }),
        });
        state.chiefBotId = res.chief_bot_id || null;
        state.editingChief = false;
        renderWorkspace();
      } catch (e) {
        alert("Could not update Chief of Staff: " + e.message);
      }
    });
  }

  document.querySelectorAll("[data-toggle-fence]").forEach((el) => {
    el.addEventListener("click", () => {
      const id = el.dataset.toggleFence;
      if (id === "inbox") state.inboxUserToggled = true;
      if (state.collapsedFences.has(id)) state.collapsedFences.delete(id);
      else state.collapsedFences.add(id);
      renderWorkspace();
    });
  });

  // Search filters update only the inner list DOM so typing keeps focus seamlessly.
  const botFilterInput = document.getElementById("bot-filter-input");
  if (botFilterInput) {
    botFilterInput.addEventListener("input", () => {
      state.botFilter = botFilterInput.value;
      const box = document.getElementById("bots-list-container");
      if (box) {
        box.innerHTML = renderBotsListHtml();
        bindBotRowEvents();
      }
    });
  }

  const projFilterInput = document.getElementById("project-filter-input");
  if (projFilterInput) {
    projFilterInput.addEventListener("input", () => {
      state.projectFilter = projFilterInput.value;
      const box = document.getElementById("projects-list-container");
      if (box) {
        box.innerHTML = renderProjectsListHtml();
        bindProjectRowEvents();
      }
    });
  }

  bindBotRowEvents();
  bindProjectRowEvents();

  // Pinned bottom dock pop-out toggles
  document.querySelectorAll("[data-toggle-popover]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = btn.dataset.togglePopover;
      state.openPopover = state.openPopover === target ? null : target;
      renderWorkspace();
    });
  });
  document.querySelectorAll("[data-close-popover]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.openPopover = null;
      renderWorkspace();
    });
  });

  const discoverBtn = document.getElementById("btn-discover-models");
  if (discoverBtn) {
    discoverBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/infer/discover", { method: "POST", body: JSON.stringify({}) });
        logStage("log", `Discovered ${res.discovered} local Ollama models from ${res.endpoint}.`);
        await refreshAll();
      } catch (e) {
        alert("Could not discover Ollama models: " + e.message);
      }
    });
  }

  const pairBtn = document.getElementById("btn-create-pair-code");
  if (pairBtn) {
    pairBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/devices/pairing", { method: "POST" });
        state.lastPairingCode = res.pairing;
        renderWorkspace();
      } catch (e) {
        alert("Could not create pairing code (Home Door only): " + e.message);
      }
    });
  }

  document.querySelectorAll("[data-unpair-device]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      await api(`/rpc/v1/devices/${btn.dataset.unpairDevice}/unpair`, { method: "POST" });
      await refreshAll();
    });
  });

  const histBtn = document.getElementById("btn-import-v1-history");
  if (histBtn) {
    histBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/bots/import-v1-history", { method: "POST", body: JSON.stringify({}) });
        const s = res.summary;
        logStage("log", `Imported V1 history: ${s.threads_imported} threads, ${s.messages_imported} messages, ${s.attachments_imported} attachments.`);
        alert(`V1 History Import complete:\n• Threads: ${s.threads_imported} new (${s.threads_skipped_existing} existing)\n• Messages: ${s.messages_imported} new\n• Attachments: ${s.attachments_imported}/${s.attachments_found}`);
        await refreshAll();
      } catch (e) {
        alert("Could not import V1 history: " + e.message);
      }
    });
  }

  document.querySelectorAll("[data-stop-branch]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      await api(`/rpc/v1/team/branches/${btn.dataset.stopBranch}/stop`, { method: "POST" });
      await refreshAll();
    });
  });

  const driveStart = document.getElementById("btn-drive-start");
  if (driveStart) {
    driveStart.addEventListener("click", async () => {
      await api("/rpc/v1/drive/start", {
        method: "POST",
        body: JSON.stringify({
          bot_id: state.activeBot,
          target: "virtual_desktop",
          scope: { kind: "virtual_sandbox", container_name: "catbot-sandbox" },
          intent: "Interactive Local Skydive preview",
        }),
      });
      await refreshAll();
    });
  }
  const driveHalt = document.getElementById("btn-drive-halt");
  if (driveHalt) {
    driveHalt.addEventListener("click", async () => {
      await api("/rpc/v1/drive/halt", { method: "POST", body: JSON.stringify({ reason: "UI Kill Switch" }) });
      await refreshAll();
    });
  }
  const driveSteer = document.getElementById("btn-drive-steer");
  if (driveSteer) {
    driveSteer.addEventListener("click", async () => {
      const inp = document.getElementById("drive-steer-input");
      if (!inp || !inp.value.trim()) return;
      await api("/rpc/v1/drive/steer", { method: "POST", body: JSON.stringify({ text: inp.value.trim(), source: "ui-steer" }) });
      inp.value = "";
      await refreshAll();
    });
  }

  document.querySelectorAll("[data-stage-tab]").forEach((b) => {
    b.addEventListener("click", () => { state.stageTab = b.dataset.stageTab; renderWorkspace(); });
  });
  const artFilterInput = document.getElementById("artifact-filter-input");
  if (artFilterInput) {
    artFilterInput.addEventListener("input", () => {
      state.artifactFilter = artFilterInput.value;
      const box = document.getElementById("artifacts-list-container");
      if (box) box.innerHTML = renderArtifactsListHtml();
    });
  }
  const focusBtn = document.getElementById("btn-focus-stage");
  if (focusBtn) focusBtn.addEventListener("click", () => swapRoles("chat", "artifact_stage"));
  const reloadSim = document.getElementById("btn-reload-sim");
  if (reloadSim) {
    reloadSim.addEventListener("click", () => {
      state.stageFrameNonce += 1;
      renderWorkspace();
    });
  }
  const closeStageApp = document.getElementById("btn-close-stage-app");
  if (closeStageApp) {
    closeStageApp.addEventListener("click", () => {
      state.activeStagePageSlug = null;
      renderWorkspace();
    });
  }
  document.querySelectorAll("[data-open-stage-page]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.activeStagePageSlug = btn.dataset.openStagePage;
      state.stageTab = "simulator";
      state.stageFrameNonce += 1;
      state.minimizedPanels.delete("artifact_stage");
      renderWorkspace();
    });
  });

  const studioForm = document.getElementById("studio-form");
  if (studioForm) {
    studioForm.addEventListener("submit", async (e) => {
      e.preventDefault();
      const promptGoal = document.getElementById("studio-prompt").value.trim();
      const styleNotes = document.getElementById("studio-style").value.trim();
      const rounds = Number(document.getElementById("studio-rounds").value) || 1;
      if (!promptGoal) return;
      await runStudioConcept(promptGoal, styleNotes, rounds);
    });
  }

  const botSel = document.getElementById("bot-select");
  if (botSel) {
    botSel.addEventListener("change", async () => {
      state.activeBot = botSel.value;
      state.activeThreadId = null;
      await loadActiveBotThread();
      renderWorkspace();
    });
  }

  const threadSel = document.getElementById("thread-select");
  if (threadSel) {
    threadSel.addEventListener("change", async () => {
      state.activeThreadId = threadSel.value || null;
      await loadActiveBotThread();
      renderWorkspace();
    });
  }

  const stopChatBtn = document.getElementById("btn-stop-chat");
  if (stopChatBtn) {
    stopChatBtn.addEventListener("click", async () => {
      try {
        await api("/rpc/v1/chat/stop", { method: "POST", body: JSON.stringify({ bot_id: state.activeBot }) });
        logStage("log", `Stop requested for @${state.activeBot}`);
      } catch (_) {}
    });
  }

  const undoBtn = document.getElementById("btn-undo-turn");
  if (undoBtn) {
    undoBtn.addEventListener("click", async () => {
      if (!state.activeThreadId) return;
      try {
        const res = await api(`/rpc/v1/threads/${encodeURIComponent(state.activeThreadId)}/undo`, { method: "POST" });
        logStage("log", `Restored checkpoint ${res.restored.before_commit.slice(0, 8)} in ${res.restored.workspace_dir}`);
        alert(`Restored workspace checkpoint ${res.restored.before_commit.slice(0, 8)}.`);
      } catch (e) {
        alert("Undo unavailable: " + e.message);
      }
    });
  }

  const fixAuthBtn = document.getElementById("btn-fix-engine-auth");
  if (fixAuthBtn) {
    fixAuthBtn.addEventListener("click", () => openEnginesModal());
  }

  const editBotBtn = document.getElementById("btn-edit-bot");
  if (editBotBtn) {
    editBotBtn.addEventListener("click", () => {
      const bot = state.bots.find((b) => b.bot_id === state.activeBot);
      if (!bot) return;
      document.getElementById("bot-edit-id").value = bot.bot_id;
      document.getElementById("bot-edit-name").value = bot.name || bot.bot_id;
      document.getElementById("bot-edit-title").value = bot.title || "";
      document.getElementById("bot-edit-color").value = bot.color || "teal";
      document.getElementById("bot-edit-mark").value = bot.mark || "cat-head";
      document.getElementById("bot-edit-model").value = bot.model || "";
      document.getElementById("bot-edit-effort").value = bot.effort || "";
      document.getElementById("bot-edit-approval").value = bot.approval_mode || "default";
      document.getElementById("bot-edit-workspace").value = bot.workspace_dir || "";
      document.getElementById("bot-edit-instructions").value = bot.instructions || "";

      const engSel = document.getElementById("bot-edit-engine");
      const groups = ["Signed in with an account", "API keys", "On this computer"];
      engSel.innerHTML = groups
        .map((heading) => {
          const items = state.engines.filter((e) => e.group_heading === heading);
          if (!items.length) return "";
          const opts = items
            .map((e) => `<option value="${escapeHtml(e.id)}" ${e.id === (bot.engine_id || "ollama") ? "selected" : ""}>${escapeHtml(e.name)}${e.ready ? " ✓" : ""}</option>`)
            .join("");
          return `<optgroup label="${escapeHtml(heading)}">${opts}</optgroup>`;
        })
        .join("");

      const fillModels = () => {
        const chosen = state.engines.find((e) => e.id === engSel.value);
        const dl = document.getElementById("bot-model-suggestions");
        dl.innerHTML = ((chosen && chosen.models) || [])
          .filter((m) => m.id)
          .map((m) => `<option value="${escapeHtml(m.id)}">${escapeHtml(m.label)}</option>`)
          .join("");
      };
      engSel.onchange = fillModels;
      fillModels();

      const teamSel = document.getElementById("bot-edit-team");
      teamSel.innerHTML = `<option value="">(unassigned)</option>` + state.teams
        .map((t) => `<option value="${escapeHtml(t.team_id)}" ${t.team_id === bot.team_id ? "selected" : ""}>${escapeHtml(t.name)}</option>`)
        .join("");
      renderBotLookPickers(bot);
      document.getElementById("bot-modal").classList.remove("hidden");
    });
  }

  const autoSpeakBtn = document.getElementById("btn-toggle-autospeak");
  if (autoSpeakBtn) {
    autoSpeakBtn.addEventListener("click", () => {
      state.autoSpeak = !state.autoSpeak;
      renderWorkspace();
    });
  }

  const stopVoiceBtn = document.getElementById("btn-stop-voice");
  if (stopVoiceBtn) {
    stopVoiceBtn.addEventListener("click", () => interruptVoice());
  }

  document.querySelectorAll("[data-speak-msg]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const idx = Number(btn.dataset.speakMsg);
      const m = state.messages[idx];
      if (m) speakText(m.content || m.text || "");
    });
  });

  const stageCap = document.getElementById("btn-stage-capture");
  if (stageCap) {
    stageCap.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/drive/frame");
        state.driveFrame = res.frame;
        renderWorkspace();
      } catch (e) {
        alert("Capture blocked or unavailable: " + e.message);
      }
    });
  }
  const stageHalt = document.getElementById("btn-stage-halt");
  if (stageHalt) {
    stageHalt.addEventListener("click", async () => {
      await api("/rpc/v1/drive/halt", { method: "POST", body: JSON.stringify({ reason: "Stage Kill Switch" }) });
      await refreshAll();
    });
  }

  const chForm = document.getElementById("channel-create-form");
  if (chForm) {
    chForm.addEventListener("submit", async (e) => {
      e.preventDefault();
      const name = document.getElementById("ch-name").value.trim();
      const topic = document.getElementById("ch-topic").value.trim();
      const burst_mode = document.getElementById("ch-burst").checked;
      if (!name) return;
      try {
        const created = await api("/rpc/v1/channels", {
          method: "POST",
          body: JSON.stringify({ name, topic, burst_mode }),
        });
        // Add active bot automatically so Burst Mode works immediately.
        await api(`/rpc/v1/channels/${encodeURIComponent(created.channel.id)}/members`, {
          method: "POST",
          body: JSON.stringify({ bot_id: state.activeBot }),
        });
        await refreshAll();
      } catch (err) {
        alert("Could not create channel: " + err.message);
      }
    });
  }

  document.querySelectorAll("[data-ch-post]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const cid = btn.dataset.chPost;
      const inp = document.querySelector(`[data-ch-msg-input="${cid}"]`);
      if (!inp || !inp.value.trim()) return;
      try {
        const res = await api(`/rpc/v1/channels/${encodeURIComponent(cid)}/messages`, {
          method: "POST",
          body: JSON.stringify({ sender_id: "moo", sender_is_bot: false, body: inp.value.trim() }),
        });
        inp.value = "";
        logStage("log", `Posted to channel; Burst Mode dispatched ${res.dispatched} bot envelope(s).`);
        await refreshAll();
      } catch (err) {
        alert("Channel post error: " + err.message);
      }
    });
  });

  const slotSel = document.getElementById("slot-select");
  if (slotSel) {
    slotSel.addEventListener("change", () => { state.activeSlot = slotSel.value; });
  }

  const newThreadBtn = document.getElementById("btn-new-thread");
  if (newThreadBtn) {
    newThreadBtn.addEventListener("click", async () => {
      const res = await api(`/rpc/v1/bots/${encodeURIComponent(state.activeBot)}/threads`, {
        method: "POST",
        body: JSON.stringify({ title: "New Thread " + new Date().toLocaleTimeString() }),
      });
      state.activeThreadId = res.thread.thread_id;
      await loadActiveBotThread();
      renderWorkspace();
    });
  }

  const approveBtn = document.getElementById("btn-approve-rule");
  if (approveBtn && state.pendingApproval) {
    approveBtn.addEventListener("click", async () => {
      await api("/rpc/v1/approvals/grant", {
        method: "POST",
        body: JSON.stringify({
          bot_id: state.pendingApproval.bot_id,
          action_kind: state.pendingApproval.action_kind,
        }),
      });
      state.pendingApproval = null;
      await refreshAll();
    });
  }

  const chatForm = document.getElementById("chat-form");
  if (chatForm) {
    chatForm.addEventListener("submit", async (e) => {
      e.preventDefault();
      const input = document.getElementById("chat-input");
      const text = input.value.trim();
      if (!text || state.sendingChat) return;
      input.value = "";

      if (text.startsWith("/studio ")) {
        const promptGoal = text.slice("/studio ".length).trim();
        await runStudioConcept(promptGoal, "cinematic concept art, rich lighting", 1);
        return;
      }

      if (text.startsWith("/delegate ")) {
        const goal = text.slice("/delegate ".length).trim();
        const target = state.activeBot === "codemonkey" ? "palette" : "codemonkey";
        await api("/rpc/v1/team/dispatch", {
          method: "POST",
          body: JSON.stringify({
            kind: "delegate",
            task_id: crypto.randomUUID(),
            from_bot: state.activeBot,
            to_bot: target,
            goal,
            context_slice: { source: "ui-shell" },
            max_steps: 4,
          }),
        });
        await refreshAll();
        return;
      }

      state.sendingChat = true;
      state.messages.push({ role: "user", sender: "You", content: text });
      renderWorkspace();
      try {
        const res = await api("/rpc/v1/chat/send", {
          method: "POST",
          body: JSON.stringify({
            bot_id: state.activeBot,
            thread_id: state.activeThreadId,
            text,
          }),
        });
        state.activeThreadId = res.outcome.thread_id;
        state.pendingApproval = res.outcome.pending_approval || null;
        state.justRepliedBot = state.activeBot;
        setTimeout(() => { state.justRepliedBot = null; }, 1200);
        if (state.autoSpeak && res.outcome.reply && res.outcome.reply.content) {
          speakText(res.outcome.reply.content);
        }
        await loadActiveBotThread();
        await refreshAll();
      } catch (err) {
        state.messages.push({ role: "assistant", sender: "System", content: "Error: " + err.message });
      } finally {
        state.sendingChat = false;
        state.liveToolStatus = "";
        renderWorkspace();
      }
    });
  }
}

async function refreshAll() {
  try {
    const [health, bricks, gpus, slotsRes, botsRes, chiefRes, teamsRes, enginesRes, osCapRes, toolsRes, folderRes, inbox, audit, layoutRes, driveRes, assetsRes, studioH, devsRes, pagesRes, mcpRes, driveT, chRes, trRes, jobRes, cloudRes] =
      await Promise.all([
        api("/api/health"),
        api("/api/bricks"),
        api("/rpc/v1/gpus"),
        api("/rpc/v1/infer/slots"),
        api("/rpc/v1/bots"),
        api("/rpc/v1/chief"),
        api("/rpc/v1/teams"),
        api("/rpc/v1/engines"),
        api("/rpc/v1/os/capabilities"),
        api("/rpc/v1/tools"),
        api("/rpc/v1/projects/folder"),
        api("/rpc/v1/team/inbox"),
        api("/rpc/v1/audit"),
        api("/rpc/v1/layout"),
        api("/rpc/v1/drive/status"),
        api("/rpc/v1/assets"),
        api("/rpc/v1/studio/health"),
        api("/rpc/v1/devices"),
        api("/rpc/v1/pages"),
        api("/rpc/v1/mcp/servers"),
        api("/rpc/v1/drive/targets"),
        api("/rpc/v1/channels"),
        api("/rpc/v1/triggers"),
        api("/rpc/v1/jobs"),
        api("/rpc/v1/cloud/slots"),
      ]);
    document.getElementById("health-pill").textContent = `v${health.version} · ${health.bricks} bricks · ${health.sqlRevisions} SQL blocks`;
    document.getElementById("health-pill").className = "pill pill-ok";
    state.bricks = bricks.bricks || [];
    state.gpus = gpus;
    state.slots = slotsRes.slots || [];
    if (!state.activeSlot && state.slots.length) {
      const pref = state.slots.find((s) => s.slot.model_name.includes("llama3.1")) || state.slots[0];
      state.activeSlot = pref.slot.id;
    }
    state.bots = botsRes.bots || [];
    state.chiefBotId = chiefRes.chief_bot_id || null;
    state.teams = teamsRes.teams || [];
    state.engines = enginesRes.engines || [];
    state.osCapabilities = osCapRes.capabilities || null;
    state.botTools = toolsRes.tools || [];
    if (state.bots.length && !state.bots.some((b) => b.bot_id === state.activeBot)) {
      state.activeBot = state.bots[0].bot_id;
    }
    state.projectsDir = folderRes.projects_dir || "~/Projects";
    state.projectEntries = folderRes.entries || [];
    state.projects = state.projectEntries.filter((e) => e.saved && e.project).map((e) => e.project);
    state.inbox = inbox.items || [];
    if (!state.inboxUserToggled) {
      if (state.inbox.length > 0) state.collapsedFences.delete("inbox");
      else state.collapsedFences.add("inbox");
    }
    state.audit = audit.entries || [];
    state.drive = driveRes || state.drive;
    state.assets = assetsRes.assets || [];
    state.studioHealth = studioH || { online: false };
    state.devices = devsRes.devices || [];
    state.pages = pagesRes.pages || [];
    state.mcpServers = mcpRes.servers || [];
    state.driveTargets = driveT || null;
    state.channels = chRes.channels || [];
    state.triggers = trRes.triggers || [];
    state.jobs = jobRes.jobs || [];
    state.cloudSlots = cloudRes.slots || [];
    document.body.classList.toggle("drive-active", Boolean(state.drive.hud && state.drive.hud.active));
    if (layoutRes.layout && Array.isArray(layoutRes.layout.order)) {
      state.layout = layoutRes.layout;
    }
    await loadActiveBotThread();
    renderWorkspace();
  } catch (e) {
    logStage("err", "Refresh failed: " + e.message);
  }
}

window.addEventListener("message", (ev) => {
  if (ev.data && ev.data.catbotStageConsole) {
    logStage(ev.data.level || "log", ev.data.msg || "");
  }
});

let lastEscMs = 0;
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    const now = Date.now();
    if (now - lastEscMs < 450) {
      api("/rpc/v1/drive/halt", { method: "POST", body: JSON.stringify({ reason: "Double-Esc Kill Switch" }) })
        .then(() => refreshAll())
        .catch(() => {});
    }
    lastEscMs = now;
  }
});

document.getElementById("btn-import-v1").addEventListener("click", async () => {
  try {
    const res = await api("/rpc/v1/bots/import-v1", { method: "POST", body: JSON.stringify({}) });
    logStage("log", `Synced ${res.summary.bots_imported} bot(s) and ${res.summary.teams_imported || 0} team(s) read-only from Catbot V1.`);
    await refreshAll();
  } catch (e) {
    alert("Could not sync V1 bots & teams: " + e.message);
  }
});

function applyWidthPreset(widths) {
  state.minimizedPanels.clear();
  state.layout.widths = widths;
  renderWorkspace();
  persistLayout();
}

document.getElementById("btn-preset-equal").addEventListener("click", () => applyWidthPreset([0.3333, 0.3334, 0.3333]));
document.getElementById("btn-preset-chat").addEventListener("click", () => {
  const idx = state.layout.order.indexOf("chat");
  const w = [0.22, 0.22, 0.22];
  w[idx >= 0 ? idx : 1] = 0.56;
  applyWidthPreset(w);
});
document.getElementById("btn-preset-stage").addEventListener("click", () => {
  const idx = state.layout.order.indexOf("artifact_stage");
  const w = [0.22, 0.22, 0.22];
  w[idx >= 0 ? idx : 2] = 0.56;
  applyWidthPreset(w);
});

document.getElementById("btn-reset-layout").addEventListener("click", () => {
  state.minimizedPanels.clear();
  state.layout = { order: ["left_sidebar", "chat", "artifact_stage"], widths: [0.26, 0.39, 0.35] };
  renderWorkspace();
  persistLayout();
});

const teamModal = document.getElementById("team-modal");
document.getElementById("btn-close-team-modal").addEventListener("click", () => teamModal.classList.add("hidden"));
document.getElementById("btn-cancel-team-modal").addEventListener("click", () => teamModal.classList.add("hidden"));
document.getElementById("team-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    await api("/rpc/v1/teams", {
      method: "POST",
      body: JSON.stringify({
        name: document.getElementById("team-edit-name").value.trim(),
        chief_bot_id: document.getElementById("team-edit-chief").value || null,
        color: document.getElementById("team-edit-color").value || "teal",
        instructions: document.getElementById("team-edit-instructions").value || "",
        sort_order: state.teams.length,
      }),
    });
    teamModal.classList.add("hidden");
    e.target.reset();
    await refreshAll();
  } catch (err) {
    alert("Could not save team: " + err.message);
  }
});

function renderBotLookPickers(bot) {
  const curMark = document.getElementById("bot-edit-mark").value || bot.mark || "cat-head";
  const curColor = document.getElementById("bot-edit-color").value || bot.color || "teal";
  const markBox = document.getElementById("bot-mark-picker");
  markBox.innerHTML = MASCOT_MARKS.map(([key, label]) => {
    const sample = { bot_id: `${bot.bot_id}-${key}`, name: bot.name || bot.bot_id, mark: key, color: curColor };
    return `<button type="button" class="mascot-tile ${key === curMark ? "selected" : ""}" data-pick-mark="${key}">
      ${renderBotMark(sample, 28, "idle", false)}
      <span>${escapeHtml(label)}</span>
    </button>`;
  }).join("");
  markBox.querySelectorAll("[data-pick-mark]").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.getElementById("bot-edit-mark").value = btn.dataset.pickMark;
      renderBotLookPickers(bot);
    });
  });

  const colorBox = document.getElementById("bot-color-picker");
  colorBox.innerHTML = Object.entries(IDENTITY_COLORS)
    .map(([name, hex]) => `<button type="button" class="color-swatch ${curColor.toLowerCase() === name ? "selected" : ""}" data-pick-color="${name}" style="background:${hex}" title="${name}"></button>`)
    .join("");
  colorBox.querySelectorAll("[data-pick-color]").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.getElementById("bot-edit-color").value = btn.dataset.pickColor;
      renderBotLookPickers(bot);
    });
  });
  if (window.__paintCatbotRobots) window.__paintCatbotRobots();
}

const modal = document.getElementById("project-modal");
document.getElementById("btn-new-project").addEventListener("click", () => modal.classList.remove("hidden"));
document.getElementById("btn-close-modal").addEventListener("click", () => modal.classList.add("hidden"));
document.getElementById("btn-cancel-modal").addEventListener("click", () => modal.classList.add("hidden"));
document.getElementById("project-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const name = document.getElementById("proj-name").value.trim();
  const root_path = document.getElementById("proj-path").value.trim();
  const standard_name = document.getElementById("proj-std").value.trim() || "VaultCodex-STE";
  try {
    await api("/rpc/v1/projects", {
      method: "POST",
      body: JSON.stringify({
        name,
        root_path,
        doc_standard: {
          standard_name,
          spec_rel_path: "docs/SPEC.md",
          index_rel_path: "docs/INDEX.md",
          enforce_ste: true,
        },
      }),
    });
    modal.classList.add("hidden");
    e.target.reset();
    await refreshAll();
  } catch (err) {
    alert("Could not open project: " + err.message);
  }
});

const botModal = document.getElementById("bot-modal");
document.getElementById("btn-close-bot-modal").addEventListener("click", () => botModal.classList.add("hidden"));
document.getElementById("btn-cancel-bot-modal").addEventListener("click", () => botModal.classList.add("hidden"));
document.getElementById("bot-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const bot_id = document.getElementById("bot-edit-id").value;
  const existing = state.bots.find((b) => b.bot_id === bot_id) || {};
  try {
    await api("/rpc/v1/bots", {
      method: "POST",
      body: JSON.stringify({
        bot_id,
        name: document.getElementById("bot-edit-name").value.trim(),
        title: document.getElementById("bot-edit-title").value.trim(),
        color: document.getElementById("bot-edit-color").value.trim() || "teal",
        mark: document.getElementById("bot-edit-mark").value.trim() || "cat-head",
        team_id: document.getElementById("bot-edit-team").value,
        engine_id: document.getElementById("bot-edit-engine").value || existing.engine_id || "ollama",
        model: document.getElementById("bot-edit-model").value.trim() || null,
        effort: document.getElementById("bot-edit-effort").value || null,
        approval_mode: document.getElementById("bot-edit-approval").value || "default",
        workspace_dir: document.getElementById("bot-edit-workspace").value.trim() || existing.workspace_dir || null,
        extra_folders: existing.extra_folders || [],
        codex_access: existing.codex_access !== false,
        backups: existing.backups || [],
        v2_customized: true,
        default_slot_id: existing.default_slot_id || null,
        instructions: document.getElementById("bot-edit-instructions").value,
        source: existing.source || "v2",
        updated_at: new Date().toISOString(),
      }),
    });
    botModal.classList.add("hidden");
    await refreshAll();
  } catch (err) {
    alert("Could not save bot profile: " + err.message);
  }
});

const enginesModal = document.getElementById("engines-modal");
document.getElementById("btn-open-engines").addEventListener("click", () => openEnginesModal());
document.getElementById("btn-close-engines-modal").addEventListener("click", () => enginesModal.classList.add("hidden"));

function openEnginesModal() {
  renderEnginesModal();
  enginesModal.classList.remove("hidden");
}

function renderEnginesModal() {
  const body = document.getElementById("engines-modal-body");
  if (!body) return;
  const groups = ["Signed in with an account", "API keys", "On this computer"];
  const sections = groups.map((heading) => {
    const items = state.engines.filter((e) => e.group_heading === heading);
    const rows = items.map((e) => {
      let actions = "";
      if (e.group === "api") {
        actions = `
          <div style="display:flex;gap:5px;align-items:center">
            <input type="password" class="filter-input" style="width:170px" placeholder="${e.key_last4 ? `Saved (${e.key_last4})` : `Paste ${e.key_env}`}" data-key-input="${escapeHtml(e.id)}" />
            <button type="button" class="btn btn-sm btn-accent" data-save-key="${escapeHtml(e.id)}">Save</button>
            ${e.key_last4 ? `<button type="button" class="btn btn-sm btn-danger" data-clear-key="${escapeHtml(e.id)}">Clear</button>` : ""}
          </div>`;
      } else if (e.group === "account" && e.sign_in_with) {
        actions = `<button type="button" class="btn btn-sm ${e.ready ? "" : "btn-accent"}" data-cli-login="${escapeHtml(e.id)}">${e.ready ? "Re-sign in" : `Sign in with ${escapeHtml(e.sign_in_with)}`}</button>`;
      }
      return `
        <div class="card">
          <div class="card-row">
            <div>
              <strong>${escapeHtml(e.name)}</strong>
              <span class="pill ${e.ready ? "pill-ok" : "pill-muted"}">${e.ready ? "Ready" : e.installed ? "Installed" : "Not set up"}</span>
            </div>
            ${actions}
          </div>
          <div class="mono">${escapeHtml(e.status_note)}</div>
        </div>`;
    }).join("");
    return `<div><strong style="font-size:12.5px;color:var(--accent)">${escapeHtml(heading)} (${items.length})</strong><div style="display:flex;flex-direction:column;gap:6px;margin-top:6px">${rows}</div></div>`;
  });

  const caps = state.osCapabilities;
  const osCard = caps
    ? `<div class="card">
         <div class="card-row">
           <strong>Direct OS Connectors (${escapeHtml(caps.platform)} · ${escapeHtml(caps.desktop)})</strong>
           <button type="button" class="btn btn-sm btn-accent" id="btn-test-os-info">Test System Info</button>
         </div>
         <div class="mono">Connectors: ${escapeHtml((caps.direct_connectors || []).join(", "))}</div>
         <div class="mono">Script shells: ${escapeHtml((caps.script_shells || []).join(", "))} · Callable bot tools: ${state.botTools.length}</div>
       </div>`
    : "";

  const loginBanner = state.activeLogin
    ? `<div class="approval-bar">
         <div>
           <strong>Sign-in (${escapeHtml(state.activeLogin.engine_name)}):</strong>
           ${state.activeLogin.url ? `<a href="${escapeHtml(state.activeLogin.url)}" target="_blank" style="color:var(--accent)">Open Sign-In Page</a>` : escapeHtml(state.activeLogin.status)}
           ${state.activeLogin.code ? ` · Code: <code>${escapeHtml(state.activeLogin.code)}</code>` : ""}
         </div>
         ${
           state.activeLogin.asks_code
             ? `<div style="display:flex;gap:5px"><input id="login-code-input" class="filter-input" style="width:140px" placeholder="Paste code..." /><button type="button" class="btn btn-sm btn-accent" id="btn-submit-login-code">Submit</button></div>`
             : ""
         }
       </div>`
    : "";

  body.innerHTML = loginBanner + osCard + sections.join("");

  body.querySelectorAll("[data-save-key]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.saveKey;
      const inp = body.querySelector(`[data-key-input="${id}"]`);
      if (!inp || !inp.value.trim()) return;
      try {
        const res = await api(`/rpc/v1/engines/${encodeURIComponent(id)}/key`, {
          method: "POST",
          body: JSON.stringify({ key: inp.value.trim() }),
        });
        inp.value = "";
        logStage("log", `Saved API key for ${id} (${res.key_last4})`);
        await refreshAll();
        renderEnginesModal();
      } catch (err) {
        alert("Could not save key: " + err.message);
      }
    });
  });

  body.querySelectorAll("[data-clear-key]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.clearKey;
      await api(`/rpc/v1/engines/${encodeURIComponent(id)}/key/clear`, { method: "POST" });
      await refreshAll();
      renderEnginesModal();
    });
  });

  body.querySelectorAll("[data-cli-login]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const id = btn.dataset.cliLogin;
      try {
        const res = await api(`/rpc/v1/engines/${encodeURIComponent(id)}/login`, { method: "POST" });
        state.activeLogin = res.login;
        renderEnginesModal();
      } catch (err) {
        alert("Could not start sign-in: " + err.message);
      }
    });
  });

  const submitCodeBtn = document.getElementById("btn-submit-login-code");
  if (submitCodeBtn && state.activeLogin) {
    submitCodeBtn.addEventListener("click", async () => {
      const code = document.getElementById("login-code-input").value.trim();
      if (!code) return;
      await api(`/rpc/v1/engines/login/${encodeURIComponent(state.activeLogin.login_id)}/code`, {
        method: "POST",
        body: JSON.stringify({ code }),
      });
      state.activeLogin = null;
      await refreshAll();
      renderEnginesModal();
    });
  }

  const testOsBtn = document.getElementById("btn-test-os-info");
  if (testOsBtn) {
    testOsBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/os/execute", {
          method: "POST",
          body: JSON.stringify({ bot_id: state.activeBot, action: { kind: "system_info" } }),
        });
        alert(`Direct OS Connector (${res.result.connector}):\n${JSON.stringify(res.result.output, null, 2)}`);
      } catch (err) {
        alert("OS Connector error: " + err.message);
      }
    });
  }
}

const sseUrl = state.deviceKey
  ? `/stream/v1/events?k=${encodeURIComponent(state.deviceKey)}`
  : "/stream/v1/events";
const sse = new EventSource(sseUrl);
sse.onopen = () => {
  const el = document.getElementById("sse-pill");
  el.textContent = "SSE live";
  el.className = "pill pill-ok";
};
sse.addEventListener("project.saved", () => refreshAll());
sse.addEventListener("drive.hud", () => refreshAll());
sse.addEventListener("studio.produced", () => refreshAll());
sse.addEventListener("stage.page", () => refreshAll());
sse.addEventListener("chat.tool", (ev) => {
  try {
    const d = JSON.parse(ev.data);
    state.liveToolStatus = `${d.tool} (${d.ok ? "ok" : "blocked"})`;
    logStage("log", `[tool] ${d.bot_id} -> ${d.tool}: ${d.preview || ""}`);
    renderWorkspace();
  } catch (_) {}
});

refreshAll();
