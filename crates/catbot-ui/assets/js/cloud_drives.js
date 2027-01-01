// Movable `☁ Drives` Fences card for Google Drive, Proton Drive, and OneDrive.
// Supports 1-click detected sync folders & rclone remotes, native OAuth2 PKCE (Google & OneDrive),
// live file browsing/searching, inline text preview, Artifact import, and uploads (up to 100 MB).

import { h, fill } from "./dom.js";
import { state, watch, load } from "./store.js";
import { get, post, patch, del, id as encId, hasDeviceKey } from "./api.js";
import { attempt, confirmDialog, promptDialog, toast } from "./dialogs.js";
import { bytes } from "./words.js";

const PROVIDERS = {
  google_drive: { icon: "🔵", name: "Google Drive", modes: ["sync_folder", "oauth", "rclone"] },
  proton_drive: { icon: "🟣", name: "Proton Drive", modes: ["sync_folder", "rclone"] },
  onedrive: { icon: "🔷", name: "OneDrive", modes: ["sync_folder", "oauth", "rclone"] },
};

const MODE_LABELS = {
  sync_folder: "Desktop Sync Folder",
  oauth: "OAuth Sign-in (API)",
  rclone: "rclone Remote",
};

function provMeta(p) {
  return PROVIDERS[p] || { icon: "☁", name: p, modes: ["sync_folder"] };
}

function fileToBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const s = String(reader.result || "");
      const idx = s.indexOf(",");
      resolve(idx >= 0 ? s.slice(idx + 1) : s);
    };
    reader.onerror = () => reject(new Error("Could not read file."));
    reader.readAsDataURL(file);
  });
}

