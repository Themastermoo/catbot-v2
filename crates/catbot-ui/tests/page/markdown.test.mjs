// Pure Node unit tests for chat/markdown.js and panels/notes.js (runs without Playwright,
// covering M7, M8, S4, S5, and S8).
import test from "node:test";
import assert from "node:assert/strict";

// Minimal DOM shim sufficient for dom.js, dialogs.js, chat/markdown.js, and panels/notes.js.
class FakeClassList {
  constructor(el) { this.el = el; }
  _set() { return new Set(String(this.el.className || "").split(/\s+/).filter(Boolean)); }
  _save(s) { this.el.className = [...s].join(" "); }
  add(c) { const s = this._set(); s.add(c); this._save(s); }
  remove(c) { const s = this._set(); s.delete(c); this._save(s); }
  toggle(c, on) { const s = this._set(); if (on) s.add(c); else s.delete(c); this._save(s); }
  contains(c) { return this._set().has(c); }
}

class FakeNode {
  constructor(tag, text = null) {
    this.tagName = tag;
    this.textContent = text;
    this.children = [];
    this.attrs = {};
    this.dataset = {};
    this.parentNode = null;
    this.className = "";
    this.classList = new FakeClassList(this);
    this.src = "";
    this.alt = "";
    this.value = "";
    this.open = false;
    this.hidden = false;
    this.disabled = false;
    this.isConnected = true;
    this.style = { cssText: "" };
    this.listeners = {};
  }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  focus() {}
  get childNodes() { return this.children; }
  get firstChild() { return this.children[0] || null; }
  append(...kids) {
    for (const k of kids) {
      if (k == null || k === false) continue;
      const node = typeof k === "string" ? new FakeNode("#text", k) : k;
      node.parentNode = this;
      this.children.push(node);
    }
  }
  appendChild(k) { this.append(k); return k; }
  replaceChildren(...kids) {
    for (const c of this.children) c.parentNode = null;
    this.children = [];
    this.append(...kids);
  }
  insertBefore(k, ref) {
    k.parentNode = this;
    const idx = ref ? this.children.indexOf(ref) : -1;
    if (idx === -1) this.children.push(k);
    else this.children.splice(idx, 0, k);
    return k;
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.children.indexOf(this);
    if (idx !== -1) this.parentNode.children.splice(idx, 1);
    this.parentNode = null;
  }
  replaceWith(next) {
    if (!this.parentNode) return;
    const idx = this.parentNode.children.indexOf(this);
    next.parentNode = this.parentNode;
    if (idx !== -1) this.parentNode.children.splice(idx, 1, next);
  }
  setAttribute(k, v) {
    this.attrs[k] = String(v);
    if (k === "class") this.className = String(v);
    if (k === "src") this.src = String(v);
    if (k === "alt") this.alt = String(v);
    if (k === "value") this.value = String(v);
    if (k === "open") this.open = Boolean(v);
  }
  getAttribute(k) { return this.attrs[k]; }
  querySelectorAll(sel) {
    const cls = sel.startsWith(".") ? sel.slice(1) : null;
    return findAll(this, (n) => cls && n.classList?.contains(cls));
  }
  querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
  async click() {
    const ev = { currentTarget: this, target: this, preventDefault() {} };
    for (const fn of this.listeners.click || []) await fn(ev);
    if (typeof this.onclick === "function") await this.onclick(ev);
  }
}

function findAll(node, pred, out = []) {
  if (pred(node)) out.push(node);
  for (const child of node.children || []) findAll(child, pred, out);
  return out;
}

function allText(node) {
  if (node.tagName === "#text") return node.textContent || "";
  return (node.children || []).map(allText).join("");
}

const docBody = new FakeNode("body");
globalThis.Node = FakeNode;
globalThis.HTMLElement = FakeNode;
globalThis.document = {
  body: docBody,
  activeElement: null,
  addEventListener() {},
  createElement: (tag) => new FakeNode(tag),
  createElementNS: (_ns, tag) => new FakeNode(tag),
  createTextNode: (text) => new FakeNode("#text", String(text)),
  getElementById: () => null,
};
globalThis.localStorage = { getItem: () => "", setItem: () => {}, removeItem: () => {} };
globalThis.location = { origin: "http://127.0.0.1:8798" };

