// A bot's words as headings, lists, tables, code, links and pictures. It makes elements and text
// nodes only: raw HTML shows as the text it is, links open web pages and mail only, and pictures
// come from the Asset Bus only. Every search is bounded, so no reply can stall the page.
import { h, icon, reconcile } from "../dom.js";
import { assetUrl, post, hasDeviceKey } from "../api.js";
import { confirmDialog, attempt, toast } from "../dialogs.js";

const RUNNABLE_SHELLS = new Set([
  "bash", "sh", "zsh", "shell", "fish", "console",
  "powershell", "pwsh", "ps1", "cmd", "bat", "batch",
]);

const DEEPEST = 12;

/** Shows `text` in `box`. Words added at the end redraw only the last block. `notes(target)` turns on [[links]]. */
export function showMarkdown(box, text, { notes, linkState, vaultImage, vaultOnlyPictures } = {}) {
  const ctx = { notes, linkState, vaultImage, vaultOnlyPictures };
  let at = 0;
  const list = split(String(text || "").replace(/\r\n?/g, "\n").split("\n"), 0).map((b) => ({ ...b, n: at++ }));
  reconcile(box, list, (b) => b.n, (b) => `${b.type}\n${b.raw}`, (b) => draw(b, 0, ctx));
}

// ---- Blocks

const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const HEAD = /^ {0,3}(#{1,6})(?=[ \t]|$)/;
const RULE = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const QUOTE = /^ {0,3}> ?/;
const ITEM = /^( {0,3})([-*+]|\d{1,9}[.)])([ \t]+|$)/;

const blank = (line) => !line.trim();
const indent = (line) => line.length - line.trimStart().length;
const cells = (line) => {
  const out = [];
  let cell = "";
  let code = false;
  let body = line.trim();
  if (body.startsWith("|")) body = body.slice(1);
  for (let i = 0; i < body.length; i++) {
    if (body[i] === "\\" && body[i + 1] === "|") { cell += "|"; i++; } else if (body[i] === "|" && !code) { out.push(cell.trim()); cell = ""; } else {
      if (body[i] === "`") code = !code;
      cell += body[i];
    }
  }
  if (cell.trim()) out.push(cell.trim());
  return out;
};
const alignments = (line) => {
  if (!line || !line.includes("-") || !/^[\s|:-]+$/.test(line)) return null;
  const all = cells(line);
  return all.length && all.every((c) => /^:?-+:?$/.test(c)) ? all.map((c) => (c.endsWith(":") ? (c.startsWith(":") ? "center" : "right") : "")) : null;
};
const startsBlock = (line) => FENCE.test(line) || HEAD.test(line) || RULE.test(line) || QUOTE.test(line) || /^ {0,3}(?:[-*+]|1[.)])[ \t]+\S/.test(line);

