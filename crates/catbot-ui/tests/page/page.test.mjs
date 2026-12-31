// The page in a real browser, against the stand-in server. Run: node --test crates/catbot-ui/tests/page/
// It needs Playwright and its Chromium on this computer, and skips without them.
import test, { before, after } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import path from "node:path";
import { startStandIn } from "./stand_in.mjs";
import { PNG } from "./fake_data.mjs";

const findPlaywright = () => {
  const need = createRequire(import.meta.url);
  for (const at of ["playwright", path.join(process.execPath, "../../lib/node_modules/playwright")]) try { return need(at); } catch { /* next */ }
  return null;
};
const playwright = findPlaywright();
const skip = playwright ? false : "Playwright is not on this computer";
let browser;
const servers = new Set();
before(async () => { if (playwright) browser = await playwright.chromium.launch({ args: ["--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"] }); });
after(async () => {
  for (const server of servers) server.close();
  await browser?.close();
});

/** Opens the page on Codemonkey's main chat. Fails the test for any script error or refused load. */
async function open(options = {}, context = {}) {
  const server = await startStandIn(options);
  servers.add(server);
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 920 }, colorScheme: "dark", ...context });
  ctx.setDefaultTimeout(8000);
  const page = await ctx.newPage();
  const errors = [];
  page.on("pageerror", (e) => /document is sandboxed/.test(e) || errors.push(String(e.stack || e)));
  page.on("console", (m) => { if (m.type() === "error" && !/sandboxed|Failed to load resource|ERR_/.test(m.text())) errors.push(m.text()); });
  const outside = [];
  page.on("request", (r) => { if (!r.url().startsWith(server.url) && !/^(data|blob):/.test(r.url())) outside.push(r.url()); });
  await page.addInitScript(() => { if (!localStorage.getItem("catbot_v2_bot")) localStorage.setItem("catbot_v2_bot", "codemonkey"); });
  await page.goto(server.url);
  const box = page.locator(".chat-view:not([hidden]) .composer textarea");
  return {
    page, server, box, ctx, errors,
    say: async (words) => { await box.fill(words); await box.press("Enter"); },
    calls: (method, p) => server.calls.filter((c) => c.method === method && c.path.startsWith(p)),
    done: async () => { await ctx.close(); server.close(); servers.delete(server); assert.deepEqual(errors, []); assert.deepEqual(outside, [], "nothing loads from outside"); },
  };
}
const last = (page) => page.locator(".msg-list .msg").last();
const idle = (page) => page.locator(".live").waitFor({ state: "hidden" });

test("words arrive live, the box keeps its text, focus and cursor, and the finished reply stays", { skip }, async () => {
  const t = await open({ wordDelay: 90 });
  await t.say("think and use a tool please");
  await t.page.locator(".live .thinking").waitFor();
  await t.page.locator(".live .steps").waitFor();
  await t.box.pressSequentially("next words", { delay: 20 });
  await t.box.press("ArrowLeft");
  await t.page.locator(".live .msg-words", { hasText: "I read" }).waitFor();
  await idle(t.page);
  assert.equal(await t.box.inputValue(), "next words");
  assert.deepEqual(await t.box.evaluate((b) => [document.activeElement === b, b.selectionStart]), [true, 9]);
  assert.match(await last(t.page).innerText(), /I read: think and use a tool please/);
  assert.equal(await last(t.page).locator("strong", { hasText: "think and" }).count(), 1);
  await last(t.page).locator(".steps > summary").click();
  await last(t.page).locator(".step > summary").click();
  assert.match(await last(t.page).locator(".step").innerText(), /Ran cargo test[\s\S]*"command": "cargo test"[\s\S]*100 passed/);
  await t.done();
});

test("a reply's Markdown shows as headings, lists, tables, code with Copy, links outside and Asset Bus pictures", { skip }, async () => {
  const t = await open({}, { permissions: ["clipboard-read", "clipboard-write"] });
  const md = t.page.locator(".msg-list .md").first();
  await md.locator("img.md-picture").waitFor();
  assert.equal(await md.locator(".md-h2").innerText(), "What I found");
  assert.equal(await md.locator("ol > li").count(), 2);
  assert.equal(await md.locator("ol ul > li").count(), 2);
  assert.deepEqual(await md.locator("td").allInnerTexts(), ["Link", "40 s", "12 s", "Web", "80 s", "41 s"]);
  const link = md.locator("a", { hasText: "Cargo book" });
  assert.deepEqual([await link.getAttribute("href"), await link.getAttribute("target")], ["https://doc.rust-lang.org/cargo/", "_blank"]);
  await md.locator(".md-copy").click();
  assert.match(await t.page.evaluate(() => navigator.clipboard.readText()), /println!\("<b>not html<\/b>"\);/);
  await t.done();
});

test("words from a bot never become HTML, script or an outside request", { skip }, async () => {
  const t = await open();
  await t.say("evil");
  await t.page.locator(".live").waitFor();
  await idle(t.page);
  const reply = last(t.page).locator(".msg-words");
  assert.match(await reply.innerText(), /<img src=x onerror=/);
  assert.equal(await reply.locator("script,svg[onload],iframe,img").count(), 0);
  assert.deepEqual(await reply.locator("a").evaluateAll((l) => l.map((a) => a.href)), []);
  assert.equal(await t.page.evaluate(() => window.pwned), undefined);
  // The same from every other way in: a bot's name and colour, a question, a file's name, a page's title.
  Object.assign(t.server.world.bots[1], { name: "<img src=x onerror=window.pwned=2>", color: "#\"><script>window.pwned=3</script>" });
  t.server.world.pages[0].title = "<img src=x onerror=window.pwned=4>";
  t.server.world.assets[0].filename = "\"><img src=x onerror=window.pwned=5>";
  await t.page.reload();
  await t.page.locator("#sse-pill", { hasText: "live" }).waitFor();
  t.server.publish("ask.opened", { ask: { ask_id: "a", turn_id: "b", thread_id: null, bot_id: "codemonkey", action_kind: "<b>x", summary: "<img src=x onerror=window.pwned=6>", detail: "<script>window.pwned=7</script>", choices: ["<i>c</i>"] } });
  await t.page.locator(".chat-view .ask-card").waitFor();
  await t.page.waitForTimeout(300);
  assert.equal(await t.page.evaluate(() => window.pwned), undefined);
  assert.equal(await t.page.locator("img[src='x']").count(), 0);
  await t.done();
});