const { setDeviceKey } = await import("../../assets/js/api.js");
const { showMarkdown } = await import("../../assets/js/chat/markdown.js");
const { notesPanel } = await import("../../assets/js/panels/notes.js");

const flush = async (n = 8) => {
  for (let i = 0; i < n; i++) await new Promise((r) => setTimeout(r, 0));
};

test("M8: wiki embeds ![[pic.png]] render as vault images, support async paired fetch, and block Asset Bus + external pictures in Notes", async () => {
  const box = new FakeNode("div");
  const md = [
    "Wiki embed: ![[pic.png]]",
    "Markdown vault image: ![Diagram](img/chart.png)",
    "Outside image: ![Evil](https://evil.example/a.png)",
    "Asset Bus image: ![Asset](/rpc/v1/assets/00000000-0000-0000-0000-000000000001/blob)",
    "Valid link: [[20 Projects/Catbot|Catbot]]",
    "Broken link: [[Missing note]]",
  ].join("\n\n");

  showMarkdown(box, md, {
    notes: () => {},
    linkState: (t) => t === "20 Projects/Catbot",
    vaultOnlyPictures: true,
    vaultImage: (t) => {
      if (t === "pic.png") return Promise.resolve("blob:paired-pic-png");
      if (t === "img/chart.png") return "/rpc/v1/notes/file?bank=codex&path=img%2Fchart.png";
      return null;
    },
  });

  await flush(3);

  const imgs = findAll(box, (n) => n.tagName === "img");
  assert.equal(imgs.length, 2, "only the two in-vault pictures should render as <img>");
  assert.equal(imgs[0].className, "md-picture");
  assert.equal(imgs[0].src, "blob:paired-pic-png", "wiki embed must resolve async paired-device URL");
  assert.equal(imgs[1].src, "/rpc/v1/notes/file?bank=codex&path=img%2Fchart.png");
  assert.ok(!allText(box).includes("![[pic.png]]"), "wiki embed must not render as literal text");

  const blocked = findAll(box, (n) => n.className === "md-no-picture");
  assert.equal(blocked.length, 2, "external and Asset Bus pictures must be blocked in Notes");

  const buttons = findAll(box, (n) => n.tagName === "button" && n.className === "md-note");
  assert.equal(buttons.length, 1);
  assert.equal(allText(buttons[0]), "Catbot");

  const missing = findAll(box, (n) => n.tagName === "span" && n.className.includes("md-note-missing"));
  assert.equal(missing.length, 1);
  assert.equal(allText(missing[0]), "Missing note");
});