export const cloudDrivesWidget = {
  id: "drives",
  icon: "☁",
  short: "Drives",
  title: () => "Cloud Drives",
  badge: () => {
    const n = (state.cloudDrives || []).filter((d) => d.enabled).length;
    return n ? String(n) : "";
  },

  mount(body) {
    const root = h("div", { class: "cd-root" });
    const barEl = h("div", { class: "cd-bar" });
    const mainEl = h("div", { class: "cd-main" });
    fill(root, barEl, mainEl);
    fill(body, root);

    let selectedId = null;
    let showConnect = false;
    let detected = null;
    let detectLoading = false;
    let formProvider = "google_drive";
    let formMode = "sync_folder";

    // Browser state per selected drive
    let pathStack = [{ id: "", label: "Root" }];
    let entries = [];
    let browseLoading = false;
    let browseErr = "";
    let searchQuery = "";
    let preview = null;

    function activeDrive() {
      const list = state.cloudDrives || [];
      if (!list.length) return null;
      return list.find((d) => d.account_id === selectedId) || list[0];
    }

    async function loadDetected(force = false) {
      if (hasDeviceKey()) return;
      if (detectLoading || (detected && !force)) return;
      detectLoading = true;
      try {
        detected = await get("/rpc/v1/cloud-drives/detect");
      } catch {
        detected = { rclone_installed: false, rclone_version: null, detected: [] };
      } finally {
        detectLoading = false;
        draw();
      }
    }

    async function browse(pathId, label) {
      const drv = activeDrive();
      if (!drv) return;
      if (label !== undefined) {
        if (!pathId) pathStack = [{ id: "", label: "Root" }];
        else pathStack = [...pathStack, { id: pathId, label }];
      }
      searchQuery = "";
      preview = null;
      browseLoading = true;
      browseErr = "";
      draw();
      try {
        const cur = pathStack[pathStack.length - 1]?.id || "";
        const r = await get(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/files?path=${encodeURIComponent(cur)}`);
        entries = r.entries || [];
      } catch (e) {
        entries = [];
        browseErr = e.message || "Could not list drive files.";
      } finally {
        browseLoading = false;
        draw();
      }
    }

    async function runSearch(q) {
      const drv = activeDrive();
      if (!drv) return;
      const clean = (q || "").trim();
      searchQuery = clean;
      if (!clean) return browse(pathStack[pathStack.length - 1]?.id || "");
      preview = null;
      browseLoading = true;
      browseErr = "";
      draw();
      try {
        const r = await get(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/search?q=${encodeURIComponent(clean)}`);
        entries = r.entries || [];
      } catch (e) {
        entries = [];
        browseErr = e.message || "Search failed.";
      } finally {
        browseLoading = false;
        draw();
      }
    }

    async function openFilePreview(entry) {
      const drv = activeDrive();
      if (!drv) return;
      preview = { loading: true, entry };
      draw();
      try {
        const r = await post(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/read`, { file: entry.id });
        preview = { loading: false, entry, data: r };
      } catch (e) {
        preview = { loading: false, entry, error: e.message || "Could not read file." };
      }
      draw();
    }

    function drawBar() {
      const list = state.cloudDrives || [];
      const cur = activeDrive();
      fill(barEl,
        h("div", { class: "cd-pills" },
          list.map((d) => {
            const m = provMeta(d.provider);
            const active = !showConnect && cur?.account_id === d.account_id;
            return h("button", {
              type: "button",
              class: `cd-pill ${active ? "active" : ""}`,
              title: `${m.name} (${MODE_LABELS[d.mode] || d.mode}) · ${d.access_mode === "write" ? "Read & write" : "Read only"}`,
              onclick: () => {
                showConnect = false;
                selectedId = d.account_id;
                pathStack = [{ id: "", label: "Root" }];
                browse("");
              },
            },
              h("span", null, m.icon),
              h("span", { class: "cd-pill-name" }, d.label),
              h("span", { class: `cd-dot ${d.signed_in ? "ok" : "warn"}` }));
          }),
          !hasDeviceKey() ? h("button", {
            type: "button",
            class: `btn btn-sm ${showConnect || !list.length ? "btn-accent" : ""}`,
            onclick: () => {
              showConnect = !showConnect || !list.length;
              if (showConnect) loadDetected(true);
              draw();
            },
          }, showConnect && list.length ? "← Back" : "+ Connect") : null));
    }

    function drawConnectPanel() {
      const pm = provMeta(formProvider);
      if (!pm.modes.includes(formMode)) formMode = pm.modes[0];

      const labelInput = h("input", { class: "filter-input grow", placeholder: `Label (default: ${pm.name})` });
      const accessSelect = h("select", { "aria-label": "Access mode" },
        h("option", { value: "read" }, "Read only"),
        h("option", { value: "write" }, "Read and write"));

      const folderInput = h("input", { class: "filter-input grow", placeholder: formProvider === "proton_drive" ? "e.g. C:\\Users\\you\\Proton Drive" : formProvider === "onedrive" ? "e.g. C:\\Users\\you\\OneDrive" : "e.g. G:\\My Drive" });
      const remoteInput = h("input", { class: "filter-input grow", placeholder: formProvider === "proton_drive" ? "rclone remote name (e.g. protondrive)" : "rclone remote name (e.g. gdrive)" });
      const clientIdInput = h("input", { class: "filter-input grow", placeholder: formProvider === "google_drive" ? "Google OAuth Client ID (Desktop app)" : "Microsoft App (client) ID" });
      const clientSecretInput = h("input", { class: "filter-input grow", type: "password", placeholder: "Client Secret (optional for PKCE / required by Google Desktop)" });
      const tenantInput = h("input", { class: "filter-input grow", placeholder: "Tenant ID (leave blank for common / personal + work)" });

      const detList = detected?.detected || [];
      const connectedTargets = new Set((state.cloudDrives || []).map((d) => (d.config?.local_path || d.config?.remote_name || "").toLowerCase()));

      const modeSpecific = formMode === "sync_folder"
        ? h("div", { class: "card-row" },
            folderInput,
            h("button", {
              type: "button",
              class: "btn btn-sm",
              onclick: async (e) => {
                const btn = e.currentTarget;
                btn.disabled = true;
                try {
                  const r = await post("/rpc/v1/projects/folder/browse", {
                    title: `Select your ${pm.name} sync folder`,
                    start: folderInput.value.trim() || null,
                  });
                  if (r?.path) folderInput.value = r.path;
                } finally {
                  btn.disabled = false;
                }
              },
            }, "📁 Browse"))
        : formMode === "rclone"
          ? h("div", { class: "stack", style: "gap:5px" },
              remoteInput,
              h("small", { class: "mono" },
                detected?.rclone_installed
                  ? `rclone detected (${detected.rclone_version || "installed"}). Run \`rclone config\` once in a terminal to authorize a ${pm.name} remote.`
                  : "Install rclone (https://rclone.org) and run `rclone config` to create an end-to-end encrypted Proton Drive, Google Drive, or OneDrive remote."))
          : h("div", { class: "stack", style: "gap:5px" },
              clientIdInput,
              clientSecretInput,
              formProvider === "onedrive" ? tenantInput : null,
              h("small", { class: "mono" },
                formProvider === "google_drive"
                  ? "Uses native loopback OAuth2 PKCE (Google Cloud Console → Desktop app Client ID → Drive API enabled). Tokens are stored privately in Catbot's key box."
                  : "Uses native Microsoft Graph OAuth2 PKCE (Entra/Azure App Registration → Mobile & desktop redirect http://localhost). Tokens are stored privately in Catbot's key box."));

      fill(mainEl,
        h("div", { class: "stack", style: "gap:10px" },
          detList.length ? h("div", { class: "card stack", style: "gap:6px" },
            h("div", { class: "card-row" },
              h("strong", null, "Detected on this PC"),
              h("button", { type: "button", class: "btn btn-sm", onclick: () => loadDetected(true) }, "↻ Rescan")),
            detList.map((d) => {
              const m = provMeta(d.provider);
              const already = connectedTargets.has((d.target || "").toLowerCase());
              return h("div", { class: "card-row wrap" },
                h("div", { class: "grow" },
                  h("strong", null, `${m.icon} ${d.label}`),
                  h("div", { class: "mono" }, `${d.detail} · ${d.target}`)),
                h("button", {
                  type: "button",
                  class: "btn btn-sm btn-accent",
                  disabled: already,
                  onclick: async (e) => {
                    const res = await attempt(() => post("/rpc/v1/cloud-drives", {
                      provider: d.provider,
                      mode: d.mode,
                      label: d.label,
                      access_mode: "read",
                      local_path: d.mode === "sync_folder" ? d.target : null,
                      remote_name: d.mode === "rclone" ? d.target : null,
                    }), { button: e.currentTarget, failed: "Could not connect drive" });
                    if (res?.drive) {
                      toast(`Connected ${res.drive.label}.`);
                      selectedId = res.drive.account_id;
                      showConnect = false;
                      await load("cloudDrives");
                      browse("");
                    }
                  },
                }, already ? "Connected ✓" : "Connect"));
            })) : null,

          h("div", { class: "card stack", style: "gap:8px" },
            h("strong", null, "Add a Cloud Drive"),
            h("div", { class: "card-row wrap" },
              Object.entries(PROVIDERS).map(([key, info]) => h("button", {
                type: "button",
                class: `btn btn-sm ${formProvider === key ? "btn-accent" : ""}`,
                onclick: () => { formProvider = key; drawConnectPanel(); },
              }, `${info.icon} ${info.name}`))),
            h("div", { class: "card-row wrap" },
              pm.modes.map((m) => h("button", {
                type: "button",
                class: `btn btn-sm ${formMode === m ? "btn-accent" : ""}`,
                onclick: () => { formMode = m; drawConnectPanel(); },
              }, MODE_LABELS[m]))),
            formProvider === "proton_drive"
              ? h("small", { class: "mono" }, "Proton Drive uses end-to-end PGP encryption without a public OAuth API, so Catbot connects directly through your Proton Drive Desktop sync folder or rclone's native protondrive backend.")
              : null,
            h("div", { class: "card-row wrap" }, labelInput, accessSelect),
            modeSpecific,
            h("div", { class: "card-row" },
              h("button", {
                type: "button",
                class: "btn btn-sm btn-accent",
                onclick: async (e) => {
                  const res = await attempt(() => post("/rpc/v1/cloud-drives", {
                    provider: formProvider,
                    mode: formMode,
                    label: labelInput.value.trim() || null,
                    access_mode: accessSelect.value,
                    local_path: formMode === "sync_folder" ? folderInput.value.trim() : null,
                    remote_name: formMode === "rclone" ? remoteInput.value.trim() : null,
                    client_id: formMode === "oauth" ? clientIdInput.value.trim() : null,
                    client_secret: formMode === "oauth" ? clientSecretInput.value.trim() : null,
                    tenant_id: formMode === "oauth" && formProvider === "onedrive" ? tenantInput.value.trim() : null,
                  }), { button: e.currentTarget, failed: "Could not save drive" });
                  if (!res?.drive) return;
                  selectedId = res.drive.account_id;
                  showConnect = false;
                  await load("cloudDrives");
                  if (formMode === "oauth") {
                    const auth = await attempt(() => post(`/rpc/v1/cloud-drives/${encId(res.drive.account_id)}/oauth/start`), {
                      failed: "Could not start sign-in",
                    });
                    if (auth?.authorize_url) toast("Opened browser to finish sign-in.");
                  } else {
                    toast(`Connected ${res.drive.label}.`);
                    browse("");
                  }
                },
              }, formMode === "oauth" ? `Save & Sign in to ${pm.name}` : `Connect ${pm.name}`)))));
    }

    function drawBrowser(drv) {
      const m = provMeta(drv.provider);
      const searchInput = h("input", {
        class: "filter-input grow",
        value: searchQuery,
        placeholder: `Search ${drv.label}…`,
        "aria-label": "Search cloud drive",
      });
      const uploadInput = h("input", { type: "file", hidden: true });
      uploadInput.onchange = async () => {
        const file = uploadInput.files?.[0];
        uploadInput.value = "";
        if (!file) return;
        if (file.size > 100 * 1024 * 1024) return void toast("File is bigger than 100 MB.", "error");
        try {
          const b64 = await fileToBase64(file);
          const cur = pathStack[pathStack.length - 1]?.id || "";
          await attempt(() => post(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/upload`, {
            folder: cur,
            filename: file.name,
            base64_data: b64,
          }), { failed: "Upload failed", done: `Uploaded ${file.name}.` });
          browse(cur);
        } catch (err) {
          toast(err.message || "Upload failed", "error");
        }
      };

      const needsOAuth = drv.mode === "oauth" && !drv.signed_in;

      fill(mainEl,
        h("div", { class: "stack", style: "gap:6px; height:100%; min-height:0" },
          h("div", { class: "card-row wrap" },
            h("strong", null, `${m.icon} ${drv.label}`),
            h("span", { class: "pill pill-muted" }, MODE_LABELS[drv.mode] || drv.mode),
            drv.config?.account_email ? h("span", { class: "mono" }, drv.config.account_email) : null,
            h("span", { class: "grow" }),
            !hasDeviceKey() ? h("button", {
              type: "button",
              class: `btn btn-sm ${drv.access_mode === "write" ? "btn-accent" : ""}`,
              title: "Toggle Read-only vs Read & write access for bots and uploads",
              onclick: async (e) => {
                const next = drv.access_mode === "write" ? "read" : "write";
                const ok = await attempt(() => patch(`/rpc/v1/cloud-drives/${encId(drv.account_id)}`, { access_mode: next }), {
                  button: e.currentTarget,
                  failed: "Could not update permissions",
                });
                if (ok) {
                  await load("cloudDrives");
                  toast(`${drv.label} set to ${next === "write" ? "Read & write" : "Read only"}.`);
                }
              },
            }, drv.access_mode === "write" ? "✎ Read/Write" : "🔒 Read only") : null,
            !hasDeviceKey() && drv.mode === "oauth" ? h("button", {
              type: "button",
              class: "btn btn-sm btn-accent",
              onclick: async (e) => {
                const r = await attempt(() => post(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/oauth/start`), {
                  button: e.currentTarget,
                  failed: "Could not start sign-in",
                });
                if (r?.authorize_url) toast("Opened browser to sign in.");
              },
            }, drv.signed_in ? "🔑 Re-auth" : "🔑 Sign in") : null,
            !hasDeviceKey() ? h("button", {
              type: "button",
              class: "btn btn-sm btn-danger",
              onclick: async (e) => {
                if (!(await confirmDialog(`Disconnect ${drv.label}?`, "Removes this drive from Catbot V2 (files in your cloud stay untouched).", "Disconnect"))) return;
                const ok = await attempt(() => del(`/rpc/v1/cloud-drives/${encId(drv.account_id)}`), {
                  button: e.currentTarget,
                  failed: "Could not disconnect",
                });
                if (ok) {
                  selectedId = null;
                  entries = [];
                  await load("cloudDrives");
                }
              },
            }, "✕") : null),

          needsOAuth
            ? h("div", { class: "card stack" },
                h("strong", null, `Sign in to ${m.name} to browse files`),
                h("small", { class: "mono" }, "Click 🔑 Sign in above to open your browser and authorize Catbot V2."))
            : h("div", { class: "stack", style: "gap:6px; flex:1; min-height:0" },
                h("form", {
                  class: "card-row",
                  onsubmit: (e) => { e.preventDefault(); runSearch(searchInput.value); },
                },
                  h("button", {
                    type: "button",
                    class: "icon-btn",
                    title: "Up one folder",
                    disabled: pathStack.length <= 1 && !searchQuery,
                    onclick: () => {
                      if (searchQuery) return browse(pathStack[pathStack.length - 1]?.id || "");
                      if (pathStack.length > 1) {
                        pathStack = pathStack.slice(0, -1);
                        browse(pathStack[pathStack.length - 1].id);
                      }
                    },
                  }, "↑"),
                  searchInput,
                  h("button", { type: "submit", class: "btn btn-sm" }, "Search"),
                  h("button", { type: "button", class: "icon-btn", title: "Refresh", onclick: () => browse(pathStack[pathStack.length - 1]?.id || "") }, "↻"),
                  drv.access_mode === "write" ? h("button", {
                    type: "button",
                    class: "btn btn-sm",
                    title: "Create new folder",
                    onclick: async () => {
                      const name = await promptDialog("New Cloud Folder", "", { label: "Folder name", yes: "Create" });
                      if (!name?.trim()) return;
                      const cur = pathStack[pathStack.length - 1]?.id || "";
                      const r = await attempt(() => post(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/mkdir`, {
                        parent: cur,
                        name: name.trim(),
                      }), { failed: "Could not create folder", done: `Created ${name.trim()}.` });
                      if (r) browse(cur);
                    },
                  }, "+ Dir") : null,
                  drv.access_mode === "write" ? h("button", {
                    type: "button",
                    class: "btn btn-sm btn-accent",
                    title: "Upload file (up to 100 MB)",
                    onclick: () => uploadInput.click(),
                  }, "⬆") : null,
                  uploadInput),

                h("div", { class: "cd-crumbs mono" },
                  searchQuery
                    ? h("span", null, `Search: "${searchQuery}" (${entries.length})`)
                    : pathStack.map((seg, i) => h("button", {
                        type: "button",
                        class: "cd-crumb",
                        onclick: () => {
                          pathStack = pathStack.slice(0, i + 1);
                          browse(seg.id);
                        },
                      }, i === 0 ? seg.label : `/ ${seg.label}`))),

                browseErr ? h("div", { class: "ff-err mono" }, browseErr) : null,

                preview ? h("div", { class: "card cd-preview stack", style: "gap:6px" },
                  h("div", { class: "card-row wrap" },
                    h("strong", null, preview.entry.name),
                    preview.data?.size_bytes != null ? h("span", { class: "mono" }, bytes(preview.data.size_bytes)) : null,
                    h("span", { class: "grow" }),
                    h("button", {
                      type: "button",
                      class: "btn btn-sm btn-accent",
                      onclick: async (e) => {
                        const r = await attempt(() => post(`/rpc/v1/cloud-drives/${encId(drv.account_id)}/import`, { file: preview.entry.id }), {
                          button: e.currentTarget,
                          failed: "Could not import file",
                        });
                        if (r?.ok) {
                          await load("assets", "pdfs");
                          toast(`Imported ${preview.entry.name} into Catbot Artifacts.`);
                        }
                      },
                    }, "⬇ Import to Catbot"),
                    preview.entry.web_url ? h("a", {
                      class: "btn btn-sm",
                      href: preview.entry.web_url,
                      target: "_blank",
                      rel: "noopener",
                    }, "↗ Open") : null,
                    h("button", { type: "button", class: "icon-btn", onclick: () => { preview = null; draw(); } }, "✕")),
                  preview.loading
                    ? h("div", { class: "mono" }, "Loading file…")
                    : preview.error
                      ? h("div", { class: "ff-err mono" }, preview.error)
                      : preview.data?.is_text
                        ? h("pre", { class: "cd-preview-pre" }, preview.data.text || "(empty file)")
                        : h("div", { class: "mono" }, `Binary file (${preview.data?.mime_type || "file"}). Click "⬇ Import to Catbot" to bring it into Artifacts / PDFs for your bots.`)) : null,

                h("div", { class: "cd-list" },
                  browseLoading
                    ? h("div", { class: "mono" }, "Loading files…")
                    : entries.length
                      ? entries.map((e) => h("div", {
                          class: "cd-row",
                          onclick: () => (e.is_folder ? browse(e.id, e.name) : openFilePreview(e)),
                        },
                          h("span", { class: "cd-row-ico" }, e.is_folder ? "📁" : "📄"),
                          h("span", { class: "cd-row-name" }, e.name),
                          !e.is_folder && e.size_bytes != null ? h("span", { class: "mono cd-row-size" }, bytes(e.size_bytes)) : null))
                      : h("div", { class: "mono" }, "This folder is empty.")))));
    }

    function draw() {
      drawBar();
      const drv = activeDrive();
      if (!drv || showConnect) {
        if (!detected && !detectLoading) loadDetected(false);
        drawConnectPanel();
      } else {
        drawBrowser(drv);
      }
    }

    watch("cloudDrives", () => {
      const drv = activeDrive();
      if (drv && drv.account_id !== selectedId) {
        selectedId = drv.account_id;
        pathStack = [{ id: "", label: "Root" }];
        if (!showConnect && drv.signed_in) {
          browse("");
          return;
        }
      }
      draw();
    });

    if (activeDrive()?.signed_in) browse("");
    else draw();
  },
};
