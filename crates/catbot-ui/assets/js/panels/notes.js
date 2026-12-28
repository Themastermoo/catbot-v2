// The read-only Markdown Browser: browse vaults by folder, read notes, follow [[links]],
// inspect frontmatter properties and backlinks, search across vaults, and manage Codex settings.
import { h, fill } from "../dom.js";
import { state } from "../store.js";
import { get, post, id, hasDeviceKey, notesFileUrl } from "../api.js";
import { attempt, notReady, openDialog, toast } from "../dialogs.js";
import { showMarkdown } from "../chat/markdown.js";
import { botSelect, card, lead, pill, row, small } from "./parts.js";

const BROWSER_BANKS = new Set(["codex", "catbot-memory"]);

/** Builds a nested folder/note tree structure from flat sorted `Entry[]`. */
function buildTree(entries) {
  const root = { folders: new Map(), notes: [] };
  for (const e of entries || []) {
    const parts = String(e.path || "").split("/").filter(Boolean);
    if (!parts.length) continue;
    let node = root;
    const limit = e.is_folder ? parts.length : parts.length - 1;
    for (let i = 0; i < limit; i++) {
      const seg = parts[i];
      if (!node.folders.has(seg)) {
        node.folders.set(seg, { name: seg, path: parts.slice(0, i + 1).join("/"), folders: new Map(), notes: [] });
      }
      node = node.folders.get(seg);
    }
    if (!e.is_folder) {
      node.notes.push({ name: parts[parts.length - 1], path: e.path });
    }
  }
  return root;
}