test("M7, S4, S5, S8: Codex Settings dialog Cancel/Save closes cleanly, resets history, search filters project banks, and phone tree refresh keeps expanded folders", async () => {
  let codexPath = "/tmp/test/VaultCodex";
  let codexSource = "Catbot made this";
  let treeFetches = 0;

  globalThis.fetch = async (url, opts = {}) => {
    const u = new URL(url, "http://127.0.0.1:8798");
    const jsonResp = (data, status = 200) => ({
      ok: status >= 200 && status < 300,
      status,
      text: async () => JSON.stringify(data),
    });
    if (u.pathname === "/rpc/v1/settings/codex" && (!opts.method || opts.method === "GET")) {
      return jsonResp({ path: codexPath, source: "own", source_label: codexSource });
    }
    if (u.pathname === "/rpc/v1/settings/codex" && opts.method === "POST") {
      const body = JSON.parse(opts.body);
      codexPath = body.path;
      codexSource = "Chosen in Settings";
      return jsonResp({ ok: true, path: codexPath, source: "saved", source_label: codexSource });
    }
    if (u.pathname === "/rpc/v1/notes/vaults") {
      return jsonResp({
        vaults: [
          { bank: "codex", name: "Codex", path: codexPath },
          { bank: "catbot-memory", name: "Memory", path: "/tmp/test/memory" },
        ],
      });
    }
    if (u.pathname === "/rpc/v1/notes/tree") {
      treeFetches++;
      return jsonResp({
        bank: u.searchParams.get("bank"),
        entries: [
          { path: "20 Projects", is_folder: true },
          { path: "20 Projects/Catbot.md", is_folder: false },
          { path: "00 Home.md", is_folder: false },
        ],
      });
    }
    if (u.pathname === "/rpc/v1/notes/note") {
      const p = u.searchParams.get("path");
      return jsonResp({
        bank: u.searchParams.get("bank"),
        path: p,
        text: `# ${p}\n\nSee [[00 Home]].`,
        properties: [{ key: "type", value: "note" }],
        links: [{ target: "00 Home", resolved: "00 Home.md" }],
        images: [],
        backlinks: [],
      });
    }
    if (u.pathname === "/rpc/v1/memory/search") {
      return jsonResp({
        hits: [
          { bank_id: "project:1234", rel_path: "README.md", title: "Project Doc", snippet: "match" },
          { bank_id: "codex", rel_path: "20 Projects/Catbot.md", title: "Catbot", snippet: "match" },
        ],
      });
    }
    return jsonResp({ error: "not found" }, 404);
  };

  docBody.children = [];
  const root = new FakeNode("div");
  notesPanel.mount(root);
  await flush();

  // S8: expand `20 Projects` folder, open note, click `← Folders` -> tree refreshes and keeps folder expanded!
  const folder = findAll(root, (n) => n.tagName === "details" && n.dataset.folder === "20 Projects")[0];
  assert.ok(folder, "folder 20 Projects must render");
  folder.open = true;
  for (const fn of folder.listeners.toggle || []) fn({ currentTarget: folder });

  const item = findAll(root, (n) => n.tagName === "button" && n.dataset.notePath === "20 Projects/Catbot.md")[0];
  await item.click();
  await flush();

  const beforeReturn = treeFetches;
  const toTreeBtn = findAll(root, (n) => n.tagName === "button" && n.classList.contains("notes-to-tree"))[0];
  await toTreeBtn.click();
  await flush();
  assert.ok(treeFetches > beforeReturn, "S8: returning to folders refreshes the tree");
  const refreshedFolder = findAll(root, (n) => n.tagName === "details" && n.dataset.folder === "20 Projects")[0];
  assert.equal(refreshedFolder.open, true, "S8: expanded folder stays open after refresh");

  // S5: search filters out project:* hits so only supported vaults appear.
  const searchInput = findAll(root, (n) => n.tagName === "input" && n.attrs.type === "search")[0];
  searchInput.value = "catbot";
  const form = findAll(root, (n) => n.tagName === "form")[0];
  for (const fn of form.listeners.submit || []) fn({ preventDefault() {} });
  await flush();
  const hits = findAll(root, (n) => n.classList.contains("thread-hit"));
  assert.equal(hits.length, 1, "S5: project:* search hit must be filtered out");
  assert.ok(allText(hits[0]).includes("codex / 20 Projects/Catbot.md"));

  // M7 + S4: open "Choose another folder" dialog, Cancel closes without error, Save closes and refreshes!
  const chooseBtn = findAll(root, (n) => n.tagName === "button" && allText(n) === "Choose another folder")[0];
  await chooseBtn.click();
  await flush();
  assert.equal(findAll(docBody, (n) => n.classList.contains("modal-card")).length, 1);

  const cancelBtn = findAll(docBody, (n) => n.tagName === "button" && allText(n) === "Cancel")[0];
  await cancelBtn.click();
  await flush();
  assert.equal(findAll(docBody, (n) => n.classList.contains("modal-card")).length, 0, "M7: Cancel must close dialog");

  await chooseBtn.click();
  await flush();
  const pathInput = findAll(docBody, (n) => n.tagName === "input")[0];
  pathInput.value = "/tmp/test/NewCodex";
  const saveBtn = findAll(docBody, (n) => n.tagName === "button" && allText(n) === "Save")[0];
  await saveBtn.click();
  await flush();
  assert.equal(findAll(docBody, (n) => n.classList.contains("modal-card")).length, 0, "M7: Save must close dialog");
  assert.ok(allText(root).includes("/tmp/test/NewCodex"), "M7: updated Codex path must render after Save");
  assert.ok(allText(root).includes("Select a note from the tree to read it."), "S4: reader resets on Codex switch");
});

