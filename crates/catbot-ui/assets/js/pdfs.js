// PDFs Fences card: live PDF Reader (crisp page rendering + Text View + native fallback)
// and Markdown / File -> PDF Creator powered by bricks/pdf-craft.
import { h, fill, options } from "./dom.js";
import { state, watch, load } from "./store.js";
import { get, post, del, assetUrl, pdfPageUrl, hasDeviceKey, id } from "./api.js";
import { attempt, toast, openMenu, confirmDialog } from "./dialogs.js";
import { bytes } from "./words.js";

export const isPdfAsset = (a) => {
  const mime = String(a?.mime_type || "").toLowerCase();
  const name = String(a?.filename || "").toLowerCase();
  return mime === "application/pdf" || name.endsWith(".pdf");
};

let query = "";
let selectedId = null;
let selectedInfo = null;
let pageNum = 1;
let zoomPct = 100;
let viewMode = "pages"; // "pages" | "text"
let textCache = null;
let composerOpen = false;
let draftTitle = "";
let draftSubtitle = "";
let draftTheme = "clean";
let draftSize = "letter";
let draftLandscape = false;
let draftMarkdown = "";
let redraw = () => {};

function allPdfs() {
  if (Array.isArray(state.pdfs) && state.pdfs.length) return state.pdfs;
  return state.assets.filter(isPdfAsset);
}

async function selectPdf(assetId) {
  selectedId = assetId;
  selectedInfo = null;
  pageNum = 1;
  zoomPct = 100;
  textCache = null;
  composerOpen = false;
  redraw();
  if (!assetId) return;
  try {
    selectedInfo = await get(`/rpc/v1/pdfs/${id(assetId)}/info`);
  } catch {
    selectedInfo = { asset_id: assetId, page_count: 1, can_render_pages: false };
  }
  if (selectedId === assetId) redraw();
}

async function loadTextForSelected() {
  if (!selectedId) return;
  const assetId = selectedId;
  textCache = { loading: true };
  redraw();
  try {
    const start = Math.max(1, pageNum);
    const end = start + 9;
    const data = await get(`/rpc/v1/pdfs/${id(assetId)}/text?start_page=${start}&end_page=${end}`);
    if (selectedId === assetId) {
      textCache = { loading: false, text: data.text || "(No selectable text on these pages.)", range: `${data.start_page}–${data.end_page}` };
      redraw();
    }
  } catch (e) {
    if (selectedId === assetId) {
      textCache = { loading: false, text: `Could not extract text: ${e.message}`, range: "" };
      redraw();
    }
  }
}

async function deletePdfAsset(asset) {
  const ok = await confirmDialog(
    `Delete ${asset.filename}?`,
    "This removes the PDF from Catbot's PDFs library and deletes the stored file.",
    "Delete PDF",
    true,
  );
  if (!ok) return;
  const done = await attempt(() => del(`/rpc/v1/pdfs/${id(asset.asset_id)}`), {
    failed: "Could not delete PDF",
    done: `Deleted ${asset.filename}.`,
  });
  if (done) {
    if (selectedId === asset.asset_id) {
      selectedId = null;
      selectedInfo = null;
      textCache = null;
    }
    await load("pdfs", "assets");
    redraw();
  }
}

function openPdfMenu(anchor, asset) {
  const items = [
    { label: "📄 View in PDFs box", run: () => selectPdf(asset.asset_id) },
  ];
  if (!hasDeviceKey()) {
    items.push({
      label: "↗ Open in default viewer",
      run: () => attempt(() => post(`/rpc/v1/pdfs/${id(asset.asset_id)}/open`), { failed: "Could not open PDF viewer" }),
    });
  }
  items.push(
    null,
    { label: "🗑 Delete PDF…", danger: true, run: () => deletePdfAsset(asset) },
  );
  openMenu(anchor, items);
}

export function openPdfInFence(assetId) {
  document.dispatchEvent(new CustomEvent("catbot:show-box", { detail: "pdfs" }));
  selectPdf(assetId);
}

function readAsBase64(file) {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onload = () => {
      const s = String(fr.result || "");
      const comma = s.indexOf(",");
      resolve(comma >= 0 ? s.slice(comma + 1) : s);
    };
    fr.onerror = () => reject(new Error("Could not read file."));
    fr.readAsDataURL(file);
  });
}

async function handleFilePick(file) {
  if (!file) return;
  const lower = file.name.toLowerCase();
  if (lower.endsWith(".pdf")) {
    const b64 = await readAsBase64(file);
    const res = await attempt(() => post("/rpc/v1/pdfs/import", { filename: file.name, base64: b64 }), {
      failed: "Could not import PDF",
      done: `Imported ${file.name}`,
    });
    if (res?.asset_id) {
      await load("pdfs", "assets");
      selectPdf(res.asset_id);
    }
    return;
  }
  // Markdown or plain text file -> convert straight into a styled PDF!
  const text = await file.text();
  const stem = file.name.replace(/\.[^.]+$/, "") || "Document";
  const res = await attempt(() => post("/rpc/v1/pdfs/create", {
    title: stem,
    markdown: text,
    theme: draftTheme,
    page_size: draftSize,
    landscape: draftLandscape,
  }), {
    failed: "Could not convert file to PDF",
    done: `Converted ${file.name} to PDF`,
  });
  if (res?.asset_id) {
    await load("assets");
    selectPdf(res.asset_id);
  }
}

