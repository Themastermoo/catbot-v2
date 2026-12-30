// The Projects box: square tiles that expand in place into 2x2 cards, with Assign Bots / Assign
// Teams pop-out windows, New Project, and Hide Project.
import { h, fill, reconcile, icon } from "./dom.js";
import { state, watch, load, teamMembers } from "./store.js";
import { post, put, id } from "./api.js";
import { on } from "./events.js";
import { openDialog, openMenu, attempt, toast } from "./dialogs.js";
import { botMark, resolveColorHex } from "./mascots.js";
import { refreshHead } from "./board.js";

const HIDDEN_KEY = "catbot_v2_hidden_projects";
const STANDARD = { standard_name: "VaultCodex-STE", spec_rel_path: "docs/SPEC.md", index_rel_path: "docs/INDEX.md", enforce_ste: true };
const reducedMotion = () => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

let query = "";
let box = null;
let place = null;
let hiddenBtn = null;
let animGen = 0;
const open = new Set();
const hidden = new Set();
try {
  const saved = JSON.parse(localStorage.getItem(HIDDEN_KEY) || "[]");
  if (Array.isArray(saved)) for (const p of saved) if (typeof p === "string") hidden.add(p);
} catch { /* none */ }

function saveHidden() {
  try { localStorage.setItem(HIDDEN_KEY, JSON.stringify([...hidden])); } catch { /* full or off */ }
}

function hideProject(entry) {
  open.delete(entry.root_path);
  hidden.add(entry.root_path);
  saveHidden();
  draw();
  refreshHead("projects");
  toast(`Hidden "${entry.name}".`, "info", { label: "Undo", run: () => unhideProject(entry.root_path) });
}

function unhideProject(rootPath) {
  hidden.delete(rootPath);
  saveHidden();
  draw();
  refreshHead("projects");
}

function openHiddenDialog() {
  const list = h("div", { class: "assign-list" });
  const render = () => {
    const entries = state.projectEntries.filter((e) => hidden.has(e.root_path));
    const extras = [...hidden].filter((p) => !entries.some((e) => e.root_path === p));
    if (!entries.length && !extras.length) {
      fill(list, h("div", { class: "mono" }, "No hidden projects."));
      return;
    }
    fill(list,
      entries.map((e) => h("div", { class: "assign-row" },
        h("div", { class: "assign-meta" }, h("strong", null, e.name), h("span", { class: "mono one-line" }, e.root_path)),
        h("button", { class: "btn btn-sm", onclick: () => { unhideProject(e.root_path); render(); } }, "Show"))),
      extras.map((p) => h("div", { class: "assign-row" },
        h("div", { class: "assign-meta" }, h("strong", null, p.split("/").pop() || p), h("span", { class: "mono one-line" }, p)),
        h("button", { class: "btn btn-sm", onclick: () => { unhideProject(p); render(); } }, "Show"))));
  };
  const d = openDialog({
    title: "Hidden projects",
    body: [h("p", { class: "panel-lead" }, "Hidden folders stay on disk — they are just tucked out of the Projects card."), list],
    actions: [
      h("button", { class: "btn btn-sm", onclick: () => { hidden.clear(); saveHidden(); draw(); refreshHead("projects"); d.close(); } }, "Show all"),
      h("button", { class: "btn btn-sm btn-accent", onclick: () => d.close() }, "Done"),
    ],
  });
  render();
}

const save = async (name, root_path, standard_name = STANDARD.standard_name) =>
  (await post("/rpc/v1/projects", { name, root_path, doc_standard: { ...STANDARD, standard_name } })).project;

function folder() {
  const svg = icon("M3 6.5A2.5 2.5 0 0 1 5.5 4h4.1l2 2.2H18.5A2.5 2.5 0 0 1 21 8.7v8.8a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5v-11Z", 28, { "stroke-width": 1.6, class: "proj-tile-icon" });
  svg.firstChild.setAttribute("fill", "currentColor");
  svg.firstChild.setAttribute("fill-opacity", "0.22");
  return svg;
}