test("several questions stay open at once, show everything, and each takes its own answer", { skip }, async () => {
  const t = await open();
  await t.say("ask two choice");
  const cards = t.page.locator(".chat-view .ask-card");
  await cards.nth(2).waitFor();
  assert.match(await cards.nth(0).locator(".ask-detail").innerText(), /rm -rf \.\/target\n# and then\ncargo build/);
  await t.page.waitForTimeout(500);
  // A double click answers one question, not the one that moves up under it.
  await cards.nth(0).locator("[data-answer=allow_once]").dblclick();
  await t.page.waitForFunction(() => document.querySelectorAll(".chat-view .ask-card").length === 2);
  assert.equal(t.server.world.asks.size, 2);
  await t.page.waitForTimeout(500);
  await cards.nth(0).locator("input").fill("not that file");
  await cards.nth(0).locator("[data-answer=deny]").click();
  await t.page.waitForFunction(() => document.querySelectorAll(".chat-view .ask-card").length === 1);
  await t.page.waitForTimeout(500);
  await cards.nth(0).locator("input").fill("Lisbon");
  await cards.nth(0).locator("input").press("Enter");
  await idle(t.page);
  assert.match(await last(t.page).innerText(), /You said allow_once and deny and Lisbon/);
  assert.deepEqual(t.calls("POST", "/rpc/v1/asks/").map((c) => JSON.parse(c.body)), [{ answer: "allow_once" }, { answer: "deny", reason: "not that file" }, { answer: "choice", text: "Lisbon" }]);
  await t.done();
});

test("no question is missed: not one asked while the page opens, nor one whose event was lost", { skip }, async () => {
  const t = await open({ wordDelay: 100 });
  const ask = (what) => fetch(`${t.server.url}/__test/${what}`, { method: "POST", body: "{}" });
  await t.page.route("**/stream/v1/events*", async (r) => { await new Promise((ok) => setTimeout(ok, 500)); await r.continue(); });
  await t.page.reload();
  await t.page.locator(".msg-list .msg").first().waitFor();
  await ask("ask");
  await t.page.locator(".chat-view .ask-card").waitFor();
  // While a bot works the page looks again by itself.
  await ask("silent-ask");
  await t.say("long");
  await t.page.locator(".chat-view .ask-card", { hasText: "Run ls" }).waitFor({ timeout: 14000 });
  assert.equal(await t.page.locator(".chat-view .ask-card").count(), 2);
  await t.done();
});

test("an answer that fails leaves the question open and says so; the Inbox shows it too", { skip }, async () => {
  const t = await open();
  await t.page.locator(".msg-list .msg").first().waitFor();
  await fetch(`${t.server.url}/__test/ask`, { method: "POST", body: JSON.stringify({ detail: "cargo publish" }) });
  await t.page.locator(".chat-view .ask-card").waitFor();
  await t.page.locator("[data-dock=inbox]").click();
  await t.page.locator("[data-widget=inbox] .ask-card", { hasText: "cargo publish" }).waitFor();
  assert.match(await t.page.title(), /^\(3\)/);
  await t.page.route("**/rpc/v1/asks/*/answer", (r) => r.fulfill({ status: 500, json: { error: "the desk is closed" } }));
  await t.page.waitForTimeout(500);
  await t.page.locator(".chat-view [data-answer=always]").click();
  await t.page.locator(".chat-view .ask-problem", { hasText: "the desk is closed" }).waitFor();
  assert.equal(t.server.world.asks.size, 1);
  await t.page.unroute("**/rpc/v1/asks/*/answer");
  await t.page.locator(".chat-view [data-answer=always]").click();
  await t.page.locator(".ask-card").first().waitFor({ state: "detached" });
  await t.done();
});

test("a message to a busy bot waits; Steer now, Take back and Stop work; an early end offers Continue", { skip }, async () => {
  const t = await open({ wordDelay: 60 });
  await t.say("long");
  await t.page.locator(".live .msg-words p").first().waitFor();
  await t.say("one more thing");
  await t.page.locator(".held", { hasText: "Waits until" }).waitFor();
  await t.page.getByRole("button", { name: "Steer now" }).click();
  await t.page.locator(".toast", { hasText: "has your words" }).waitFor();
  assert.equal([...t.server.world.turns.values()][0].steered, "one more thing");
  assert.equal(t.server.world.turns.size, 1);
  await t.say("and another");
  await t.page.locator(".held", { hasText: "Waits until" }).getByRole("button", { name: "Take back" }).click();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea").value === "and another");
  await t.box.fill("");
  await t.page.getByRole("button", { name: "■ Stop", exact: true }).click();
  await idle(t.page);
  await t.page.getByRole("button", { name: "Continue" }).click();
  await t.page.locator(".msg-list .msg", { hasText: "go on" }).waitFor();
  assert.equal(await t.page.getByRole("button", { name: "Continue" }).count(), 0);
  await t.done();
});

test("a reload or a lost feed in the middle of a turn loses no word and repeats none", { skip }, async () => {
  const t = await open({ wordDelay: 25 });
  await t.say("long");
  await t.page.locator(".live", { hasText: "Line 3 " }).waitFor();
  await t.page.reload();
  await t.page.locator(".live", { hasText: "Line 6 " }).waitFor();
  assert.match(await t.page.locator(".live .msg-words").innerText(), /^Line 1 of a long answer\.\s+Line 2 /);
  await fetch(`${t.server.url}/__test/drop-streams`, { method: "POST" });
  await t.page.locator("#sse-pill", { hasText: "live" }).waitFor();
  await t.page.locator(".live", { hasText: "Line 25 " }).waitFor({ timeout: 15000 });
  const text = await t.page.locator(".live .msg-words").innerText();
  const numbers = [...text.matchAll(/Line (\d+) of a long answer\./g)].map((m) => Number(m[1]));
  assert.deepEqual(numbers, numbers.map((_, i) => i + 1));
  await idle(t.page);
  assert.equal((await last(t.page).innerText()).match(/Line \d+ of/g).length, 60);
  await t.done();
});

test("a turn that ends while the feed is away still shows its reply", { skip }, async () => {
  const t = await open({ wordDelay: 5 });
  await t.page.route("**/stream/v1/events*", (r) => r.abort());
  await fetch(`${t.server.url}/__test/drop-streams`, { method: "POST" });
  await t.page.locator("#sse-pill", { hasText: "Reconnecting" }).waitFor();
  await t.say("quick");
  await t.page.waitForTimeout(400);
  await t.page.unroute("**/stream/v1/events*");
  await t.page.locator(".msg-list .msg-bot", { hasText: "I read: quick" }).waitFor({ timeout: 15000 });
  await idle(t.page);
  await t.done();
});

test("reading older words is not pulled down by new ones", { skip }, async () => {
  const t = await open({ wordDelay: 10 });
  await t.say("long");
  await t.page.locator(".live", { hasText: "Line 12 " }).waitFor();
  const at = () => t.page.locator(".chat-view:not([hidden]) .chat-scroll").evaluate((s) => [s.scrollTop, s.scrollHeight - s.scrollTop - s.clientHeight]);
  assert.ok((await at())[1] < 50, "it follows while the person is at the end");
  await t.page.locator(".chat-scroll").first().hover();
  await t.page.mouse.wheel(0, -500);
  await t.page.waitForTimeout(500);
  const [top] = await at();
  await t.page.locator(".live", { hasText: "Line 30 " }).waitFor();
  assert.ok(Math.abs((await at())[0] - top) < 3);
  await t.page.getByRole("button", { name: "↓ New words" }).click();
  assert.ok((await at())[1] < 50);
  await t.done();
});

test("a refused message comes back into the box with the reason", { skip }, async () => {
  const t = await open();
  await t.say("please refuse this");
  await t.page.locator(".toast-error", { hasText: "This bot has no AI yet" }).waitFor();
  assert.equal(await t.box.inputValue(), "please refuse this");
  assert.equal(await t.page.locator(".msg.pending").count(), 0);
  await t.say("now fail");
  await t.page.locator(".msg-note .problem", { hasText: "The AI stopped answering" }).waitFor();
  await t.done();
});

test("files attach by button, drop and paste, show progress, come off, and go with the message", { skip }, async () => {
  const t = await open();
  await t.page.locator(".chat-view:not([hidden]) input[type=file]").setInputFiles([{ name: "naïve plan.txt", mimeType: "text/plain", buffer: Buffer.from("plan") }, { name: "wrong.txt", mimeType: "text/plain", buffer: Buffer.from("x") }]);
  await t.page.locator(".tray-item.ready").nth(1).waitFor();
  await t.page.getByRole("button", { name: "Take off wrong.txt" }).click();
  const give = (kind, target) => t.page.evaluate(([k, sel, b64]) => {
    const data = new DataTransfer();
    data.items.add(new File([Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))], k === "drop" ? "dropped.png" : "image.png", { type: "image/png" }));
    const el = document.querySelector(sel);
    if (k === "drop") for (const type of ["dragenter", "dragover", "drop"]) el.dispatchEvent(new DragEvent(type, { dataTransfer: data, bubbles: true, cancelable: true }));
    else el.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  }, [kind, target, PNG.toString("base64")]);
  await give("drop", ".chat-view");
  await give("paste", ".composer textarea");
  await t.page.locator(".tray-item.ready").nth(2).waitFor();
  await t.say("look at these");
  await t.page.locator(".msg-user .file-chip", { hasText: "naïve plan.txt" }).waitFor();
  assert.equal(await t.page.locator(".msg-user img.md-picture").count(), 2);
  assert.equal(JSON.parse(t.calls("POST", "/rpc/v1/turns")[0].body).attachments.length, 3);
  assert.equal(await t.page.locator(".tray-item").count(), 0);
  await idle(t.page);
  // A page a bot or a person attached is shown as its text, never opened.
  await t.page.locator(".chat-view:not([hidden]) input[type=file]").setInputFiles([{ name: "a.html", mimeType: "text/html", buffer: Buffer.from("<script>window.pwned=1</script>") }]);
  await t.page.locator(".tray-item.ready").waitFor();
  await t.say("and this");
  await t.page.locator(".file-chip", { hasText: "a.html" }).click();
  await t.page.locator(".modal-card pre", { hasText: "<script>window.pwned=1</script>" }).waitFor();
  assert.equal(await t.page.locator(".modal-card a[target=_blank]").count(), 0);
  await t.done();
});