function normLinkKey(raw) {
  return String(raw || "").split("|")[0].split("#")[0].trim().replace(/^\.\//, "").toLowerCase();
}

export const notesPanel = {
  id: "memory",
  group: "Memory",
  icon: "🧠",
  title: "Memory",
  mount(body, { bank: startBank, path: startPath } = {}) {
    let vaults = [];
    let activeBank = startBank || "";
    /** Single state object `{ bank, path } | null` for the currently open note (`S4`). */
    let openNoteRef = null;
    let backStack = [];
    let forwardStack = [];
    /** Remembered expanded folder paths for the active vault (`S8`). */
    const expandedFolders = new Set();
    /** Paired-device picture blob URLs owned by the currently displayed note (`M8`). */
    const noteObjectUrls = new Set();
    let panelClosed = false;
    /** Monotonic request counters to drop superseded async responses (`S4`, `M8`). */
    let noteReqSeq = 0;
    let treeReqSeq = 0;
    let searchReqSeq = 0;
    let botId = state.activeBot;
    let currentView = startPath ? "note" : "tree";
    let searchActive = false;

    const revokeNoteUrls = () => {
      for (const u of noteObjectUrls) {
        try { URL.revokeObjectURL(u); } catch { /* ignore */ }
      }
      noteObjectUrls.clear();
    };

    const codexBox = h("div", { class: "stack" });
    const vaultTabs = h("div", { class: "card-tabs", role: "tablist", "aria-label": "Vaults" });
    const openVaultBtn = h("button", {
      class: "btn btn-sm",
      hidden: hasDeviceKey(),
      onclick: (e) => {
        if (!activeBank) return;
        attempt(() => post("/rpc/v1/notes/open-folder", { bank: activeBank }), {
          button: e.currentTarget,
          failed: "Could not open folder",
        });
      },
    }, "📂 Open folder");

    const find = h("input", {
      type: "search",
      class: "filter-input grow",
      placeholder: "Search your notes...",
      "aria-label": "Search your notes",
    });
    const searchResults = h("div", { class: "stack", hidden: true });
    const treePane = h("div", { class: "notes-tree", "aria-label": "Vault folders" });
    const notePane = h("div", { class: "notes-reader note" });
    const browser = h("div", { class: "notes-browser", data: { view: currentView } }, treePane, notePane);

    const setView = (view) => {
      currentView = view;
      browser.dataset.view = view;
    };

    const drawVaultTabs = () => {
      fill(
        vaultTabs,
        ...vaults.map((v) => h("button", {
          class: `btn btn-sm card-tab${v.bank === activeBank ? " active" : ""}`,
          role: "tab",
          "aria-selected": v.bank === activeBank ? "true" : "false",
          data: { vault: v.bank },
          onclick: () => selectVault(v.bank),
        }, v.name)),
        openVaultBtn,
      );
      openVaultBtn.disabled = !activeBank;
    };

    const renderTreeNode = (node, container) => {
      for (const folder of node.folders.values()) {
        const inner = h("div", { class: "notes-folder-body" });
        renderTreeNode(folder, inner);
        const details = h("details", {
          class: "notes-folder",
          open: expandedFolders.has(folder.path),
          data: { folder: folder.path },
          ontoggle: (e) => {
            if (e.currentTarget.open) expandedFolders.add(folder.path);
            else expandedFolders.delete(folder.path);
          },
        },
        h("summary", { class: "notes-folder-name" }, `📁 ${folder.name}`),
        inner);
        container.append(details);
      }
      for (const item of node.notes) {
        const label = item.name.replace(/\.md$/i, "");
        const isActive = openNoteRef && openNoteRef.bank === activeBank && openNoteRef.path === item.path;
        container.append(
          h("button", {
            class: `notes-item${isActive ? " active" : ""}`,
            data: { notePath: item.path },
            onclick: () => attempt(() => openNote(activeBank, item.path, "push"), { failed: "The note did not open" }),
          }, label),
        );
      }
    };

    const markActiveInTree = () => {
      for (const btn of treePane.querySelectorAll(".notes-item")) {
        const isActive = openNoteRef && openNoteRef.bank === activeBank && btn.dataset.notePath === openNoteRef.path;
        btn.classList.toggle("active", Boolean(isActive));
      }
    };

    const loadTree = async (bank) => {
      const treq = ++treeReqSeq;
      if (!bank) {
        fill(treePane, small("No vault available."));
        return;
      }
      fill(treePane, h("div", { class: "mono", role: "status" }, "Loading…"));
      try {
        const res = await get(`/rpc/v1/notes/tree?bank=${id(bank)}`);
        if (panelClosed || treq !== treeReqSeq) return;
        const entries = res.entries || [];
        if (!entries.length) {
          fill(treePane, small("This vault is empty."));
        } else {
          const box = h("div", { class: "notes-tree-list" });
          renderTreeNode(buildTree(entries), box);
          fill(treePane, box);
        }
        markActiveInTree();
      } catch (e) {
        if (panelClosed || treq !== treeReqSeq) return;
        fill(treePane, e.missing ? notReady("Vault tree") : h("div", { class: "problem", role: "alert" }, e.message));
      }
    };

    const showEmptyReader = () => {
      revokeNoteUrls();
      fill(notePane, small("Select a note from the tree to read it."));
    };

    const selectVault = async (bank) => {
      const changed = bank !== activeBank;
      activeBank = bank;
      searchActive = false;
      searchReqSeq++;
      searchResults.hidden = true;
      browser.hidden = false;
      if (changed) {
        noteReqSeq++;
        expandedFolders.clear();
        openNoteRef = null;
        showEmptyReader();
      }
      drawVaultTabs();
      setView("tree");
      await loadTree(bank);
    };

    /** Opens a note. `mode` is `"push"`, `"back"`, `"forward"`, or `"replace"`. */
    async function openNote(inBank, notePath, mode = "push") {
      const req = ++noteReqSeq;
      const prev = openNoteRef ? { ...openNoteRef } : null;
      const n = await get(`/rpc/v1/notes/note?bank=${id(inBank)}&path=${id(notePath)}`);
      if (panelClosed || req !== noteReqSeq) return;
      const next = { bank: n.bank || inBank, path: n.path || notePath };

      if (mode === "push" && prev && (prev.bank !== next.bank || prev.path !== next.path)) {
        backStack.push(prev);
        forwardStack = [];
      } else if (mode === "back" && prev) {
        forwardStack.push(prev);
      } else if (mode === "forward" && prev) {
        backStack.push(prev);
      }

      const bankChanged = next.bank !== activeBank;
      activeBank = next.bank;
      openNoteRef = next;
      searchActive = false;
      searchResults.hidden = true;
      browser.hidden = false;
      drawVaultTabs();
      if (bankChanged) {
        expandedFolders.clear();
        await loadTree(activeBank);
        if (panelClosed || req !== noteReqSeq) return;
      } else {
        markActiveInTree();
      }

      // Revoke any object URLs belonging to the previous note before rendering the next (`M8`).
      revokeNoteUrls();

      // Build lookup maps for links and vault-internal images.
      const linkMap = new Map();
      for (const l of n.links || []) {
        linkMap.set(l.target, l.resolved);
        linkMap.set(normLinkKey(l.target), l.resolved);
      }
      const imageMap = new Map();
      for (const img of n.images || []) {
        imageMap.set(img.target, img.resolved);
        imageMap.set(normLinkKey(img.target), img.resolved);
      }

      const resolveLink = (target) => {
        if (linkMap.has(target)) return linkMap.get(target);
        const k = normLinkKey(target);
        if (linkMap.has(k)) return linkMap.get(k);
        return null;
      };

      const follow = async (target) => {
        const resolved = resolveLink(target);
        if (!resolved || !openNoteRef) return;
        if (openNoteRef.bank === "catbot-memory" && resolved.startsWith("Codex/")) {
          const inner = resolved.slice("Codex/".length);
          const hasCodex = vaults.some((v) => v.bank === "codex");
          return await openNote(hasCodex ? "codex" : openNoteRef.bank, hasCodex ? inner : resolved, "push");
        }
        return await openNote(openNoteRef.bank, resolved, "push");
      };

      const vaultImage = (target) => {
        const trimmed = String(target || "").trim();
        if (!trimmed || /^[a-z]+:\/\//i.test(trimmed) || trimmed.startsWith("data:") || !openNoteRef) return null;
        const resolved = imageMap.has(trimmed) ? imageMap.get(trimmed) : imageMap.get(normLinkKey(trimmed));
        if (!resolved) return null;
        const urlOrPromise = notesFileUrl(openNoteRef.bank, resolved);
        if (typeof urlOrPromise === "string") return urlOrPromise;
        return urlOrPromise.then((u) => {
          if (typeof u === "string" && u.startsWith("blob:")) {
            if (panelClosed || req !== noteReqSeq) {
              try { URL.revokeObjectURL(u); } catch { /* ignore */ }
              return null;
            }
            noteObjectUrls.add(u);
          }
          return u;
        });
      };

      const props = n.properties || [];
      const propsTable = props.length
        ? h("table", { class: "notes-props", "aria-label": "Note properties" },
          h("tbody", null,
            ...props.map((p) => h("tr", null,
              h("th", { scope: "row" }, p.key),
              h("td", null, p.value)))))
        : null;

      const words = h("div", { class: "md" });
      showMarkdown(words, n.text || "", {
        notes: (t) => attempt(() => follow(t), { failed: "The note did not open" }),
        linkState: (t) => Boolean(resolveLink(t)),
        vaultImage,
        vaultOnlyPictures: true,
      });

      const backlinks = n.backlinks || [];
      const backlinksBox = backlinks.length
        ? h("div", { class: "notes-backlinks" },
          small("Backlinks"),
          h("div", { class: "card-row wrap" },
            ...backlinks.map((b) => h("button", {
              class: "md-note notes-backlink",
              onclick: () => attempt(() => openNote(openNoteRef.bank, b, "push"), { failed: "The note did not open" }),
            }, b.replace(/\.md$/i, "")))))
        : null;

      const navBar = h("div", { class: "notes-nav card-row wrap" },
        h("button", {
          class: "btn btn-sm notes-to-tree",
          "aria-label": "Back to folders",
          onclick: () => {
            setView("tree");
            // Refresh tree when returning on phone width while keeping expanded folders (`S8`).
            loadTree(activeBank);
          },
        }, "← Folders"),
        h("button", {
          class: "btn btn-sm",
          disabled: !backStack.length,
          onclick: () => {
            const to = backStack.pop();
            if (to) attempt(() => openNote(to.bank, to.path, "back"), { failed: "The note did not open" });
          },
        }, "← Back"),
        h("button", {
          class: "btn btn-sm",
          disabled: !forwardStack.length,
          onclick: () => {
            const to = forwardStack.pop();
            if (to) attempt(() => openNote(to.bank, to.path, "forward"), { failed: "The note did not open" });
          },
        }, "Forward →"),
        small(`${openNoteRef.bank} / ${openNoteRef.path}`),
      );

      fill(notePane, navBar, propsTable, words, backlinksBox);
      setView("note");
      notePane.scrollTop = 0;
    }

    const runSearch = async () => {
      const q = find.value.trim();
      const sreq = ++searchReqSeq;
      if (!q) {
        searchActive = false;
        searchResults.hidden = true;
        browser.hidden = false;
        return;
      }
      searchActive = true;
      browser.hidden = true;
      searchResults.hidden = false;
      fill(searchResults, h("div", { class: "mono", role: "status" }, "Loading…"));
      try {
        const banksParam = [...BROWSER_BANKS].join(",");
        const { hits: rawHits = [] } = await get(
          `/rpc/v1/memory/search?bot_id=${id(botId)}&q=${id(q)}&limit=40&banks=${id(banksParam)}`,
        );
        if (panelClosed || sreq !== searchReqSeq) return;
        // Defense-in-depth client filter alongside server-side `banks=` filtering (`S5`).
        const hits = rawHits.filter((x) => BROWSER_BANKS.has(x.bank_id));
        if (!hits.length) {
          fill(searchResults, small(`Nothing about "${q}".`));
        } else {
          fill(
            searchResults,
            ...hits.map((x) => h("button", {
              class: "thread-hit",
              onclick: () => attempt(() => openNote(x.bank_id, x.rel_path, "push"), { failed: "The note did not open" }),
            },
            h("strong", null, x.title || x.rel_path),
            h("span", { class: "mono" }, `${x.bank_id} / ${x.rel_path}`),
            h("span", { class: "plain" }, x.snippet || x.summary))),
          );
        }
      } catch (e) {
        if (panelClosed || sreq !== searchReqSeq) return;
        fill(searchResults, e.missing ? notReady("Memory search") : h("div", { class: "problem", role: "alert" }, e.message));
      }
    };

    const loadCodexSettings = async () => {
      if (hasDeviceKey()) return;
      try {
        const st = await get("/rpc/v1/settings/codex");
        const chooseFolder = () => {
          const input = h("input", {
            type: "text",
            class: "filter-input",
            value: st.path || "",
            placeholder: "/path/to/VaultCodex",
            "aria-label": "Codex folder path",
          });
          const dlg = openDialog({
            title: "Choose another Codex folder",
            body: [
              h("p", { class: "dialog-words" }, "Catbot saves this folder and uses it from the next turn. The old folder is not moved or deleted."),
              h("label", null, h("span", null, "Folder path"), input),
            ],
            actions: [
              h("button", { class: "btn", onclick: () => dlg.close() }, "Cancel"),
              h("button", {
                class: "btn btn-accent",
                onclick: async (e) => {
                  const res = await attempt(() => post("/rpc/v1/settings/codex", { path: input.value.trim() }), {
                    button: e.currentTarget,
                    failed: "Could not change Codex folder",
                  });
                  if (!res) return;
                  dlg.close();
                  // Drop history, supersede in-flight note/search loads, clear search UI, and revoke blob URLs (`S4`, `M8`).
                  noteReqSeq++;
                  searchReqSeq++;
                  searchActive = false;
                  find.value = "";
                  searchResults.hidden = true;
                  fill(searchResults);
                  browser.hidden = false;
                  backStack = [];
                  forwardStack = [];
                  openNoteRef = null;
                  expandedFolders.clear();
                  showEmptyReader();
                  setView("tree");
                  toast("Codex folder saved. Bots will use it from the next turn.");
                  await loadCodexSettings();
                  await loadVaults();
                },
              }, "Save"),
            ],
          });
        };

        fill(codexBox, card(
          row(
            h("strong", null, "Codex folder"),
            pill(st.source_label || "None", st.path ? "ok" : "muted"),
          ),
          small(st.path || "No Codex folder is set."),
          h("div", { class: "card-row wrap" },
            h("button", {
              class: "btn btn-sm",
              disabled: !st.path,
              onclick: (e) => attempt(() => post("/rpc/v1/settings/codex/open"), {
                button: e.currentTarget,
                failed: "Could not open Codex folder",
              }),
            }, "📂 Open folder"),
            h("button", {
              class: "btn btn-sm",
              onclick: chooseFolder,
            }, "Choose another folder"),
          ),
        ));
      } catch (e) {
        if (!e.missing) fill(codexBox, small("Could not read Codex settings."));
      }
    };

    const loadVaults = async () => {
      try {
        const res = await get("/rpc/v1/notes/vaults");
        vaults = res.vaults || [];
        if (!vaults.some((v) => v.bank === activeBank)) {
          activeBank = vaults[0]?.bank || "";
        }
        drawVaultTabs();
        await loadTree(activeBank);
        if (!openNoteRef) showEmptyReader();
      } catch (e) {
        if (e.missing) fill(treePane, notReady("Notes"));
        else fill(treePane, small("Could not load vaults."));
      }
    };

    find.oninput = () => {
      if (!find.value.trim() && searchActive) {
        searchActive = false;
        searchResults.hidden = true;
        browser.hidden = false;
      }
    };

    fill(
      body,
      row(
        lead("Browse your Codex and memory vaults, read notes, follow links, and search."),
        !hasDeviceKey()
          ? h("button", {
            class: "btn btn-sm",
            title: "Reads the vaults again",
            onclick: (e) => attempt(async () => {
              await post("/rpc/v1/memory/reindex");
              await loadVaults();
            }, { button: e.currentTarget, failed: "Not read", done: "Catbot reads the vaults again." }),
          }, "↻ Read the vaults again")
          : null,
      ),
      codexBox,
      vaultTabs,
      h("form", { class: "card-row", onsubmit: (e) => { e.preventDefault(); runSearch(); } },
        find,
        botSelect(botId, (v) => { botId = v; if (find.value.trim()) runSearch(); }),
        h("button", { class: "btn btn-sm btn-accent", type: "submit" }, "Search"),
      ),
      searchResults,
      browser,
    );

    showEmptyReader();
    loadCodexSettings();
    loadVaults().then(() => {
      if (!panelClosed && startPath) {
        attempt(() => openNote(startBank || activeBank || "codex", startPath, "replace"), {
          failed: "The note did not open",
        });
      }
    });

    // Called by panels/window.js when closing or switching away from the Memory panel (`M8`, `S4`).
    return () => {
      panelClosed = true;
      noteReqSeq++;
      treeReqSeq++;
      searchReqSeq++;
      revokeNoteUrls();
    };
  },
};