function openAssignDialog(entry, kind) {
  let filter = "";
  let currentProject = entry.project || null;
  const owners = new Set((currentProject?.owners || []).map((o) => `${o.kind}:${o.id}`));
  const teamNames = new Map(state.teams.map((t) => [t.team_id, t.name]));
  const list = h("div", { class: "assign-list" });
  const search = h("input", {
    class: "filter-input",
    type: "search",
    autofocus: true,
    placeholder: kind === "bot" ? "Filter bots…" : "Filter teams…",
    "aria-label": kind === "bot" ? "Filter bots" : "Filter teams",
    oninput: (e) => { filter = e.target.value; render(); },
  });

  const toggleOwner = async (ownerId, checkbox) => {
    const assigned = checkbox.checked;
    checkbox.disabled = true;
    const ok = await attempt(async () => {
      if (!currentProject) currentProject = await save(entry.name, entry.root_path);
      await post(`/rpc/v1/projects/${id(currentProject.project_id)}/owners`, { owner: { kind, id: ownerId }, assigned });
      if (assigned) owners.add(`${kind}:${ownerId}`); else owners.delete(`${kind}:${ownerId}`);
    }, { failed: "Could not update assignment" });
    checkbox.disabled = false;
    if (!ok) checkbox.checked = !assigned;
    await load("projects");
  };

  const render = () => {
    const q = filter.trim().toLowerCase();
    if (kind === "bot") {
      const bots = state.bots.filter((b) => !q || `${b.name || ""} ${b.bot_id} ${b.title || ""} ${teamNames.get(b.team_id) || ""}`.toLowerCase().includes(q));
      if (!bots.length) return fill(list, h("div", { class: "mono" }, q ? `No bots match "${filter}".` : "No bots yet."));
      fill(list, bots.map((b) => {
        const cb = h("input", { type: "checkbox", checked: owners.has(`bot:${b.bot_id}`), onchange: () => toggleOwner(b.bot_id, cb) });
        const sub = [b.title?.trim(), teamNames.get(b.team_id) ? `#${teamNames.get(b.team_id)}` : null].filter(Boolean).join(" · ");
        return h("label", { class: "assign-row assign-pick" },
          cb,
          botMark(b, 24),
          h("span", { class: "assign-meta" },
            h("strong", { class: "one-line" }, b.name || b.bot_id),
            sub ? h("span", { class: "mono one-line" }, sub) : null),
          h("span", { class: "bot-handle" }, `@${b.bot_id}`));
      }));
    } else {
      const teams = state.teams.filter((t) => !q || `${t.name} ${t.team_id}`.toLowerCase().includes(q));
      if (!teams.length) return fill(list, h("div", { class: "mono" }, q ? `No teams match "${filter}".` : "No teams yet."));
      fill(list, teams.map((t) => {
        const cb = h("input", { type: "checkbox", checked: owners.has(`team:${t.team_id}`), onchange: () => toggleOwner(t.team_id, cb) });
        const count = teamMembers(t.team_id).length;
        return h("label", { class: "assign-row assign-pick" },
          cb,
          h("span", { class: "team-badge", style: `background:${resolveColorHex(t.color)}` }, "#"),
          h("span", { class: "assign-meta" },
            h("strong", { class: "one-line" }, t.name),
            h("span", { class: "mono" }, `${count} ${count === 1 ? "bot" : "bots"}`)));
      }));
    }
  };

  const d = openDialog({
    title: `${kind === "bot" ? "Assign bots" : "Assign teams"} — ${entry.name}`,
    body: [h("div", { class: "mono path" }, entry.root_path), search, list],
    actions: [h("button", { class: "btn btn-sm btn-accent", onclick: () => d.close() }, "Done")],
  });
  render();
}

function openProjectMenu(e, entry) {
  e.preventDefault();
  const isExpanded = open.has(entry.root_path);
  const anchor = { getBoundingClientRect: () => ({ left: e.clientX, right: e.clientX + 4, top: e.clientY, bottom: e.clientY + 4 }) };
  openMenu(anchor, [
    { label: isExpanded ? "Collapse tile" : "Expand tile", run: () => toggleTile(entry.root_path) },
    { label: "Assign bots…", run: () => openAssignDialog(entry, "bot") },
    { label: "Assign teams…", run: () => openAssignDialog(entry, "team") },
    null,
    { label: "Hide project", danger: true, run: () => hideProject(entry) },
  ]);
}

function scrollTileIntoView(path) {
  if (!box) return;
  for (const el of box.children) {
    if (el.__key === path) {
      el.scrollIntoView({ block: "nearest", behavior: reducedMotion() ? "auto" : "smooth" });
      break;
    }
  }
}