test("@ names a bot, / names a command, and commands run", { skip }, async () => {
  const t = await open();
  await t.box.pressSequentially("ask @pal");
  await t.page.locator(".suggest-item", { hasText: "@palette" }).waitFor();
  await t.box.press("Tab");
  assert.equal(await t.box.inputValue(), "ask @palette ");
  await t.box.fill("");
  await t.box.pressSequentially("/con");
  await t.box.press("Enter");
  await t.box.press("Enter");
  await t.page.locator(".modal-card", { hasText: "41.2K of 200.0K tokens" }).waitFor();
  await t.page.getByRole("button", { name: "Shorten this chat" }).click();
  await t.page.locator(".toast", { hasText: "now a summary" }).waitFor();
  await t.page.locator(".modal-card").getByRole("button", { name: "Close" }).click();
  await t.say("/delegate @palette draw a cat");
  await t.page.locator(".toast", { hasText: "Palette has the work" }).waitFor();
  assert.equal(JSON.parse(t.calls("POST", "/rpc/v1/team/dispatch")[0].body).to_bot, "palette");
  assert.equal(t.calls("POST", "/rpc/v1/turns").length, 0);
  await t.done();
});

test("each chat keeps its own draft, also after a reload and on the server", { skip }, async () => {
  const t = await open();
  await t.page.locator(".msg-list .msg").first().waitFor();
  await t.box.fill("half a thought");
  await t.page.locator(".bot-row", { hasText: "Palette" }).click();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea").value === "");
  await t.page.locator(".bot-row", { hasText: "Codemonkey" }).click();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea").value === "half a thought");
  await t.page.reload();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea")?.value === "half a thought");
  await t.page.waitForTimeout(100);
  assert.equal(t.server.world.main.draft, "half a thought");
  // Another device, with nothing of its own, gets the server's.
  await t.page.evaluate(() => localStorage.removeItem("catbot_v2_drafts"));
  await t.page.reload();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea")?.value === "half a thought");
  await t.done();
});

