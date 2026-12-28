// The Projects box: a square tile for each folder, opening to who may use it.
import { h, fill, reconcile, icon } from "./dom.js";
import { state, watch, load } from "./store.js";
import { post, id } from "./api.js";
import { on } from "./events.js";
import { openDialog, attempt, toast } from "./dialogs.js";

let query = "";
let box = null;
let place = null;
let animGen = 0;
const open = new Set();
const STANDARD = { standard_name: "VaultCodex-STE", spec_rel_path: "docs/SPEC.md", index_rel_path: "docs/INDEX.md", enforce_ste: true };
const reducedMotion = () => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

const save = async (name, root_path, standard_name = STANDARD.standard_name) => (await post("/rpc/v1/projects", { name, root_path, doc_standard: { ...STANDARD, standard_name } })).project;

function folder() {
  const svg = icon("M3 6.5A2.5 2.5 0 0 1 5.5 4h4.1l2 2.2H18.5A2.5 2.5 0 0 1 21 8.7v8.8a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5v-11Z", 28, { "stroke-width": 1.6, class: "proj-tile-icon" });
  svg.firstChild.setAttribute("fill", "currentColor");
  svg.firstChild.setAttribute("fill-opacity", "0.22");
  return svg;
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
  const owners = new Set((project?.owners || []).map((o) => `${o.kind}:${o.id}`));
  const flip = () => toggleTile(entry.root_path);
  if (!open.has(entry.root_path)) {
    return h("div", { class: `proj-tile ${entry.saved ? "saved" : ""}` },
      h("button", { class: "proj-tile-btn", title: `${entry.name} — ${entry.root_path}`, "aria-expanded": "false", onclick: flip },
        owners.size ? h("span", { class: "proj-tile-dot", title: `${owners.size} may use it` }, String(owners.size)) : entry.saved ? h("span", { class: "proj-tile-dot", title: "Open project" }, "●") : null,
        folder(), h("span", { class: "proj-tile-name" }, entry.name)));
  }
  const own = (kind, ownerId, label) => h("label", { class: "check-chip" },
    h("input", { type: "checkbox", checked: owners.has(`${kind}:${ownerId}`), onchange: (e) => {
      const assigned = e.target.checked;
      attempt(async () => {
        const pid = project?.project_id || (await save(entry.name, entry.root_path)).project_id;
        await post(`/rpc/v1/projects/${id(pid)}/owners`, { owner: { kind, id: ownerId }, assigned });
      }, { failed: "Not changed" }).then(() => load("projects"));
    } }), label);
  const task = h("input", { class: "filter-input grow", placeholder: "Quick task…", "aria-label": `New task in ${entry.name}` });
  return h("div", { class: `proj-tile expanded ${entry.saved ? "saved" : ""}` },
    h("button", { class: "proj-row-head", title: entry.name, "aria-expanded": "true", onclick: flip }, h("span", { class: "proj-row-name" }, `▾ ${entry.name}`), h("span", { class: `pill ${entry.saved ? "pill-ok" : "pill-muted"}` }, entry.saved ? "open" : "folder")),
    h("div", { class: "proj-row-body" },
      h("div", { class: "mono path proj-path", title: entry.root_path }, entry.root_path),
      h("div", { class: "checks-grid proj-owners-scroll" }, state.bots.map((b) => own("bot", b.bot_id, `@${b.bot_id}`)), state.teams.map((t) => own("team", t.team_id, `#${t.name}`))),
      project
        ? h("form", { class: "proj-foot", onsubmit: async (e) => {
          e.preventDefault();
          const title = task.value.trim();
          if (title && await attempt(() => post(`/rpc/v1/projects/${id(project.project_id)}/tasks`, { title, assigned_bot: state.activeBot || null }), { button: e.submitter, failed: "Task not added", done: "Task added." })) task.value = "";
        } }, task, h("button", { class: "btn btn-sm", type: "submit" }, "+ Task"))
        : h("div", { class: "proj-foot" }, h("span", { class: "mono" }, "Not open yet"), h("button", { class: "btn btn-sm btn-accent", onclick: (e) => attempt(() => save(entry.name, entry.root_path), { button: e.currentTarget, failed: "Could not open it" }).then(() => load("projects")) }, "Open"))));
}

function draw() {
  if (!box) return;
  if (place) {
    place.placeholder = `Filter ${state.projectsDir || "projects"}…`;
    place.title = state.projectsDir || "";
  }
  const q = query.trim().toLowerCase();
  const shown = state.projectEntries.filter((e) => !q || `${e.name} ${e.root_path}`.toLowerCase().includes(q));
  if (!shown.length) return fill(box, h("div", { class: "mono wide" }, q ? `No projects match "${query}".` : `No folders found in ${state.projectsDir}.`));
  const people = JSON.stringify([state.bots.map((b) => b.bot_id), state.teams.map((t) => t.name)]);
  reconcile(box, shown, (e) => e.root_path, (e) => JSON.stringify([e, open.has(e.root_path) && people]), tile);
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
  const d = openDialog({ title: "Open project", body: [form] });
}

export const projectsWidget = {
  id: "projects", icon: "📁",
  title: () => "Projects",
  badge: () => String(state.projectEntries.length),
  mount(body) {
    place = h("input", { class: "filter-input", type: "search", placeholder: "Filter projects…", "aria-label": "Filter projects", oninput: (e) => { query = e.target.value; draw(); } });
    box = h("div", { class: "sidebar-scroll-list projects-list projects-grid" });
    fill(body, place, box);
    watch(["projectEntries", "projectsDir", "bots", "teams"], draw);
    on("project.saved", () => load("projects"));
    draw();
  },
};