function buildComposer() {
  const titleEl = h("input", {
    class: "filter-input grow",
    placeholder: "PDF Title (e.g. Factory Rust Study)",
    value: draftTitle,
    oninput: (e) => { draftTitle = e.target.value; },
  });
  const subEl = h("input", {
    class: "filter-input grow",
    placeholder: "Subtitle (optional)",
    value: draftSubtitle,
    oninput: (e) => { draftSubtitle = e.target.value; },
  });
  const themeEl = h("select", { value: draftTheme, onchange: (e) => { draftTheme = e.target.value; } },
    options([["clean", "Clean (Sans)"], ["classic", "Classic (Serif)"], ["minimal", "Minimal (Print)"]], draftTheme));
  const sizeEl = h("select", { value: draftSize, onchange: (e) => { draftSize = e.target.value; } },
    options([["letter", "US Letter"], ["a4", "A4"], ["legal", "US Legal"]], draftSize));
  const landEl = h("label", { class: "pdf-check" },
    h("input", { type: "checkbox", checked: draftLandscape, onchange: (e) => { draftLandscape = e.target.checked; } }),
    "Landscape");
  const mdEl = h("textarea", {
    class: "filter-input pdf-md-input",
    rows: "8",
    placeholder: "# Heading\n\nPaste Markdown here — headings, **bold**, *italic*, `code`, bullet lists, tables, and code blocks all typeset cleanly…",
    value: draftMarkdown,
    oninput: (e) => { draftMarkdown = e.target.value; },
  });

  const submit = async (e) => {
    e.preventDefault();
    if (!draftMarkdown.trim()) return toast("Enter some Markdown or text to render.", "error");
    const res = await attempt(() => post("/rpc/v1/pdfs/create", {
      title: draftTitle.trim() || "Untitled Document",
      subtitle: draftSubtitle.trim() || undefined,
      markdown: draftMarkdown,
      theme: draftTheme,
      page_size: draftSize,
      landscape: draftLandscape,
    }), { button: e.submitter, failed: "Could not create PDF", done: "Created PDF." });
    if (res?.asset_id) {
      await load("pdfs", "assets");
      selectPdf(res.asset_id);
    }
  };

  return h("form", { class: "card pdf-composer", onsubmit: submit },
    h("div", { class: "card-row" },
      h("strong", null, "✨ Create PDF from Markdown"),
      h("button", { type: "button", class: "btn btn-sm", onclick: () => { composerOpen = false; redraw(); } }, "✕")),
    h("div", { class: "pdf-row" }, titleEl, subEl),
    h("div", { class: "pdf-row" }, themeEl, sizeEl, landEl),
    mdEl,
    h("div", { class: "card-row" },
      h("span", { class: "mono" }, "Pure-Rust pdf-craft · Flate ISO 32000"),
      h("button", { type: "submit", class: "btn btn-accent btn-sm" }, "📄 Create PDF")));
}