test("chats: search, rename, folder, archive, Main, branch and reactions", { skip }, async () => {
  const t = await open();
  const menu = async (row, item) => { await t.page.locator(".thread-row", { hasText: row }).getByRole("button", { name: /^More/ }).click(); await t.page.getByRole("menuitem", { name: item }).click(); };
  await t.page.getByRole("button", { name: "☰ Chats" }).click();
  await t.page.locator(".thread-head", { hasText: "📁 Work" }).waitFor();
  await menu("Fix the login page", "Rename…");
  await t.page.locator(".modal-card input").fill("Login");
  await t.page.locator(".modal-card input").press("Enter");
  await t.page.locator(".thread-row", { hasText: "Login" }).waitFor();
  await menu("Login", "Make it the Main chat");
  await t.page.locator(".thread-row", { hasText: "★ Login" }).waitFor();
  await menu("Login", "Archive");
  await t.page.locator("summary", { hasText: "Archive (2)" }).waitFor();
  await t.page.getByLabel("Search chats").fill("build spends");
  await t.page.locator(".thread-hit", { hasText: "Main chat" }).click();
  const reply = t.page.locator(".msg-list .msg-bot").first();
  await reply.getByRole("button", { name: "More for this message" }).click();
  await t.page.getByRole("menuitem", { name: "React…" }).click();
  await t.page.getByRole("menuitem", { name: "🎉" }).click();
  await reply.locator(".reaction", { hasText: "🎉" }).waitFor();
  await reply.getByRole("button", { name: "More for this message" }).click();
  await t.page.getByRole("menuitem", { name: /^Branch/ }).click();
  await t.page.waitForFunction(() => document.querySelector("#thread-select").selectedOptions[0]?.text === "Main chat (branch)");
  await t.done();
});

test("the board docks, resizes and folds, saves it, and moves the message box without emptying it", { skip }, async () => {
  const t = await open();
  await t.page.locator(".msg-list .msg").first().waitFor();
  await t.box.fill("stay here");
  const head = await t.page.locator("[data-widget=projects] .panel-head").boundingBox();
  const chat = await t.page.locator("[data-widget=chat]").boundingBox();
  await t.page.mouse.move(head.x + 200, head.y + 10);
  await t.page.mouse.down();
  await t.page.mouse.move(chat.x + 200, chat.y + chat.height - 60, { steps: 8 });
  assert.match(await t.page.locator("#drag-ghost").innerText(), /Projects → Below Bot Chat/);
  await t.page.mouse.up();
  assert.deepEqual(await t.page.locator("[data-col-idx='1'] .widget-box").evaluateAll((l) => l.map((e) => e.dataset.widget)), ["chat", "projects"]);
  const bar = await t.page.locator(".resizer").first().boundingBox();
  await t.page.mouse.move(bar.x + 5, bar.y + 300);
  await t.page.mouse.down();
  await t.page.mouse.move(bar.x + 105, bar.y + 300, { steps: 4 });
  await t.page.mouse.up();
  assert.ok((await t.page.locator(".resizer").first().boundingBox()).x > bar.x + 90);
  await t.page.locator("[data-widget=projects] [data-do=fold]").press("Enter");
  assert.ok(await t.page.locator("[data-widget=projects]").evaluate((e) => e.classList.contains("collapsed") && document.activeElement.dataset.do === "fold"));
  assert.equal(await t.box.inputValue(), "stay here");
  await t.page.waitForTimeout(400);
  assert.equal(t.server.world.board.columns[1].widgets[1].id, "projects");
  await t.page.reload();
  await t.page.locator("[data-col-idx='1'] [data-widget=projects].collapsed").waitFor();
  await t.done();
});

const PANELS = ["ais", "usage", "teammap", "tasks", "handoffs", "bursts", "chief", "schedules", "later", "triggers", "apps", "email", "skills", "secrets", "computers", "pictures", "comfyui", "blender", "pages", "memory", "voice", "appearance", "devices", "audit", "v1", "recovery", "sandbox", "expansions"];
async function everyPanel(t) {
  await t.page.locator("[data-dock=settings]").click();
  const words = {};
  for (const id of PANELS) {
    await t.page.locator(`[data-panel=${id}]`).click();
    await t.page.waitForFunction(() => !document.querySelector(".panel-page")?.innerText.includes("Loading…"));
    words[id] = await t.page.locator(".panel-page").innerText();
  }
  assert.equal(await t.page.locator(".panel-nav-item").count(), PANELS.length);
  return words;
}

test("every panel opens and shows what the server says", { skip }, async () => {
  const t = await open();
  const words = await everyPanel(t);
  for (const [id, has] of Object.entries({ ais: /Signed in with an account \(3\)[\s\S]*Claude Code[\s\S]*Grok CLI/, usage: /88% used/, teammap: /Headquarters/, tasks: /To do \(1\)/, handoffs: /Architect → Codemonkey/, bursts: /Check each crate[\s\S]*The page is written/, chief: /Moxie moved/, schedules: /Every day at 8:30/, triggers: /On a new page/, apps: /FILES|Files/, email: /Hello/, skills: /Tidy a folder/, secrets: /op:\/\/Bots\/Mail/, computers: /off/, comfyui: /Does not answer/, blender: /Answers/, pages: /Snake/, audit: /cargo build/, devices: /Phone/ })) assert.match(words[id], has, id);
  await t.done();
});