function split(lines, depth) {
  const out = [];
  lines = lines.map((l) => l.replace(/^[ \t]+/, (w) => w.replace(/\t/g, "    ")));
  let i = 0;
  const push = (type, from, extra) => out.push({ type, raw: lines.slice(from, i).join("\n"), ...extra });
  while (i < lines.length) {
    const line = lines[i];
    const from = i;
    if (blank(line)) { i++; continue; }

    const fence = FENCE.exec(line);
    if (fence && !(fence[1][0] === "`" && fence[2].includes("`"))) {
      const pad = indent(line);
      const body = [];
      const isEnd = (l) => { const t = l.trim(); return indent(l) < 4 && t.length >= fence[1].length && t === fence[1][0].repeat(t.length); };
      for (i++; i < lines.length && !isEnd(lines[i]); i++) body.push(lines[i].slice(Math.min(pad, indent(lines[i]))));
      i++;
      push("code", from, { lang: fence[2].trim().split(/\s+/)[0] || "", text: body.join("\n") });
      continue;
    }
    const head = HEAD.exec(line);
    if (head) {
      let words = line.trim().slice(head[1].length).trim();
      let end = words.length;
      while (end && words[end - 1] === "#") end--;
      if (!end || words[end - 1] === " ") words = words.slice(0, end).trim();
      i++;
      push("heading", from, { level: head[1].length, text: words });
      continue;
    }
    if (RULE.test(line)) { i++; push("rule", from); continue; }
    if (QUOTE.test(line) && depth < DEEPEST) {
      const body = [];
      while (i < lines.length && !blank(lines[i]) && (QUOTE.test(lines[i]) || !startsBlock(lines[i]))) body.push(lines[i++].replace(QUOTE, ""));
      push("quote", from, { body });
      continue;
    }
    if (ITEM.test(line) && depth < DEEPEST) {
      const items = [];
      const kind = ITEM.exec(line)[2].slice(-1);
      const start = parseInt(line, 10);
      while (i < lines.length) {
        const m = ITEM.exec(lines[i]);
        if (!m || m[2].slice(-1) !== kind || RULE.test(lines[i])) break;
        const width = m[3].length > 4 ? 1 : m[3].length || 1; // More is a code block inside the item.
        const inner = m[1].length + m[2].length + width;
        const body = [lines[i].slice(inner)];
        i++;
        while (i < lines.length) {
          if (blank(lines[i])) {
            let next = i;
            while (next < lines.length && blank(lines[next])) next++;
            if (next >= lines.length || indent(lines[next]) < inner) break;
            body.push("");
            i++;
          } else if (indent(lines[i]) >= inner) body.push(lines[i++].slice(inner));
          else if (indent(lines[i]) >= 2 && ITEM.test(lines[i].trimStart())) body.push(lines[i++].trimStart()); // A sub-list set in by less than it should be.
          else if (ITEM.test(lines[i]) || startsBlock(lines[i]) || blank(lines[i - 1])) break;
          else body.push(lines[i++]);
        }
        items.push(body);
        let next = i;
        while (next < lines.length && blank(lines[next])) next++;
        const again = next < lines.length && ITEM.exec(lines[next]);
        if (again && again[2].slice(-1) === kind) i = next; else break;
      }
      push("list", from, { ordered: /\d/.test(line.trimStart()[0]), start, items });
      continue;
    }
    if (indent(line) >= 4) {
      const body = [];
      while (i < lines.length && (blank(lines[i]) || indent(lines[i]) >= 4)) body.push(lines[i++].slice(4));
      push("code", from, { lang: "", text: body.join("\n").trimEnd() });
      continue;
    }
    if (line.includes("|")) {
      const align = alignments(lines[i + 1]);
      const top = align && cells(line);
      if (top && top.length === align.length) {
        const rows = [];
        for (i += 2; i < lines.length && !blank(lines[i]) && lines[i].includes("|"); i++) rows.push(cells(lines[i]));
        push("table", from, { align, top, rows });
        continue;
      }
    }
    i++;
    let level = 0;
    while (i < lines.length && !blank(lines[i])) {
      if (/^ {0,3}(=+|-+)[ \t]*$/.test(lines[i])) { level = lines[i].includes("=") ? 1 : 2; break; }
      if (startsBlock(lines[i]) || (lines[i].includes("|") && alignments(lines[i + 1]))) break;
      i++;
    }
    const words = lines.slice(from, i).join("\n");
    if (level) i++;
    push(level ? "heading" : "words", from, { level, text: words });
  }
  return out;
}

function draw(b, depth, ctx) {
  const words = (el, text) => { inline(el, text, 0, ctx); return el; };
  const inside = (el, lines) => { for (const x of split(lines, depth + 1)) el.append(draw(x, depth + 1, ctx)); return el; };
  if (b.type === "heading") return words(h(`h${Math.min(6, b.level + 2)}`, { class: `md-h md-h${b.level}`, dir: "auto" }), b.text);
  if (b.type === "rule") return h("hr");
  if (b.type === "quote") return inside(h("blockquote"), b.body);
  if (b.type === "code") return codeBlock(b.lang, b.text);
  if (b.type === "list") {
    return h(b.ordered ? "ol" : "ul", { start: b.ordered && b.start !== 1 ? b.start : null }, b.items.map((lines) => {
      const li = h("li", { dir: "auto" });
      const task = /^\[([ xX])\][ \t]+/.exec(lines[0]);
      if (task) {
        li.className = "md-task";
        li.append(task[1] === " " ? "☐ " : "☑ ");
        lines = [lines[0].slice(task[0].length), ...lines.slice(1)];
      }
      const parts = split(lines, depth + 1);
      // One line of words needs no paragraph of its own.
      for (const x of parts) if (x.type === "words") words(parts.length === 1 || x === parts[0] ? li : li.appendChild(h("p")), x.text); else li.append(draw(x, depth + 1, ctx));
      return li;
    }));
  }
  if (b.type === "table") {
    const row = (tag, list) => h("tr", null, b.align.map((a, i) => words(h(tag, { style: a ? `text-align:${a}` : null, scope: tag === "th" ? "col" : null }), list[i] || "")));
    return h("div", { class: "md-table", tabindex: "0" }, h("table", null, h("thead", null, row("th", b.top)), h("tbody", null, b.rows.map((r) => row("td", r)))));
  }
  return words(h("p", { dir: "auto" }), b.text);
}

