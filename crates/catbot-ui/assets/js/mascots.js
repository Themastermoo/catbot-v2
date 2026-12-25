// The bots' pictures: cats, dogs and robots drawn in the page, a letter, or the person's own picture.
import { h } from "./dom.js";
import { assetUrl } from "./api.js";

export const IDENTITY_COLORS = {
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

export const MASCOT_MARKS = [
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

const escapeHtml = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

// A colour goes into markup and styles, so only a known name or a plain #rrggbb is one.
const HEX = /^#[0-9a-f]{3,8}$/i;
export function resolveColorCss(color) {
  const raw = String(color || "teal").trim();
  if (HEX.test(raw)) return raw;
  const key = raw.toLowerCase();
  return Object.hasOwn(IDENTITY_COLORS, key) ? `var(--identity-${key})` : "var(--identity-teal)";
}
export function resolveColorHex(color) {
  const raw = String(color || "teal").trim();
  if (HEX.test(raw)) return raw;
  const key = raw.toLowerCase();
  return Object.hasOwn(IDENTITY_COLORS, key) ? IDENTITY_COLORS[key] : IDENTITY_COLORS.teal;
}

function mascotVary(seedStr) {
  let h = 17;
  for (let i = 0; i < seedStr.length; i++) h = (h * 31 + seedStr.charCodeAt(i)) & 0xffff;
  const frac = (x) => x - Math.floor(x);
  const k = (0.85 + 0.35 * frac(h * 0.618034)).toFixed(3);
  const phase = (4.0 * frac(h * 0.754878)).toFixed(2);
  return `--cat-k:${k};--cat-phase:-${phase}s`;
}

/** A bot's picture as an element. `mood` is "idle", "working" or "waiting". */
export function botMark(bot, size = 28, mood = "idle", hop = false) {
  const wrap = h("span", { class: "catbot-mark-wrap" });
  if (bot?.picture) {
    const img = h("img", { class: "bot-picture", alt: "", width: size, height: size, data: { state: mood }, style: `width:${size}px;height:${size}px` });
    assetUrl(bot.picture).then((url) => { img.src = url; }).catch(() => wrap.replaceChildren(parse(drawing(bot, size, mood, hop))));
    wrap.append(img);
    return wrap;
  }
  wrap.append(parse(drawing(bot, size, mood, hop)));
  return wrap;
}

// The one place that reads markup: the drawings below, whose only outside words are a checked
// colour and one escaped letter. The page's policy refuses style attributes, so they are set after.
function parse(markup) {
  const t = document.createElement("template");
  t.innerHTML = markup;
  const el = t.content.firstElementChild;
  for (const part of [el, ...el.querySelectorAll("[data-css]")]) {
    if (!part.dataset.css) continue;
    part.style.cssText = part.dataset.css;
    delete part.dataset.css;
  }
  return el;
}

function drawing(bot, size = 28, botState = "idle", hop = false) {
  const mark = (bot && bot.mark) || "cat-head";
  const color = (bot && bot.color) || "teal";
  const name = (bot && (bot.name || bot.bot_id)) || "C";
  const initial = ([...name.trim()][0] || "C").toUpperCase();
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
    return `<span aria-hidden="true" class="catbot-mark catbot-letter-mark" data-mark="letter" data-state="${botState}" ${hopAttr} data-css="${vary};width:${size}px;height:${size}px;font-size:${fs}px;background:linear-gradient(160deg,${light},${fillCss} 55%,${dark})">${escapeHtml(initial)}</span>`;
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
    return `<div aria-hidden="true" class="catbot-mark catbot-robot" data-mark="${mark}" data-state="${botState}" ${hopAttr} data-robot-base="${base}" data-robot-mask="${mask}" data-robot-gloss="${gloss}" data-robot-color="${escapeHtml(fillHex)}" data-css="${vary};position:relative;flex-shrink:0;user-select:none;width:${size}px;height:${size}px"><div data-css="position:absolute;inset:0;overflow:hidden"><div class="robot-looks" data-css="width:800%;isolation:isolate;-webkit-mask:url(${base}) 0 0/100% 100% no-repeat;mask:url(${base}) 0 0/100% 100% no-repeat"><div data-css="${layer};background-image:url(${base})"></div><div data-css="${layer};background:${fillHex};mix-blend-mode:multiply;-webkit-mask:url(${mask}) 0 0/100% 100% no-repeat;mask:url(${mask}) 0 0/100% 100% no-repeat"></div><div data-css="${layer};background-image:url(${gloss});mix-blend-mode:screen"></div></div></div><span class="cat-ask" data-css="--ask:${ask}px">?</span></div>`;
  }

  const grad = `<defs><linearGradient id="${id}" gradientUnits="userSpaceOnUse" x1="42" y1="2" x2="22" y2="62"><stop offset="0" stop-color="${light}"/><stop offset="0.55" stop-color="${fillCss}"/><stop offset="1" stop-color="${dark}"/></linearGradient></defs>`;
  const dAsk = Math.max(10, Math.min(22, size * 0.42)) * 64 / Math.max(1, size);
  const acx = (64 - dAsk * 0.25).toFixed(2);
  const acy = (dAsk * 0.25).toFixed(2);
  const askSvg = `<g class="cat-ask" data-css="transform-origin:${acx}px ${acy}px"><circle class="cat-ask-disc" cx="${acx}" cy="${acy}" r="${(dAsk / 2).toFixed(2)}" stroke-width="${(dAsk * 0.1).toFixed(2)}"/><text x="${acx}" y="${(dAsk * 0.25 + dAsk * 0.29).toFixed(2)}" font-size="${(dAsk * 0.82).toFixed(2)}" font-weight="800" text-anchor="middle" fill="${ink}">?</text></g>`;

  if (mark === "cat-visor") {
    return `<svg aria-hidden="true" class="catbot-mark" data-mark="cat-visor" data-state="${botState}" ${hopAttr} data-css="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path class="cat-ear cat-ear-l" fill="url(#${id})" d="M7 9Q7 4 11.5 6.2L24 13L7 21Z"/><path class="cat-ear cat-ear-r" fill="url(#${id})" d="M57 9Q57 4 52.5 6.2L40 13L57 21Z"/><path fill="url(#${id})" d="M7 9Q7 4 11.5 6.2L24 13L40 13L52.5 6.2Q57 4 57 9L57 46Q57 60 43 60L21 60Q7 60 7 46Z"/><rect x="13" y="24" width="38" height="24" rx="10" fill="${ink}"/><g class="cat-look"><g class="cat-glance"><g class="cat-blink"><rect x="20.5" y="30" width="6" height="11" rx="3" fill="#ffffff"/><rect x="37.5" y="30" width="6" height="11" rx="3" fill="#ffffff"/></g><path fill="#ffffff" d="M30 40.5L34 40.5Q34.8 40.7 34.3 41.5L32.6 43.3Q32 43.8 31.4 43.3L29.7 41.5Q29.2 40.7 30 40.5Z"/></g></g>${askSvg}</svg>`;
  }

  if (mark === "cat-sitting") {
    return `<svg aria-hidden="true" class="catbot-mark" data-mark="cat-sitting" data-state="${botState}" ${hopAttr} data-css="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path class="cat-ear cat-ear-l" fill="url(#${id})" d="M12.5 5.5Q12.2 2.5 15.2 3.5L24.5 8L12.2 15Z"/><path class="cat-ear cat-ear-r" fill="url(#${id})" d="M43.5 5.5Q43.8 2.5 40.8 3.5L31.5 8L43.8 15Z"/><path fill="none" stroke="url(#${id})" stroke-width="7.5" stroke-linecap="round" d="M42 56Q57 58 57.5 46Q57.8 40 53 37"/><ellipse cx="28" cy="45" rx="19" ry="16.5" fill="url(#${id})"/><path fill="url(#${id})" d="M12.5 5.5Q12.2 2.5 15.2 3.5L24.5 8Q28 7 31.5 8L40.8 3.5Q43.8 2.5 43.5 5.5L43.8 16Q45 19 45 22Q45 36 28 36Q11 36 11 22Q11 19 12.2 16Z"/><ellipse cx="28" cy="49" rx="9.5" ry="10.5" fill="#ffffff" fill-opacity="0.25"/><g class="cat-look"><g class="cat-glance"><g class="cat-blink"><ellipse cx="20.5" cy="22.5" rx="3.6" ry="4.6" fill="${ink}"/><ellipse cx="35.5" cy="22.5" rx="3.6" ry="4.6" fill="${ink}"/><circle cx="21.7" cy="20.7" r="1.3" fill="#ffffff"/><circle cx="36.7" cy="20.7" r="1.3" fill="#ffffff"/></g></g></g>${askSvg}</svg>`;
  }

  if (mark === "dog-head") {
    const dx = botState === "working" ? 2.0 : 0.0;
    const dy = botState === "working" ? 1.0 : 0.0;
    const pr = botState === "waiting" ? 4.4 : 3.3;
    return `<svg aria-hidden="true" class="catbot-mark" data-mark="dog-head" data-state="${botState}" ${hopAttr} data-css="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path fill="url(#${id})" d="M32 7Q49 7 52 24Q54.5 39 49 49Q43 60 32 60Q21 60 15 49Q9.5 39 12 24Q15 7 32 7Z"/><ellipse cx="32" cy="47.5" rx="11.5" ry="9.5" fill="#ffffff" fill-opacity="0.3"/><g class="cat-blink"><ellipse cx="23.5" cy="30" rx="5.6" ry="6.4" fill="#ffffff"/><ellipse cx="40.5" cy="30" rx="5.6" ry="6.4" fill="#ffffff"/><g class="cat-look"><g class="cat-glance"><circle cx="${23.5 + dx}" cy="${30 + dy}" r="${pr}" fill="${ink}"/><circle cx="${40.5 + dx}" cy="${30 + dy}" r="${pr}" fill="${ink}"/></g></g></g><path fill="${ink}" d="M27.2 41.6Q32 39.8 36.8 41.6Q38.4 42.5 37.2 44.3L33.7 47.6Q32 48.8 30.3 47.6L26.8 44.3Q25.6 42.5 27.2 41.6Z"/><path fill="none" stroke="${ink}" stroke-width="1.7" stroke-linecap="round" d="M32 48.5L32 51.2M32 51.2Q29.4 54.8 25.8 52.8M32 51.2Q34.6 54.8 38.2 52.8"/><g class="cat-ear cat-ear-l"><path fill="url(#${id})" d="M19 9.5Q8.5 6.5 5 18Q2 30 5.5 40Q8.5 46.5 12.5 41Q15.5 31 21.5 16Z"/><path fill="#000000" fill-opacity="0.22" d="M19 9.5Q8.5 6.5 5 18Q2 30 5.5 40Q8.5 46.5 12.5 41Q15.5 31 21.5 16Z"/></g><g class="cat-ear cat-ear-r"><path fill="url(#${id})" d="M45 9.5Q55.5 6.5 59 18Q62 30 58.5 40Q55.5 46.5 51.5 41Q48.5 31 42.5 16Z"/><path fill="#000000" fill-opacity="0.22" d="M45 9.5Q55.5 6.5 59 18Q62 30 58.5 40Q55.5 46.5 51.5 41Q48.5 31 42.5 16Z"/></g>${askSvg}</svg>`;
  }

  // Default: chunky Cat Head
  const dx = botState === "working" ? 3.0 : 0.0;
  const dy = botState === "working" ? 1.5 : 0.0;
  const prx = botState === "waiting" ? 4.6 : 2.8;
  return `<svg aria-hidden="true" class="catbot-mark" data-mark="cat-head" data-state="${botState}" ${hopAttr} data-css="${vary};flex-shrink:0" width="${size}" height="${size}" viewBox="0 0 64 64">${grad}<path class="cat-ear cat-ear-l" fill="url(#${id})" d="M8 11Q8 6 12.5 8L25 15.5L7.4 26Z"/><path class="cat-ear cat-ear-r" fill="url(#${id})" d="M56 11Q56 6 51.5 8L39 15.5L56.6 26Z"/><path fill="url(#${id})" d="M8 11Q8 6 12.5 8L25 15.5Q32 13.5 39 15.5L51.5 8Q56 6 56 11L57 30Q60 37 58 44Q54 59 32 59Q10 59 6 44Q4 37 7 30Z"/><path fill="#000000" fill-opacity="0.2" d="M12 13.5L20.5 18.5Q15.5 21 13 25.5ZM52 13.5L43.5 18.5Q48.5 21 51 25.5Z"/><g class="cat-blink"><ellipse cx="20.5" cy="37" rx="7" ry="8" fill="#ffffff"/><ellipse cx="43.5" cy="37" rx="7" ry="8" fill="#ffffff"/><g class="cat-look"><g class="cat-glance"><ellipse cx="${20.5 + dx}" cy="${37 + dy}" rx="${prx}" ry="5.6" fill="${ink}"/><ellipse cx="${43.5 + dx}" cy="${37 + dy}" rx="${prx}" ry="5.6" fill="${ink}"/></g></g></g><path fill="${ink}" d="M29.2 47.2Q32 46.2 34.8 47.2Q35.6 47.7 35 48.6L32.8 51Q32 51.7 31.2 51L29 48.6Q28.4 47.7 29.2 47.2Z"/>${askSvg}</svg>`;
}