test("with none of the new routes the page still works, and says plainly what is not ready", { skip }, async () => {
  const gone = ["/rpc/v1/turns", "/rpc/v1/asks", "/rpc/v1/inbox", "/rpc/v1/handoffs", "/rpc/v1/tasks", "/rpc/v1/schedule", "/rpc/v1/usage", "/rpc/v1/chief/", "/rpc/v1/bursts", "/rpc/v1/reviews", "/rpc/v1/team/archived", "/rpc/v1/secrets", "/rpc/v1/computers", "/rpc/v1/pictures", "/rpc/v1/comfyui", "/rpc/v1/blender", "/rpc/v1/skills", "/rpc/v1/mcp", "/rpc/v1/email", "/rpc/v1/memory", "/rpc/v1/chats", "/rpc/v1/voice", "/rpc/v1/triggers", "/rpc/v1/jobs", "/rpc/v1/cloud", "/rpc/v1/drive/targets"];
  const t = await open({ missing: gone });
  await t.page.locator(".msg-list .msg").first().waitFor();
  await t.say("hello");
  await t.page.locator(".toast-error", { hasText: "cannot start a turn yet" }).waitFor();
  assert.equal(await t.box.inputValue(), "hello");
  await t.page.getByRole("button", { name: "Close" }).last().click();
  const words = await everyPanel(t);
  for (const id of ["usage", "tasks", "handoffs", "bursts", "chief", "schedules", "later", "triggers", "apps", "email", "skills", "secrets", "computers", "pictures", "comfyui", "blender", "voice"]) assert.match(words[id], /not ready in this copy/, id);
  await t.done();
});

test("a bot's settings keep what they do not show, and save stand-ins and folders in order", { skip }, async () => {
  const t = await open();
  t.server.world.bots[1].something_new = 7;
  await t.page.getByRole("button", { name: "✎ Edit Bot & AI" }).click();
  const form = t.page.locator(".modal-card");
  await form.locator("summary", { hasText: "Stand-in AIs" }).click();
  for (const engine of ["ollama", "claude"]) { await form.getByRole("button", { name: "+ Stand-in AI" }).click(); await form.locator("select[aria-label^='Stand-in']").last().selectOption(engine); }
  await form.getByRole("button", { name: "Earlier" }).last().click();
  await form.locator("summary", { hasText: "Folders" }).click();
  await form.getByRole("button", { name: "+ Folder" }).click();
  await form.getByLabel("Folder 1").fill("/tmp/docs");
  await form.getByLabel("What it may do there").selectOption("write");
  await form.getByRole("button", { name: "Save", exact: true }).click();
  await form.waitFor({ state: "detached" });
  const saved = t.server.world.bots[1];
  assert.deepEqual(saved.backups, [{ engine: "claude", model: null }, { engine: "ollama", model: null }]);
  assert.deepEqual(saved.extra_folders, [{ path: "/tmp/docs", mode: "write" }]);
  assert.equal(saved.something_new, 7);
  await t.done();
});

test("the Team map moves a bot to another team, after asking", { skip }, async () => {
  const t = await open();
  await t.page.locator("[data-dock=team]").click();
  const bot = t.page.locator(".map-bot", { hasText: "Scout" });
  await bot.waitFor();
  await t.page.locator(".workspace-grid.is-transitioning").waitFor({ state: "hidden" });
  const from = await bot.boundingBox();
  const to = await t.page.locator(".map-team[data-team=studio]").boundingBox();
  await t.page.mouse.move(from.x + from.width / 3, from.y + from.height / 2);
  await t.page.mouse.down();
  await t.page.mouse.move(to.x + to.width / 3, to.y + to.height / 2, { steps: 6 });
  await t.page.mouse.up();
  assert.equal(t.server.world.bots[4].team_id, null);
  await t.page.getByRole("button", { name: "Move", exact: true }).click();
  await t.page.locator(".map-team[data-team=studio] .map-bot", { hasText: "Scout" }).waitFor();
  assert.equal(t.server.world.bots[4].team_id, "studio");
  await t.done();
});

test("what a turn changed can be read, undone and put back", { skip }, async () => {
  const t = await open();
  await t.page.locator(".msg-list .msg").first().waitFor();
  await t.page.getByRole("button", { name: "↶ Undo", exact: true }).click();
  const box = t.page.locator(".modal-card").first();
  await box.locator("pre", { hasText: "changed  src/main.rs  +3 −1" }).waitFor();
  await box.locator("summary", { hasText: "Every change" }).click();
  await box.locator("pre", { hasText: "+<b>new line</b>" }).waitFor();
  await box.getByRole("button", { name: "↶ Undo this" }).click();
  await t.page.getByRole("button", { name: "Undo", exact: true }).click();
  await t.page.locator(".toast", { hasText: "Left alone, because they changed again since: notes.md" }).waitFor();
  await box.getByRole("button", { name: "↷ Put it back" }).click();
  await box.getByRole("button", { name: "↶ Undo this" }).waitFor();
  await t.done();
});

test("a webhook trigger shows its address once; a skill is saved as a SKILL.md", { skip }, async () => {
  const t = await open();
  await t.page.locator("[data-dock=settings]").click();
  await t.page.locator("[data-panel=triggers]").click();
  await t.page.getByRole("button", { name: "+ Trigger" }).click();
  const form = t.page.locator(".modal-card").last();
  await form.getByLabel("Name").fill("Deploys");
  await form.getByLabel("It starts when").selectOption("webhook");
  await form.getByLabel("What it does").fill("Say so.");
  await form.getByRole("button", { name: "Save" }).click();
  await t.page.locator(".modal-card pre", { hasText: "/hooks/secret-key-1234" }).waitFor();
  await t.page.locator(".modal-card").last().getByRole("button", { name: "Close" }).click();
  await t.page.locator("[data-panel=skills]").click();
  await t.page.getByRole("button", { name: "+ Skill" }).click();
  await form.getByLabel(/^Name/).fill("sort-mail");
  await form.getByLabel(/^When to use/).fill('For "mail": sort it');
  await form.getByLabel(/^What to do/).fill("1. Open it");
  await form.getByRole("button", { name: "Save" }).click();
  await t.page.waitForFunction(() => document.querySelectorAll(".modal-card").length === 0);
  assert.equal(JSON.parse(t.calls("POST", "/rpc/v1/skills")[0].body).text, '---\nname: sort-mail\ndescription: "For \\"mail\\": sort it"\n---\n\n1. Open it\n');
  await t.done();
});