function codeBlock(lang, text) {
  const norm = String(lang || "").trim().toLowerCase();
  const canRun = !hasDeviceKey() && RUNNABLE_SHELLS.has(norm) && Boolean(text.trim());
  const runBtn = canRun
    ? h("button", {
      type: "button",
      class: "md-run",
      title: `Run this ${norm} snippet in your terminal`,
      "aria-label": `Run this ${norm} command`,
      onclick: async () => {
        const preview = text.length > 420 ? `${text.slice(0, 420)}…` : text;
        if (!(await confirmDialog(`Run ${norm} command in terminal?`, preview, "▶ Run", false))) return;
        const r = await attempt(() => post("/rpc/v1/os/run-snippet", { lang: norm, code: text }), { button: runBtn, failed: "Could not launch terminal" });
        if (r?.ok) toast(`Launched in ${r.terminal || "terminal"}.`);
      },
    }, "▶ Run")
    : null;
  const copy = h("button", { type: "button", class: "md-copy", "aria-label": "Copy this code", onclick: async () => { copy.textContent = (await copyText(text)) ? "Copied" : "Could not copy"; setTimeout(() => { copy.textContent = "Copy"; }, 1500); } }, "Copy");
  return h("div", { class: "md-code", dir: "ltr" },
    h("div", { class: "md-code-head" },
      h("span", null, lang || "text"),
      h("span", { class: "md-code-actions" }, runBtn, copy)),
    h("pre", { tabindex: "0" }, h("code", null, text)));
}

/** Copies words, also where the newer way is closed to the page. */
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const before = document.activeElement;
    const box = h("textarea", { style: "position:fixed;opacity:0", value: text });
    document.body.append(box);
    box.select();
    let ok = false;
    try { ok = document.execCommand("copy"); } catch { /* said by the answer */ }
    box.remove();
    before?.focus?.({ preventScroll: true });
    return ok;
  }
}

// ---- Words inside a block