function toggleTile(path) {
  const opening = !open.delete(path);
  if (opening) open.add(path);
  if (!box) return draw();
  const before = new Map();
  for (const el of box.children) {
    if (el.__key !== undefined) before.set(el.__key, el.getBoundingClientRect());
  }
  draw();
  if (reducedMotion()) {
    if (opening) scrollTileIntoView(path);
    return;
  }
  const gen = ++animGen;
  const moved = [];
  for (const el of box.children) {
    const prev = before.get(el.__key);
    if (!prev || !prev.width || !prev.height) continue;
    const next = el.getBoundingClientRect();
    if (!next.width || !next.height) continue;
    const dx = prev.left - next.left;
    const dy = prev.top - next.top;
    const sx = prev.width / next.width;
    const sy = prev.height / next.height;
    if (Math.abs(dx) < 0.5 && Math.abs(dy) < 0.5 && Math.abs(sx - 1) < 0.01 && Math.abs(sy - 1) < 0.01) continue;
    el.__animGen = gen;
    el.style.transition = "none";
    el.style.transformOrigin = "top left";
    el.style.transform = `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})`;
    if (el.__key === path && opening) el.classList.add("is-opening");
    moved.push(el);
  }
  if (!moved.length) {
    if (opening) scrollTileIntoView(path);
    return;
  }
  void box.offsetHeight;
  requestAnimationFrame(() => {
    for (const el of moved) {
      if (el.__animGen !== gen) continue;
      el.style.transition = "transform 240ms cubic-bezier(0.22, 1, 0.36, 1)";
      el.style.transform = "";
      const clean = () => {
        if (el.__animGen !== gen) return;
        el.style.transition = "";
        el.style.transformOrigin = "";
        el.classList.remove("is-opening");
        el.removeEventListener("transitionend", onEnd);
      };
      const onEnd = (e) => { if (e.target === el && e.propertyName === "transform") clean(); };
      el.addEventListener("transitionend", onEnd);
      setTimeout(clean, 300);
    }
    if (opening) scrollTileIntoView(path);
  });
}

function tile(entry) {
  const project = entry.project;
  const ownerList = project?.owners || [];
  const botCount = ownerList.filter((o) => o.kind === "bot").length;
  const teamCount = ownerList.filter((o) => o.kind === "team").length;
  const totalOwners = ownerList.length;
  const flip = () => toggleTile(entry.root_path);
  const onMenu = (e) => openProjectMenu(e, entry);

  if (!open.has(entry.root_path)) {
    return h("div", { class: `proj-tile ${entry.saved ? "saved" : ""}`, oncontextmenu: onMenu },
      h("button", { class: "proj-tile-btn", title: `${entry.name} — ${entry.root_path} (Right-click for options)`, "aria-expanded": "false", onclick: flip },
        totalOwners ? h("span", { class: "proj-tile-dot", title: `${totalOwners} assigned` }, String(totalOwners)) : entry.saved ? h("span", { class: "proj-tile-dot", title: "Open project" }, "●") : null,
        folder(), h("span", { class: "proj-tile-name" }, entry.name)));
  }

  const task = h("input", { class: "filter-input grow", placeholder: "Quick task…", "aria-label": `New task in ${entry.name}` });
  return h("div", { class: `proj-tile expanded ${entry.saved ? "saved" : ""}`, oncontextmenu: onMenu },
    h("button", { class: "proj-row-head", title: entry.name, "aria-expanded": "true", onclick: flip },
      h("span", { class: "proj-row-name" }, `▾ ${entry.name}`),
      h("span", { class: `pill ${entry.saved ? "pill-ok" : "pill-muted"}` }, entry.saved ? "open" : "folder")),
    h("div", { class: "proj-row-body" },
      h("div", { class: "mono path proj-path", title: entry.root_path }, entry.root_path),
      h("div", { class: "proj-assign-row" },
        h("button", { class: "btn btn-sm proj-assign-btn", onclick: () => openAssignDialog(entry, "bot") },
          "Assign bots", botCount ? h("span", { class: "pill pill-ok proj-count" }, String(botCount)) : null),
        h("button", { class: "btn btn-sm proj-assign-btn", onclick: () => openAssignDialog(entry, "team") },
          "Assign teams", teamCount ? h("span", { class: "pill pill-ok proj-count" }, String(teamCount)) : null)),
      project
        ? h("form", { class: "proj-foot", onsubmit: async (e) => {
          e.preventDefault();
          const title = task.value.trim();
          if (title && await attempt(() => post(`/rpc/v1/projects/${id(project.project_id)}/tasks`, { title, assigned_bot: state.activeBot || null }), { button: e.submitter, failed: "Task not added", done: "Task added." })) task.value = "";
        } }, task, h("button", { class: "btn btn-sm", type: "submit" }, "+"))
        : h("div", { class: "proj-foot" },
          h("span", { class: "mono one-line" }, "Not open yet"),
          h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(() => save(entry.name, entry.root_path), { button: e.currentTarget, failed: "Could not open it" }).then(() => load("projects")) }, "Open")),
      h("button", { class: "btn btn-sm proj-hide-btn", title: "Hide from the Projects card (folder stays on disk)", onclick: () => hideProject(entry) }, "Hide project")));
}

function visibleEntries() {
  return state.projectEntries.filter((e) => !hidden.has(e.root_path));
}

