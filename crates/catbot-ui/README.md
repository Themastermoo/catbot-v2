# catbot-ui

**Job:** Catbot's page: the board of dockable boxes, chat, questions, and the window with all panels. Plain ES modules and CSS, built into the app. No build step, nothing from the internet.

- **Provides:** `index()`, `asset(path)`, `version()` and `PAGE_CSP`. The host serves them at both doors.
- **Needs:** the routes and events in `docs/PARITY.md`. A route that is not there (an empty 404, or 405) hides its part or says that it is not ready.
- **Tables:** none.
- **Remove it:** take the page's two routes out of `catbot-server/src/lib.rs`. The API still works.

## Where things are

| In `assets/js/` | Job |
|---|---|
| `main.js` | Puts the parts together. The only file that knows them all |
| `dom.js`, `dialogs.js`, `words.js` | Making elements; dialogs, menus, notices; times and sizes |
| `api.js`, `events.js`, `store.js` | The server; the live feed; what the page knows and who hears of a change |
| `board_model.js`, `board.js`, `docking.js` | Where boxes stand; drawing them; the pointer |
| `chief.js`, `bots.js`, `projects.js`, `gpus.js`, `inbox.js`, `stage.js`, `dock.js` | One box each, and the bar at the bottom |
| `turns.js`, `asks.js` | Turns word by word, and catching up; questions |
| `chat/` | Messages, message box, chats, Markdown, files, microphone, drafts |
| `panels/` | One page each in the window. `window.js` holds the list |

## Rules

- Words from a bot, a file or a page go in as text (`h()` makes elements). `mascots.js` alone reads markup, and only its own drawings. `tests/files.rs` holds this.
- The page's policy refuses inline scripts and styles. Set `style` through `h()`.
- A new file goes in the list in `src/lib.rs`. The test says so when it is not there.
- WebKitGTK: selects need `-webkit-appearance: none`; no `aspect-ratio` in scrolling grids.

## Tests

- `cargo test -p catbot-ui`: files, imports, versions, and the two rules above.
- `node --test crates/catbot-ui/tests/page/*.test.mjs`: the page in headless Chromium against a stand-in server. Needs Node and Playwright; skips without Playwright.
- `node crates/catbot-ui/tests/page/stand_in.mjs 8797`: opens the page with made-up bots, to look at it.