test("notes browser: open panel, folder, note, link, Back, backlink at desktop and phone width", { skip }, async () => {
  // Desktop width
  const t = await open();
  await t.page.locator("[data-dock=settings]").click();
  await t.page.locator("[data-panel=memory]").click();
  await t.page.locator(".notes-folder[data-folder='20 Projects'] > summary").click();
  await t.page.locator(".notes-item[data-note-path='20 Projects/Catbot.md']").click();
  await t.page.locator(".notes-reader", { hasText: "codex / 20 Projects/Catbot.md" }).waitFor();
  await t.page.locator(".notes-props", { hasText: "project" }).waitFor();
  assert.match(await t.page.locator(".notes-reader").innerText(), /<b>plain<\/b>/);
  // Follow a [[link]]
  await t.page.locator(".notes-reader .md-note", { hasText: "Ada" }).click();
  await t.page.locator(".notes-reader", { hasText: "codex / 10 People/Ada.md" }).waitFor();
  // Go Back
  await t.page.getByRole("button", { name: "← Back" }).click();
  await t.page.locator(".notes-reader", { hasText: "codex / 20 Projects/Catbot.md" }).waitFor();
  // Open a backlink
  await t.page.locator(".notes-backlink", { hasText: "00 Home" }).click();
  await t.page.locator(".notes-reader", { hasText: "codex / 00 Home.md" }).waitFor();
  // Missing link is distinct and does nothing when clicked
  const missing = t.page.locator(".notes-reader .md-note-missing", { hasText: "Missing note" });
  await missing.waitFor();
  await missing.click();
  await t.page.locator(".notes-reader", { hasText: "codex / 00 Home.md" }).waitFor();
  // Settings dialog Cancel and Save work cleanly without throwing (`M7`)
  await t.page.getByRole("button", { name: "Choose another folder" }).click();
  await t.page.locator(".modal-card").waitFor();
  await t.page.locator(".modal-card").getByRole("button", { name: "Cancel" }).click();
  await t.page.locator(".modal-card").waitFor({ state: "detached" });
  await t.page.getByRole("button", { name: "Choose another folder" }).click();
  await t.page.getByLabel("Codex folder path").fill("/tmp/catbot-test/AltCodex");
  await t.page.locator(".modal-card").getByRole("button", { name: "Save" }).click();
  await t.page.locator(".modal-card").waitFor({ state: "detached" });
  await t.page.locator(".panel-page", { hasText: "/tmp/catbot-test/AltCodex" }).waitFor();
  await t.page.locator(".panel-page", { hasText: "Chosen in Settings" }).waitFor();
  // Search still works (and filters out project banks, `S5`)
  await t.page.getByLabel("Search your notes").fill("catbot");
  await t.page.getByLabel("Search your notes").press("Enter");
  await t.page.locator(".thread-hit").click();
  await t.page.locator(".notes-reader", { hasText: "codex / 20 Projects/Catbot.md" }).waitFor();
  await t.done();

  // Phone width: tree and note take turns with a back arrow
  const p = await open({}, { viewport: { width: 390, height: 780 }, hasTouch: true, isMobile: true });
  await p.page.locator(".mobile-nav-btn", { hasText: "More" }).tap();
  await p.page.locator(".mobile-more-btn", { hasText: "Settings" }).tap();
  await p.page.locator("[data-panel=memory]").tap();
  await p.page.locator(".notes-folder[data-folder='20 Projects'] > summary").tap();
  await p.page.locator(".notes-item[data-note-path='20 Projects/Catbot.md']").tap();
  await p.page.locator(".notes-reader", { hasText: "codex / 20 Projects/Catbot.md" }).waitFor();
  assert.equal(await p.page.locator(".notes-tree").isVisible(), false, "tree hides while reading on phone");
  await p.page.locator(".notes-reader .md-note", { hasText: "Ada" }).tap();
  await p.page.locator(".notes-reader", { hasText: "codex / 10 People/Ada.md" }).waitFor();
  await p.page.getByRole("button", { name: "← Back" }).tap();
  await p.page.locator(".notes-reader", { hasText: "codex / 20 Projects/Catbot.md" }).waitFor();
  await p.page.locator(".notes-backlink", { hasText: "00 Home" }).tap();
  await p.page.locator(".notes-reader", { hasText: "codex / 00 Home.md" }).waitFor();
  await p.page.getByRole("button", { name: "Back to folders" }).tap();
  await p.page.locator(".notes-tree").waitFor({ state: "visible" });
  await p.done();
});

test("a team chat sends, and shows who answers", { skip }, async () => {
  const t = await open();
  await t.page.locator(".team-open-btn", { hasText: "Studio" }).click();
  await t.page.locator(".chat-view:not([hidden]) .chat-name", { hasText: "Studio" }).waitFor();
  await t.page.waitForFunction(() => document.querySelector("[data-widget=chat] .chat-view:not([hidden]) .mono")?.innerText.includes("Write to all 2 members"));
  await t.say("who is in?");
  await t.page.locator(".chat-view:not([hidden]) .msg-bot", { hasText: "On it, team." }).waitFor();
  assert.equal(await t.page.locator(".chat-view:not([hidden]) .msg").count(), 2);
  await t.done();
});