const LINK = /^(?:https?:\/\/|mailto:)/i;
const ASSET = /^(?:https?:\/\/[^/]+)?\/rpc\/v1\/assets\/([0-9a-f-]{36})\/blob$|^asset:(?:\/\/)?([0-9a-f-]{36})$/i;
const PAGE = /^\/pages\/[\w-]+$/;
const alnum = (c) => c !== undefined && /[\p{L}\p{N}_]/u.test(c);
const space = (c) => c === undefined || /\s/.test(c);
const PUNCT = /[!-/:-@[-`{-~]/;

/** The Asset Bus id an address names, if it is one. */
export function assetIdOf(href) {
  const m = ASSET.exec(href.trim());
  return m ? (m[1] || m[2]).toLowerCase() : null;
}

export function linkEl(href, ...words) {
  return h("a", { href, target: "_blank", rel: "noopener noreferrer", dir: "auto" }, words);
}

export function assetPicture(assetId, name) {
  const img = h("img", { class: "md-picture", alt: name || "Picture", loading: "lazy" });
  const button = h("button", { class: "md-picture-button", title: name || "Open", "aria-label": `Open picture ${name || ""}`, data: { openAsset: assetId, assetName: name || "Picture" } }, img);
  assetUrl(assetId).then((url) => { img.src = url; }).catch(() => button.replaceWith(h("span", { class: "mono" }, `Picture "${name || assetId}" is not here.`)));
  img.onerror = () => button.replaceWith(h("span", { class: "mono" }, `Picture "${name || assetId}" cannot be shown.`));
  return button;
}

function vaultPicture(source, name) {
  const img = h("img", { class: "md-picture", alt: name || "Picture", loading: "lazy" });
  if (typeof source === "string") {
    img.src = source;
  } else if (source && typeof source.then === "function") {
    source
      .then((url) => { if (url) img.src = url; })
      .catch(() => img.replaceWith(h("span", { class: "md-no-picture" }, `Picture "${name || "picture"}" cannot be shown.`)));
  }
  img.onerror = () => img.replaceWith(h("span", { class: "md-no-picture" }, `Picture "${name || "picture"}" cannot be shown.`));
  return img;
}

/** Appends `text` to `el`. `shut` remembers marks with no partner further on, so none is looked for twice. */
function inline(el, text, depth, ctx, inLink = false) {
  if (depth > DEEPEST) return void el.append(text);
  let plain = "";
  const flush = () => { if (plain) { el.append(plain); plain = ""; } };
  const shut = new Set();
  const seek = (needle, from) => {
    if (shut.has(needle)) return -1;
    const at = text.indexOf(needle, from);
    if (at === -1) shut.add(needle);
    return at;
  };
  // Where emphasis that opened before `from` closes.
  const closer = (mark, from) => {
    if (shut.has(`e${mark}`)) return -1;
    for (let j = from; j < text.length; j++) {
      const c = text[j];
      if (c === "\\") j++;
      else if (c === "`") {
        let n = 1;
        while (text[j + n] === "`") n++;
        const end = seek("`".repeat(n), j + n);
        j = end === -1 ? j + n - 1 : end + n - 1;
      } else if (text.startsWith(mark, j) && !space(text[j - 1])) {
        let n = mark.length;
        while (text[j + n] === mark[0]) n++;
        // `*a **b** c*`: a run of the other length belongs to something inside.
        if (mark.length === 1 && n === 2) { j += 1; continue; }
        if (mark[0] === "_" && alnum(text[j + n])) { j += n - 1; continue; }
        return j + n - mark.length;
      }
    }
    shut.add(`e${mark}`);
    return -1;
  };

  for (let i = 0; i < text.length;) {
    const c = text[i];
    if (c === "\n") {
      flush();
      el.append(h("br"));
      i++;
    } else if (c === "\\" && i + 1 < text.length && (PUNCT.test(text[i + 1]) || text[i + 1] === "\n")) {
      if (text[i + 1] !== "\n") { plain += text[i + 1]; i += 2; } else i++;
    } else if (c === "`") {
      let n = 1;
      while (text[i + n] === "`") n++;
      const tick = "`".repeat(n);
      let end = seek(tick, i + n);
      while (end !== -1 && text[end + n] === "`") { let j = end + n; while (text[j] === "`") j++; end = seek(tick, j); }
      if (end === -1) { plain += tick; i += n; continue; }
      flush();
      const code = text.slice(i + n, end).replace(/\n/g, " ");
      el.append(h("code", { dir: "ltr" }, code.length > 2 && code.startsWith(" ") && code.endsWith(" ") ? code.slice(1, -1) : code));
      i = end + n;
    } else if (ctx.notes && c === "!" && text[i + 1] === "[" && text[i + 2] === "[") {
      // Recognize wiki embeds (`![[picture.png]]`) BEFORE the Markdown `![alt](href)` branch (`M8`).
      const end = seek("]]", i + 3);
      const inner = end === -1 ? "" : text.slice(i + 3, end);
      if (!inner.trim() || inner.includes("[") || inner.includes("\n")) { plain += "![["; i += 3; continue; }
      flush();
      const bar = inner.indexOf("|");
      const target = (bar === -1 ? inner : inner.slice(0, bar)).trim();
      const shown = target.split("#")[0] || target;
      const label = (bar === -1 ? "" : inner.slice(bar + 1).trim()) || shown.split("/").pop();
      if (ctx.vaultImage) {
        const source = ctx.vaultImage(target);
        if (source) {
          el.append(vaultPicture(source, label));
          i = end + 2;
          continue;
        }
        if (/\.(png|jpe?g|gif|webp|svg)$/i.test(shown)) {
          el.append(h("span", { class: "md-no-picture" }, `Picture "${label}" is not in this vault.`));
          i = end + 2;
          continue;
        }
      }
      const resolved = ctx.linkState ? ctx.linkState(target) : true;
      if (resolved) {
        el.append(h("button", { class: "md-note", onclick: () => ctx.notes(target) }, label));
      } else {
        el.append(h("span", { class: "md-note md-note-missing", title: "Note not found" }, label));
      }
      i = end + 2;
    } else if (ctx.notes && c === "[" && text[i + 1] === "[") {
      const end = seek("]]", i + 2);
      const inner = end === -1 ? "" : text.slice(i + 2, end);
      if (!inner.trim() || inner.includes("[") || inner.includes("\n")) { plain += "[["; i += 2; continue; }
      flush();
      const bar = inner.indexOf("|");
      const target = (bar === -1 ? inner : inner.slice(0, bar)).trim();
      const shown = target.split("#")[0] || target;
      const label = (bar === -1 ? "" : inner.slice(bar + 1).trim()) || shown.split("/").pop();
      const resolved = ctx.linkState ? ctx.linkState(target) : true;
      if (resolved) {
        el.append(h("button", { class: "md-note", onclick: () => ctx.notes(target) }, label));
      } else {
        el.append(h("span", { class: "md-note md-note-missing", title: "Note not found" }, label));
      }
      i = end + 2;
    } else if ((c === "[" && !inLink) || (c === "!" && text[i + 1] === "[")) {
      const found = link(text, i + (c === "!" ? 2 : 1), seek);
      if (!found) { plain += c === "!" ? "![" : "["; i += c === "!" ? 2 : 1; continue; }
      flush();
      const asset = assetIdOf(found.href);
      if (c === "!") {
        if (ctx.vaultOnlyPictures) {
          const source = ctx.vaultImage ? ctx.vaultImage(found.href) : null;
          if (source) el.append(vaultPicture(source, found.words));
          else el.append(h("span", { class: "md-no-picture", title: "Catbot shows only pictures inside this vault" }, icon("M4 5h16v14H4zM4 16l5-5 4 4 2-2 5 5", 12), ` ${found.words || "picture"}`));
        } else {
          const source = !asset && ctx.vaultImage ? ctx.vaultImage(found.href) : null;
          // Outside pictures would tell their maker who looks, so only vault/asset pictures show.
          if (asset) el.append(assetPicture(asset, found.words));
          else if (source) el.append(vaultPicture(source, found.words));
          else el.append(h("span", { class: "md-no-picture", title: "Catbot shows no pictures from outside" }, icon("M4 5h16v14H4zM4 16l5-5 4 4 2-2 5 5", 12), ` ${found.words || "picture"}`));
        }
      } else {
        let holder = null;
        if (asset) holder = h("button", { class: "md-note", data: { openAsset: asset, assetName: found.words } });
        else if (LINK.test(found.href.trim()) || PAGE.test(found.href)) holder = linkEl(found.href.trim());
        inline(holder || el, found.words, depth + 1, ctx, true);
        if (holder) el.append(holder);
      }
      i = found.end;
    } else if (c === "<" && LINK.test(text.slice(i + 1, i + 9))) {
      const end = seek(">", i);
      const href = end === -1 ? "" : text.slice(i + 1, end);
      if (!href || /\s/.test(href)) { plain += c; i++; continue; }
      flush();
      el.append(linkEl(href, href.replace(/^mailto:/i, "")));
      i = end + 1;
    } else if (!inLink && (c === "h" || c === "H") && !alnum(text[i - 1]) && /^https?:\/\/[^\s<>]/i.test(text.slice(i, i + 9))) {
      let end = i;
      while (end < text.length && !/[\s<>`]/.test(text[end])) end++;
      let href = text.slice(i, end);
      let open = 0;
      for (const x of href) open += x === "(" ? 1 : x === ")" ? -1 : 0;
      while (/[.,;:!?'"*_~\])]$/.test(href)) {
        if (href.endsWith(")")) { if (open >= 0) break; open++; }
        href = href.slice(0, -1);
      }
      flush();
      el.append(linkEl(href, href));
      i += href.length;
    } else if (c === "*" || c === "_" || (c === "~" && text[i + 1] === "~")) {
      let n = 1;
      while (text[i + n] === c) n++;
      const run = Math.min(n, c === "~" ? 2 : 3);
      const canOpen = !space(text[i + n]) && !(c === "_" && alnum(text[i - 1]));
      let made = false;
      for (const size of canOpen ? (run === 3 ? [2, 1] : [run]) : []) {
        const end = closer(c.repeat(size), i + n);
        if (end <= i + size) continue;
        flush();
        const inner = h(c === "~" ? "del" : size === 2 ? "strong" : "em");
        inline(inner, text.slice(i + size, end), depth + 1, ctx, inLink);
        el.append(inner);
        i = end + size;
        made = true;
        break;
      }
      if (!made) { plain += c.repeat(n); i += n; }
    } else {
      plain += c;
      i++;
    }
  }
  flush();
}

/** Reads `words](address "title")` from `at`, just past the "[". */
function link(text, at, seek) {
  if (seek("](", at) === -1) return null;
  let depth = 1;
  let i = at;
  for (const last = Math.min(text.length, at + 2000); i < last; i++) {
    if (text[i] === "\\") i++;
    else if (text[i] === "[") depth++;
    else if (text[i] === "]" && --depth === 0) break;
  }
  if (text[i] !== "]" || text[i + 1] !== "(") return null;
  const words = text.slice(at, i);
  let j = i + 2;
  let open = 1;
  const last = Math.min(text.length, j + 4000);
  const start = j;
  for (; j < last; j++) {
    if (text[j] === "\\") j++;
    else if (text[j] === "\n") return null;
    else if (text[j] === "(") open++;
    else if (text[j] === ")" && --open === 0) break;
  }
  if (text[j] !== ")") return null;
  const inside = text.slice(start, j).trim();
  const angled = inside.startsWith("<") && inside.includes(">");
  const href = angled ? inside.slice(1, inside.indexOf(">")) : inside.split(/\s+["'(]/)[0];
  return { words, href: href.replace(/\\(.)/g, "$1"), end: j + 1 };
}