test("M8 R2: paired-device picture object URLs are revoked when replacing note or closing panel", async () => {
  const created = [];
  const revoked = [];
  const origCreate = globalThis.URL.createObjectURL;
  const origRevoke = globalThis.URL.revokeObjectURL;
  globalThis.URL.createObjectURL = () => {
    const u = `blob:test-${created.length + 1}`;
    created.push(u);
    return u;
  };
  globalThis.URL.revokeObjectURL = (u) => { revoked.push(u); };

  try {
    setDeviceKey("paired-key-revoke-test");
    globalThis.fetch = async (url) => {
      const u = new URL(url, "http://127.0.0.1:8789");
      const jsonResp = (data) => ({ ok: true, status: 200, text: async () => JSON.stringify(data) });
      if (u.pathname === "/rpc/v1/notes/vaults") {
        return jsonResp({ vaults: [{ bank: "codex", name: "Codex" }] });
      }
      if (u.pathname === "/rpc/v1/notes/tree") {
        return jsonResp({
          bank: "codex",
          entries: [
            { path: "A.md", is_folder: false },
            { path: "B.md", is_folder: false },
          ],
        });
      }
      if (u.pathname === "/rpc/v1/notes/note") {
        const p = u.searchParams.get("path");
        const img = p === "A.md" ? "a.png" : "b.png";
        return jsonResp({
          bank: "codex",
          path: p,
          text: `# ${p}\n\n![[${img}]]`,
          properties: [],
          links: [],
          images: [{ target: img, resolved: img }],
          backlinks: [],
        });
      }
      if (u.pathname === "/rpc/v1/notes/file") {
        return { ok: true, status: 200, blob: async () => new Blob(["png"], { type: "image/png" }) };
      }
      return { ok: false, status: 404, text: async () => "{}" };
    };

    const root = new FakeNode("div");
    const cleanup = notesPanel.mount(root);
    await flush();

    // Open Note A -> creates blob:test-1
    await findAll(root, (n) => n.tagName === "button" && n.dataset.notePath === "A.md")[0].click();
    await flush();
    assert.deepEqual(created, ["blob:test-1"]);

    // Open Note B -> must revoke blob:test-1 and create blob:test-2
    await findAll(root, (n) => n.tagName === "button" && n.dataset.notePath === "B.md")[0].click();
    await flush();
    assert.ok(revoked.includes("blob:test-1"), `expected blob:test-1 to be revoked on note switch, revoked=${JSON.stringify(revoked)}`);
    assert.deepEqual(created, ["blob:test-1", "blob:test-2"]);

    // Close panel -> must return a cleanup function and revoke blob:test-2
    assert.equal(typeof cleanup, "function", "notesPanel.mount must return a cleanup function");
    cleanup();
    assert.ok(revoked.includes("blob:test-2"), `expected blob:test-2 to be revoked on panel close, revoked=${JSON.stringify(revoked)}`);
  } finally {
    setDeviceKey("");
    globalThis.URL.createObjectURL = origCreate;
    globalThis.URL.revokeObjectURL = origRevoke;
  }
});

test("S4 R2: superseded async openNote response does not overwrite newer note", async () => {
  let resolveSlowA = null;
  globalThis.fetch = async (url) => {
    const u = new URL(url, "http://127.0.0.1:8798");
    const jsonResp = (data) => ({ ok: true, status: 200, text: async () => JSON.stringify(data) });
    if (u.pathname === "/rpc/v1/settings/codex") {
      return jsonResp({ path: "/tmp/c", source: "own", source_label: "Catbot made this" });
    }
    if (u.pathname === "/rpc/v1/notes/vaults") {
      return jsonResp({ vaults: [{ bank: "codex", name: "Codex" }] });
    }
    if (u.pathname === "/rpc/v1/notes/tree") {
      return jsonResp({
        bank: "codex",
        entries: [
          { path: "SlowA.md", is_folder: false },
          { path: "FastB.md", is_folder: false },
        ],
      });
    }
    if (u.pathname === "/rpc/v1/notes/note") {
      const p = u.searchParams.get("path");
      if (p === "SlowA.md") {
        return await new Promise((resolve) => {
          resolveSlowA = () => resolve(jsonResp({
            bank: "codex",
            path: "SlowA.md",
            text: "# STALE_NOTE_A",
            properties: [],
            links: [],
            images: [],
            backlinks: [],
          }));
        });
      }
      return jsonResp({
        bank: "codex",
        path: "FastB.md",
        text: "# CURRENT_NOTE_B",
        properties: [],
        links: [],
        images: [],
        backlinks: [],
      });
    }
    return { ok: false, status: 404, text: async () => "{}" };
  };

  const root = new FakeNode("div");
  notesPanel.mount(root);
  await flush();

  // Start slow request for SlowA, then click FastB before SlowA returns.
  findAll(root, (n) => n.tagName === "button" && n.dataset.notePath === "SlowA.md")[0].click();
  await flush();
  findAll(root, (n) => n.tagName === "button" && n.dataset.notePath === "FastB.md")[0].click();
  await flush();

  assert.ok(allText(root).includes("CURRENT_NOTE_B"), "FastB should be rendered");
  // Now the superseded SlowA response arrives late — it MUST be ignored!
  resolveSlowA();
  await flush();
  assert.ok(allText(root).includes("CURRENT_NOTE_B"), "S4: newer note FastB must remain visible");
  assert.ok(!allText(root).includes("STALE_NOTE_A"), "S4: superseded SlowA response must not overwrite FastB");
});