function draw() {
  if (!box) return;
  if (place) {
    place.placeholder = `Filter ${state.projectsDir || "projects"}…`;
    place.title = state.projectsDir || "";
  }
  if (hiddenBtn) {
    const n = state.projectEntries.filter((e) => hidden.has(e.root_path)).length;
    hiddenBtn.hidden = n === 0;
    hiddenBtn.textContent = `👁 ${n}`;
    hiddenBtn.title = `Show ${n} hidden ${n === 1 ? "project" : "projects"}`;
  }
  const q = query.trim().toLowerCase();
  const shown = visibleEntries().filter((e) => !q || `${e.name} ${e.root_path}`.toLowerCase().includes(q));
  if (!shown.length) {
    if (q) return fill(box, h("div", { class: "mono wide" }, `No projects match "${query}".`));
    if (hidden.size) return fill(box, h("div", { class: "mono wide" }, "All projects are hidden. Click the eye button above to show them."));
    return fill(box, h("div", { class: "stack wide", style: "gap:8px;padding:6px 2px" },
      h("div", { class: "mono" }, `No folders found in ${state.projectsDir}.`),
      h("button", { class: "btn btn-sm self-start", onclick: openProjectsFolderDialog }, "📁 Choose Projects folder…")));
  }
  reconcile(box, shown, (e) => e.root_path, (e) => JSON.stringify([e, open.has(e.root_path)]), tile);
}

function openProjectsFolderDialog() {
  const input = h("input", {
    type: "text",
    class: "filter-input grow",
    value: state.projectsDir || "",
    placeholder: "e.g. C:\\Projects or /home/user/Projects",
    required: true,
  });
  const browseBtn = h("button", {
    type: "button",
    class: "btn",
    title: "Open native folder picker",
    onclick: async () => {
      const r = await attempt(() => post("/rpc/v1/projects/folder/browse", {}), {
        button: browseBtn,
        failed: "Could not open folder picker",
      });
      if (r && r.path) input.value = r.path;
    },
  }, "📁 Browse…");
  const form = h("form", {
    class: "stack",
    onsubmit: async (e) => {
      e.preventDefault();
      const target = input.value.trim();
      if (!target) return;
      const r = await attempt(() => put("/rpc/v1/projects/folder", { path: target }), {
        button: e.submitter,
        failed: "Could not update Projects folder",
        done: "Projects folder updated.",
      });
      if (r) {
        d.close();
        await load("projects");
      }
    },
  },
  h("div", { class: "muted" }, "Choose the root folder Catbot scans for your projects."),
  h("div", { class: "card-row" }, input, browseBtn),
  h("div", { class: "modal-actions" },
    h("button", { type: "button", class: "btn", onclick: () => d.close() }, "Cancel"),
    h("button", { type: "submit", class: "btn btn-accent" }, "Save folder")));
  const d = openDialog({ title: "Projects folder", width: 480, body: [form] });
}

export function openNewProject() {
  const name = h("input", { type: "text", placeholder: "e.g. Space Arcade", required: true });
  const path = h("input", { type: "text", placeholder: `${state.projectsDir}/SpaceArcade`, required: true });
  const std = h("input", { type: "text", value: STANDARD.standard_name });
  const form = h("form", { onsubmit: async (e) => {
    e.preventDefault();
    if (await attempt(() => save(name.value.trim(), path.value.trim(), std.value.trim() || undefined), { button: e.submitter, failed: "Could not open the project" })) { d.close(); toast("Project opened."); load("projects"); }
  } },
  h("label", null, h("span", null, "Project name"), name), h("label", null, h("span", null, "Folder (its full path)"), path), h("label", null, h("span", null, "Documentation standard"), std),
  h("div", { class: "modal-actions" }, h("button", { class: "btn", onclick: () => d.close() }, "Cancel"), h("button", { class: "btn btn-accent", type: "submit" }, "Open project")));
  const d = openDialog({ title: "New project", body: [form] });
}

export const projectsWidget = {
  id: "projects", icon: "📁",
  title: () => "Projects",
  badge: () => String(visibleEntries().length),
  mount(body) {
    place = h("input", { class: "filter-input grow", type: "search", placeholder: "Filter projects…", "aria-label": "Filter projects", oninput: (e) => { query = e.target.value; draw(); } });
    hiddenBtn = h("button", { class: "btn btn-sm", hidden: true, onclick: openHiddenDialog });
    const toolbar = h("div", { class: "proj-toolbar" },
      place,
      hiddenBtn,
      h("button", { class: "btn btn-sm", title: "Set where your Projects folder is", onclick: openProjectsFolderDialog }, "📁 Folder"),
      h("button", { class: "btn btn-sm btn-accent", onclick: openNewProject }, "+ New Project"));
    box = h("div", { class: "sidebar-scroll-list projects-list projects-grid" });
    fill(body, toolbar, box);
    watch(["projectEntries", "projectsDir", "bots", "teams"], () => { draw(); refreshHead("projects"); });
    on("project.saved", () => load("projects"));
    draw();
  },
};