test("a bot moves to another team from its own row, by button and by right-click", { skip }, async () => {
  const t = await open();
  const row = t.page.locator(".row-line", { hasText: "Scout" });
  await row.hover();
  await row.getByRole("button", { name: "More for Scout" }).click();
  await t.page.getByRole("menuitem", { name: "Move to Studio" }).click();
  assert.equal(t.server.world.bots[4].team_id, null, "it asks first");
  await t.page.getByRole("button", { name: "Move", exact: true }).click();
  const studio = t.page.locator(".team-group", { hasText: "Studio" });
  await studio.locator(".bot-row", { hasText: "Scout" }).waitFor();
  await studio.locator(".bot-row", { hasText: "Palette" }).click({ button: "right" });
  await t.page.getByRole("menuitem", { name: "Out of its team" }).click();
  await t.page.getByText("It leads Studio, which then has no chief.").waitFor();
  await t.page.getByRole("button", { name: "Cancel" }).click();
  await t.page.locator(".row-line", { hasText: "Scout" }).locator(".bot-row").click({ button: "right" });
  await t.page.getByRole("menuitem", { name: "To a new team…" }).click();
  await t.page.getByLabel("Team name").fill("Arcade");
  await t.page.getByRole("button", { name: "Save team" }).click();
  await t.page.locator(".team-group", { hasText: "Arcade" }).locator(".bot-row", { hasText: "Scout" }).waitFor();
  assert.equal(t.server.world.bots[4].team_id, "arcade");
  await t.done();
});

test("a team moves up and down, and the keyboard stays with it", { skip }, async () => {
  const t = await open();
  const names = () => t.page.locator(".team-group .team-name").allInnerTexts();
  await t.page.getByRole("button", { name: "More for Studio" }).waitFor();
  assert.deepEqual((await names()).slice(0, 2), ["Headquarters", "Studio"]);
  await t.page.getByRole("button", { name: "More for Studio" }).click();
  assert.ok(await t.page.getByRole("menuitem", { name: "Move down" }).isDisabled());
  await t.page.getByRole("menuitem", { name: "Move up" }).click();
  await t.page.waitForFunction(() => document.querySelector(".team-group .team-name").innerText === "Studio");
  await t.page.waitForFunction(() => document.activeElement?.dataset.teamMenu === "studio");
  assert.deepEqual(t.server.world.teams.map((x) => x.team_id), ["studio", "headquarters"]);
  await t.done();
});

test("a deleted team leaves its bots and what was said; the old chat still opens, and deletes", { skip }, async () => {
  const t = await open();
  const project = t.server.world.projects[1].project;
  project.owners = [{ kind: "team", id: "studio" }];
  await t.page.locator(".team-open-btn", { hasText: "Studio" }).click();
  await t.page.waitForFunction(() => document.querySelector("[data-widget=chat] .chat-view:not([hidden]) .mono")?.innerText.includes("Write to all 2 members"));
  await t.say("keep this");
  await t.page.locator(".chat-view:not([hidden]) .msg-bot", { hasText: "On it, team." }).waitFor();
  await t.page.getByRole("button", { name: "More for Studio" }).click();
  await t.page.getByRole("menuitem", { name: "Delete team…" }).click();
  const words = await t.page.locator(".dialog-words").innerText();
  assert.match(words, /Palette/);
  assert.match(words, /give them to one: Space Arcade/);
  await t.page.getByRole("button", { name: "Delete team", exact: true }).click();
  const old = t.page.locator(".team-group", { hasText: "Old team chats" });
  await old.locator(".bot-row.active", { hasText: "Studio" }).waitFor();
  await t.page.locator(".team-group", { hasText: "Unassigned" }).locator(".bot-row", { hasText: "Palette" }).waitFor();
  const chat = t.page.locator("[data-widget=chat] .chat-view:not([hidden])");
  await chat.getByText("Old team chat", { exact: true }).waitFor();
  await chat.getByText("keep this").waitFor();
  await t.page.locator(".bot-row", { hasText: "Codemonkey" }).click();
  await old.locator(".bot-row", { hasText: "Studio" }).click();
  await chat.getByText("keep this").waitFor();
  await old.locator(".bot-row", { hasText: "Studio" }).click({ button: "right" });
  await t.page.getByRole("menuitem", { name: "Delete chat…" }).click();
  await t.page.getByRole("button", { name: "Delete chat", exact: true }).click();
  await old.waitFor({ state: "detached" });
  assert.equal(await chat.locator(".chat-name", { hasText: "Studio" }).count(), 0, "the page goes back to the bot's chat");
  await t.done();
});

test("a team without bots says so, and gets a chat with its first bot", { skip }, async () => {
  const t = await open();
  t.server.world.teams.push({ team_id: "empty", name: "Empty", chief_bot_id: null, color: "teal", instructions: "", sort_order: 9, members: [] });
  await t.page.reload();
  await t.page.locator(".team-open-btn", { hasText: "Empty" }).click();
  await t.page.getByText("Empty has no bots yet.").waitFor();
  await t.say("hello?");
  await t.page.getByText("put a bot in this team first").waitFor();
  assert.equal(await t.box.inputValue(), "hello?");
  await t.done();
});

test("the microphone writes words into the box; a window without one says so", { skip }, async () => {
  const t = await open({}, { permissions: ["microphone"] });
  await t.box.fill("before");
  const mic = t.page.locator(".mic").first();
  await mic.click();
  await t.page.locator(".mic.recording").first().waitFor();
  await t.page.waitForTimeout(500);
  await mic.click();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea").value === "before words from the microphone");
  // Held, then let go.
  const at = await mic.boundingBox();
  await t.page.mouse.move(at.x + 8, at.y + 8);
  await t.page.mouse.down();
  await t.page.waitForTimeout(700);
  await t.page.mouse.up();
  await t.page.waitForFunction(() => document.querySelector(".composer textarea").value.match(/microphone/g).length === 2);
  await t.page.evaluate(() => Object.defineProperty(navigator, "mediaDevices", { value: undefined }));
  await mic.click();
  await t.page.locator(".toast-error", { hasText: "no microphone" }).waitFor();
  await t.done();
});