test("S4 R3: Settings Save invalidates in-flight search and clears shown search results", async () => {
  let resolveSlowSearch = null;
  let codexPath = "/tmp/test/OldCodex";

  globalThis.fetch = async (url, opts = {}) => {
    const u = new URL(url, "http://127.0.0.1:8798");
    const jsonResp = (data) => ({ ok: true, status: 200, text: async () => JSON.stringify(data) });
    if (u.pathname === "/rpc/v1/settings/codex" && (!opts.method || opts.method === "GET")) {
      return jsonResp({ path: codexPath, source: "own", source_label: "Catbot made this" });
    }
    if (u.pathname === "/rpc/v1/settings/codex" && opts.method === "POST") {
      codexPath = JSON.parse(opts.body).path;
      return jsonResp({ ok: true, path: codexPath, source: "saved", source_label: "Chosen in Settings" });
    }
    if (u.pathname === "/rpc/v1/notes/vaults") {
      return jsonResp({ vaults: [{ bank: "codex", name: "Codex", path: codexPath }] });
    }
    if (u.pathname === "/rpc/v1/notes/tree") {
      return jsonResp({ bank: "codex", entries: [{ path: "00 Home.md", is_folder: false }] });
    }
    if (u.pathname === "/rpc/v1/memory/search") {
      return await new Promise((resolve) => {
        resolveSlowSearch = () => resolve(jsonResp({
          hits: [{ bank_id: "codex", rel_path: "OldHit.md", title: "STALE_SEARCH_HIT", snippet: "old" }],
        }));
      });
    }
    return { ok: false, status: 404, text: async () => "{}" };
  };

  docBody.children = [];
  const root = new FakeNode("div");
  notesPanel.mount(root);
  await flush();

  // Start an in-flight search.
  const searchInput = findAll(root, (n) => n.tagName === "input" && n.attrs.type === "search")[0];
  searchInput.value = "stale";
  const form = findAll(root, (n) => n.tagName === "form")[0];
  for (const fn of form.listeners.submit || []) fn({ preventDefault() {} });
  await flush();

  // Save a new Codex folder in Settings BEFORE the search resolves.
  const chooseBtn = findAll(root, (n) => n.tagName === "button" && allText(n) === "Choose another folder")[0];
  await chooseBtn.click();
  await flush();
  const pathInput = findAll(docBody, (n) => n.tagName === "input")[0];
  pathInput.value = "/tmp/test/NewCodex";
  const saveBtn = findAll(docBody, (n) => n.tagName === "button" && allText(n) === "Save")[0];
  await saveBtn.click();
  await flush();

  // Now the old in-flight search resolves late -> must be ignored and search results must stay hidden/cleared!
  resolveSlowSearch();
  await flush();

  const browserEl = findAll(root, (n) => n.classList.contains("notes-browser"))[0];
  assert.equal(browserEl.hidden, false, "S4 R3: browser must be visible after Settings Save");
  assert.equal(searchInput.value, "", "S4 R3: search input must be cleared on Settings Save");
  assert.equal(findAll(root, (n) => n.classList.contains("thread-hit")).length, 0, "S4 R3: late search hit must not render after Settings Save");
  assert.ok(!allText(root).includes("STALE_SEARCH_HIT"), "S4 R3: stale search text must not appear");
});