function buildViewer(asset) {
  const total = Math.max(1, selectedInfo?.page_count || 1);
  const canPages = Boolean(selectedInfo?.can_render_pages);
  const stage = h("div", { class: "pdf-viewer-stage" });

  const openBtn = hasDeviceKey()
    ? h("a", { class: "btn btn-sm", target: "_blank", rel: "noopener" }, "↗ Open")
    : h("button", {
        type: "button",
        class: "btn btn-sm",
        title: "Open in your computer's default PDF viewer",
        onclick: (e) => attempt(() => post(`/rpc/v1/pdfs/${id(asset.asset_id)}/open`), {
          button: e.currentTarget,
          failed: "Could not open PDF viewer",
        }),
      }, "↗ Open");
  const saveLink = h("a", { class: "btn btn-sm", download: asset.filename }, "↓ Save");
  assetUrl(asset.asset_id).then((url) => {
    if (hasDeviceKey()) openBtn.href = url;
    saveLink.href = url;
    if (viewMode === "pages" && !canPages && selectedId === asset.asset_id) {
      fill(stage, h("iframe", { class: "pdf-fence-frame", src: url, title: asset.filename }));
    }
  }).catch(() => {});

  if (viewMode === "text") {
    if (!textCache) {
      loadTextForSelected();
    } else if (textCache.loading) {
      fill(stage, h("div", { class: "mono pdf-placeholder" }, "Extracting text…"));
    } else {
      fill(stage, h("pre", { class: "pdf-text-pre", tabindex: "0" }, textCache.text));
    }
  } else if (canPages) {
    const img = h("img", {
      class: `pdf-page-img pdf-zoom-${zoomPct}`,
      alt: `${asset.filename} — Page ${pageNum}`,
    });
    const wantedPage = pageNum;
    pdfPageUrl(asset.asset_id, wantedPage).then((src) => {
      if (selectedId === asset.asset_id && pageNum === wantedPage) img.src = src;
    }).catch(() => {});
    fill(stage, h("div", { class: "pdf-page-scroll" }, img));
  } else {
    fill(stage, h("div", { class: "mono pdf-placeholder" }, "Loading PDF preview…"));
  }

  return h("div", { class: "pdf-viewer-shell" },
    h("div", { class: "pdf-viewer-bar" },
      h("strong", { class: "one-line pdf-viewer-title", title: asset.filename }, asset.filename),
      h("div", { class: "pdf-viewer-actions" },
        canPages && viewMode === "pages" ? [
          h("button", { class: "btn btn-sm", disabled: pageNum <= 1, onclick: () => { pageNum = Math.max(1, pageNum - 1); redraw(); } }, "‹"),
          h("span", { class: "mono pdf-page-counter" }, `${pageNum} / ${total}`),
          h("button", { class: "btn btn-sm", disabled: pageNum >= total, onclick: () => { pageNum = Math.min(total, pageNum + 1); redraw(); } }, "›"),
          h("button", { class: "btn btn-sm", title: "Zoom out", onclick: () => { zoomPct = Math.max(60, zoomPct - 20); redraw(); } }, "−"),
          h("button", { class: "btn btn-sm", title: "Reset zoom", onclick: () => { zoomPct = 100; redraw(); } }, `${zoomPct}%`),
          h("button", { class: "btn btn-sm", title: "Zoom in", onclick: () => { zoomPct = Math.min(200, zoomPct + 20); redraw(); } }, "+"),
        ] : null,
        h("button", {
          class: `btn btn-sm ${viewMode === "text" ? "active" : ""}`,
          data: { tip: viewMode === "text" ? "Switch back to rendered visual pages" : "Extract selectable plain text from this PDF" },
          onclick: () => {
            viewMode = viewMode === "text" ? "pages" : "text";
            textCache = null;
            redraw();
          },
        }, viewMode === "text" ? "🖼 Pages" : "📝 Text"),
        openBtn,
        saveLink,
        h("button", { class: "btn btn-sm", data: { tip: "Close PDF preview and show list" }, onclick: () => { selectedId = null; selectedInfo = null; redraw(); } }, "✕"))),
    stage);
}

export const pdfsWidget = {
  id: "pdfs",
  icon: "📄",
  short: "PDFs",
  title: () => "PDFs",
  badge: () => {
    const n = allPdfs().length;
    return n ? String(n) : "";
  },
  mount(body) {
    const fileInput = h("input", {
      type: "file",
      accept: ".pdf,.md,.markdown,.txt,application/pdf",
      hidden: true,
      onchange: (e) => {
        const f = e.target.files?.[0];
        e.target.value = "";
        handleFilePick(f);
      },
    });
    const search = h("input", {
      class: "filter-input grow",
      placeholder: "Filter PDFs…",
      value: query,
      oninput: () => { query = search.value; draw(); },
    });
    const toolbar = h("div", { class: "pdf-toolbar" },
      search,
      h("button", { class: "btn btn-accent btn-sm", data: { tipTitle: "New PDF", tip: "Compose or paste Markdown and typeset it into a styled PDF." }, onclick: () => { composerOpen = !composerOpen; draw(); } }, "✨ New PDF"),
      h("button", { class: "btn btn-sm", data: { tipTitle: "Open Local File", tip: "Import a .pdf to read, or pick a .md/.txt file to convert into PDF." }, onclick: () => fileInput.click() }, "📂 Open"),
      fileInput);

    const content = h("div", { class: "pdf-fence-body" });
    fill(body, toolbar, content);

    const draw = () => {
      const pdfs = allPdfs();
      const q = query.trim().toLowerCase();
      const filtered = pdfs.filter((a) => !q || `${a.filename} ${a.producer_id || ""}`.toLowerCase().includes(q));
      const active = selectedId ? pdfs.find((a) => a.asset_id === selectedId) : null;

      const listEl = filtered.length
        ? h("div", { class: `pdf-list ${active ? "compact" : ""}` }, filtered.map((a) =>
          h("button", {
            type: "button",
            class: `pdf-item ${a.asset_id === selectedId ? "active" : ""}`,
            data: { tip: "Click to preview · right-click to open or delete" },
            onclick: () => selectPdf(a.asset_id),
            oncontextmenu: (e) => { e.preventDefault(); openPdfMenu(e.currentTarget, a); },
          },
            h("span", { class: "pdf-item-icon", "aria-hidden": "true" }, "📄"),
            h("span", { class: "pdf-item-meta" },
              h("strong", { class: "one-line", title: a.filename }, a.filename),
              h("span", { class: "mono" }, `${a.producer_id || "pdf"} · ${bytes(a.size_bytes)}`)))))
        : h("div", { class: "card" },
          h("strong", null, "No PDFs yet"),
          h("div", { class: "mono" }, "Ask any bot to turn a note into a PDF, click ✨ New PDF to render Markdown, or 📂 Open a local .pdf / .md file."));

      fill(content,
        composerOpen ? buildComposer() : null,
        active ? buildViewer(active) : null,
        listEl);
    };

    redraw = draw;
    watch(["pdfs", "assets"], draw);
    draw();
  },
};