test("Esc twice stops a driven desktop, also from inside a dialog or the dock", { skip }, async () => {
  const t = await open();
  await t.page.locator("[data-dock=skydive]").click();
  await t.page.keyboard.press("Escape");
  await t.page.keyboard.press("Escape");
  await t.page.locator("[data-dock=settings]").click();
  await t.page.waitForTimeout(500);
  await t.page.keyboard.press("Escape");
  await t.page.keyboard.press("Escape");
  await t.page.waitForTimeout(100);
  assert.equal(t.calls("POST", "/rpc/v1/drive/halt").length, 2);
  await t.done();
});

test("a page on the Stage runs closed off, and only it may write to the console", { skip }, async () => {
  const t = await open();
  await t.page.locator("[data-dock=apps]").click();
  await t.page.locator(".stage-app-card").click();
  await t.page.locator(".console-box", { hasText: "ready" }).waitFor();
  assert.equal(await t.page.locator(".sim-frame").getAttribute("sandbox"), "allow-scripts");
  await t.page.evaluate(() => window.postMessage({ catbotStageConsole: 1, msg: "not from the frame" }, "*"));
  await t.page.waitForTimeout(100);
  assert.doesNotMatch(await t.page.locator(".console-box").innerText(), /not from the frame/);
  await t.done();
});

test("on a phone there is one box at a time, and nothing is wider than the screen", { skip }, async () => {
  const t = await open({}, { viewport: { width: 390, height: 780 }, hasTouch: true, isMobile: true });
  await t.page.locator(".msg-list .msg").first().waitFor();
  const shown = () => t.page.locator(".widget-box:visible").evaluateAll((l) => l.map((e) => e.dataset.widget));
  assert.deepEqual(await shown(), ["chat"]);
  for (const box of ["chief", "bots", "projects", "gpus", "inbox", "stage"]) {
    const extra = { chief: "Chief of Staff", gpus: "Dual-GPU Deck", stage: "Artifacts" }[box];
    if (extra) {
      await t.page.locator(".mobile-nav-btn", { hasText: "More" }).tap();
      await t.page.locator(".mobile-more-btn", { hasText: extra }).tap();
    } else {
      await t.page.locator(".mobile-nav-btn", { hasText: new RegExp(box, "i") }).tap();
    }
    assert.deepEqual(await shown(), [box]);
    assert.ok(await t.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), box);
  }
  await t.page.locator(".mobile-nav-btn", { hasText: "Bots" }).tap();
  await t.page.locator(".bot-row", { hasText: "Palette" }).tap();
  assert.deepEqual(await shown(), ["chat"]);
  await fetch(`${t.server.url}/__test/ask`, { method: "POST", body: JSON.stringify({ bot_id: "palette", thread_id: t.server.world.threads.palette[0].thread_id, detail: "a\nb\nc\nd\ne\nf\ng\nh" }) });
  await t.page.locator(".chat-view .ask-card").waitFor();
  const box = await t.page.locator("[data-widget=chat] .panel-body").boundingBox();
  const writes = await t.box.boundingBox();
  assert.ok(writes.y + writes.height <= box.y + box.height, "the message box stays in sight under a question");
  const send = await t.page.locator(".composer .btn-accent").first().boundingBox();
  assert.ok(send.x + send.width <= 390 && send.y + send.height <= 780);
  await t.done();
});

test("a device without a key pairs at the remote door, then sees pictures with its key", { skip }, async () => {
  const t = await open({ locked: true });
  await t.page.getByLabel("Pairing code").fill("482913");
  await t.page.getByRole("button", { name: "Pair", exact: true }).click();
  await t.page.locator(".msg-list img.md-picture[src^='blob:']").waitFor();
  await t.page.locator("#sse-pill", { hasText: "live" }).waitFor();
  await t.done();
});

test("a line nobody said is not shown as the bot's words, and opens the chat it is about", { skip }, async () => {
  const { page, server, done } = await open();
  const other = server.world.addThread("palette", "A colour for Codemonkey");
  Object.assign(server.world.addMessage(server.world.main.thread_id, "note", "Catbot", "Codemonkey asked Palette for a colour."), { detail: { handoff_id: "h1", thread_id: other.thread_id, bot_id: "palette" } });
  await page.reload();
  const line = page.locator(".msg-line");
  await line.getByText("asked Palette").waitFor();
  assert.equal(await line.locator(".msg-meta").count(), 0);
  await line.getByRole("button", { name: "Open that chat" }).click();
  await page.locator(".chat-view:not([hidden])").getByText("Palette").first().waitFor();
  await done();
});

test("pictures hold still until something touches them; then that one breathes, and settles", { skip }, async () => {
  const t = await open();
  const moving = () => t.page.evaluate(() => document.getAnimations().filter((a) => a.playState === "running").map((a) => a.animationName || a.transitionProperty || "settle"));
  const awake = () => t.page.locator("[data-awake]").count();
  await t.page.locator(".bot-row", { hasText: "Palette" }).waitFor();
  await t.page.mouse.move(700, 5);
  await t.page.waitForFunction(() => !document.body.classList.contains("app-booting"));
  await t.page.waitForTimeout(2500);
  assert.deepEqual(await moving(), [], "a page at rest draws nothing");
  const row = t.page.locator(".bot-row", { hasText: "Palette" });
  await row.hover();
  await row.locator("[data-awake]").waitFor();
  assert.ok((await moving()).some((n) => /^cat-/.test(n)), String(await moving()));
  assert.equal(await awake(), 1, "only the one that is touched");
  await t.page.mouse.move(700, 5);
  await t.page.waitForFunction(() => !document.querySelector("[data-awake]"));
  await t.page.waitForTimeout(700);
  assert.deepEqual(await moving(), [], "and it settles");
  await t.done();
});

test("the keyboard's focus wakes a picture too, and no panel blurs what is behind it", { skip }, async () => {
  const t = await open();
  const row = t.page.locator(".bot-row", { hasText: "Palette" });
  await row.waitFor();
  await t.page.keyboard.press("Tab");
  await row.focus();
  await row.locator("[data-awake]").waitFor();
  assert.deepEqual(await t.page.evaluate(() => [...document.querySelectorAll(".panel")].filter((p) => getComputedStyle(p).backdropFilter !== "none").length), 0);
  await t.done();
});
