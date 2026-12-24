const DEFAULT_BOTS = ["codemonkey", "palette", "gamewright", "moxie"];
const DEFAULT_TEAMS = ["studio", "headquarters"];

const state = {
  layout: { order: ["left_sidebar", "chat", "artifact_stage"], widths: [0.26, 0.39, 0.35] },
  collapsedFences: new Set(),
  projects: [],
  gpus: { devices: [], leases: [] },
  bricks: [],
  inbox: [],
  audit: [],
  drive: { hud: { active: false, halted: false, intent: "" }, blocked_apps: [], environment: null },
  activeBot: "codemonkey",
  stageTab: "simulator",
  stageConsole: ["[stage] Sandboxed Artifact & Simulator Stage ready (opaque origin)."],
  messages: [
    {
      who: "Catbot V2",
      role: "bot",
      text: "Foundation online. Try swapping or drag-resizing any panel, saving a native Project with checkbox bot/team owners, or launching the live playable Canvas game in the Artifact Stage."
    }
  ],
  inlineGameMounted: false,
  dragPanelRole: null,
};

// Playable HTML5 Canvas mini-game running inside sandbox="allow-scripts" (zero host RPC access).
const PLAYABLE_GAME_SRCDOC = `<!DOCTYPE html>
<html><head><meta charset="utf-8"><style>
  html,body{margin:0;height:100%;background:#060a14;color:#e2e8f0;font-family:system-ui,sans-serif;overflow:hidden;display:flex;flex-direction:column;align-items:center;justify-content:center}
  canvas{border:1px solid rgba(45,212,191,.45);border-radius:8px;background:#090f1f;max-width:96%;max-height:82%}
  .hud{font-size:12px;margin-bottom:6px;display:flex;gap:14px;color:#94a3b8}
  b{color:#2dd4bf}
</style></head><body>
<div class="hud"><span>Catbot Neon Dodger (Live Sandbox)</span><span>Score: <b id="sc">0</b></span><span>Arrow / WASD / Mouse</span></div>
<canvas id="c" width="440" height="270"></canvas>
<script>
const c=document.getElementById('c'),x=c.getContext('2d'),sc=document.getElementById('sc');
let px=220,py=235,score=0,alive=true,keys={},obs=[];
function post(level,msg){parent.postMessage({catbotStageConsole:true,level,msg},'*');}
post('log','Neon Dodger booted inside sandboxed stage (origin=' + location.origin + ')');
window.addEventListener('keydown',e=>{keys[e.key]=true;if(!alive&&e.key===' '){reset();}});
window.addEventListener('keyup',e=>keys[e.key]=false);
c.addEventListener('mousemove',e=>{const r=c.getBoundingClientRect();px=(e.clientX-r.left)*(c.width/r.width);});
c.addEventListener('click',()=>{if(!alive)reset();});
function reset(){px=220;score=0;alive=true;obs=[];post('log','Game restarted');}
let t=0;
function loop(){
  x.fillStyle='#090f1f';x.fillRect(0,0,c.width,c.height);
  if(alive){
    if(keys.ArrowLeft||keys.a)px-=4.5;
    if(keys.ArrowRight||keys.d)px+=4.5;
    px=Math.max(16,Math.min(c.width-16,px));
    if(++t%22===0)obs.push({x:Math.random()*(c.width-24)+12,y:-12,s:2.1+Math.min(4,score/220)});
    score++;sc.textContent=score;
    for(const o of obs){
      o.y+=o.s;
      x.fillStyle='#f43f5e';x.beginPath();x.arc(o.x,o.y,8,0,Math.PI*2);x.fill();
      if(Math.hypot(o.x-px,o.y-py)<18){alive=false;post('warn','Collision at score '+score);}
    }
    obs=obs.filter(o=>o.y<c.height+20);
  }
  x.fillStyle='#2dd4bf';x.beginPath();x.arc(px,py,11,0,Math.PI*2);x.fill();
  if(!alive){
    x.fillStyle='rgba(6,10,20,0.72)';x.fillRect(0,0,c.width,c.height);
    x.fillStyle='#f8fafc';x.font='bold 18px system-ui';x.textAlign='center';
    x.fillText('Game Over — Score '+score,c.width/2,c.height/2-6);
    x.font='12px system-ui';x.fillStyle='#2dd4bf';
    x.fillText('Click canvas or press Space to restart',c.width/2,c.height/2+18);
  }
  requestAnimationFrame(loop);
}
loop();
</script></body></html>`;

async function api(path, opts = {}) {
  const res = await fetch(path, {
    headers: { "Content-Type": "application/json" },
    ...opts,
  });
  if (!res.ok) throw new Error(await res.text());
  return res.json();
}

async function persistLayout() {
  try {
    await api("/rpc/v1/layout", { method: "PUT", body: JSON.stringify(state.layout) });
  } catch (e) {
    logStage("err", "Failed to save layout: " + e.message);
  }
}

function logStage(level, msg) {
  state.stageConsole.push(`[${level}] ${msg}`);
  if (state.stageConsole.length > 60) state.stageConsole.shift();
  const box = document.getElementById("stage-console-box");
  if (box) {
    box.innerHTML = state.stageConsole
      .map((l) => `<div class="console-line ${l.startsWith("[err]") ? "err" : ""}">${escapeHtml(l)}</div>`)
      .join("");
    box.scrollTop = box.scrollHeight;
  }
}

function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function swapSlots(a, b) {
  const o = state.layout.order;
  [o[a], o[b]] = [o[b], o[a]];
  renderWorkspace();
  persistLayout();
}

function swapRoles(r1, r2) {
  const i = state.layout.order.indexOf(r1);
  const j = state.layout.order.indexOf(r2);
  if (i >= 0 && j >= 0 && i !== j) swapSlots(i, j);
}

function renderFence(id, title, badge, innerHtml) {
  const collapsed = state.collapsedFences.has(id) ? "collapsed" : "";
  return `
    <section class="fence ${collapsed}" data-fence="${id}">
      <div class="fence-header" data-toggle-fence="${id}">
        <span class="fence-title">${collapsed ? "▸" : "▾"} ${title}</span>
        <span class="pill pill-muted">${badge}</span>
      </div>
      <div class="fence-content">${innerHtml}</div>
    </section>
  `;
}

function renderLeftPanelBody() {
  // Fence 1: Native Projects with checkbox bot/team ownership & tasks
  const projHtml = state.projects.length
    ? state.projects
        .map((p) => {
          const ownerSet = new Set(p.owners.map((o) => `${o.kind}:${o.id}`));
          const checks = [
            ...DEFAULT_BOTS.map((b) => ({ kind: "bot", id: b, label: `@${b}` })),
            ...DEFAULT_TEAMS.map((t) => ({ kind: "team", id: t, label: `#${t}` })),
          ]
            .map((o) => {
              const checked = ownerSet.has(`${o.kind}:${o.id}`) ? "checked" : "";
              return `<label class="check-chip"><input type="checkbox" data-owner-proj="${p.project_id}" data-owner-kind="${o.kind}" data-owner-id="${o.id}" ${checked} />${o.label}</label>`;
            })
            .join("");
          return `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(p.name)}</strong>
                <span class="pill pill-ok">${escapeHtml(p.doc_standard.standard_name)}</span>
              </div>
              <div class="mono">${escapeHtml(p.root_path)}</div>
              <div class="checks-grid">${checks}</div>
              <div class="card-row">
                <input class="btn-sm" style="flex:1;background:rgba(15,23,42,.9);color:var(--text);border:1px solid var(--border);border-radius:6px" placeholder="Quick task inside project..." data-task-input="${p.project_id}" />
                <button class="btn btn-sm" data-add-task="${p.project_id}">+ Task</button>
              </div>
            </div>`;
        })
        .join("")
    : `<div class="mono">No native projects saved yet. Click "+ Save / Open Project" above.</div>`;

  // Fence 2: Dual-GPU VRAM Deck
  const gpuHtml = state.gpus.devices.length
    ? state.gpus.devices
        .map((d) => {
          const used = state.gpus.leases
            .filter((l) => l.gpu_id === d.id)
            .reduce((acc, l) => acc + l.vram_mb, 0);
          const pct = Math.min(100, Math.round((used / Math.max(1, d.total_vram_mb)) * 100));
          const alloc = Math.max(0, d.total_vram_mb - d.reserved_headroom_mb);
          return `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(d.name)}</strong>
                <span class="mono">${d.id}</span>
              </div>
              <div class="card-row mono">
                <span>${used} / ${alloc} MiB allocatable</span>
                <span>${d.total_vram_mb} MiB total</span>
              </div>
              <div class="vram-bar"><div class="vram-fill" style="width:${Math.max(4, pct)}%"></div></div>
            </div>`;
        })
        .join("")
    : `<div class="mono">No GPUs detected.</div>`;

  // Fence 3: Unified Team Inbox & Active Bricks
  const inboxHtml = state.inbox.length
    ? state.inbox
        .slice(0, 6)
        .map(
          (i) => `
          <div class="card">
            <div class="card-row">
              <span>${escapeHtml(i.title)}</span>
              <span class="pill pill-muted">${escapeHtml(i.status)}</span>
            </div>
            ${
              i.status === "running"
                ? `<button class="btn btn-sm btn-danger" data-stop-branch="${i.ref_id}">Stop Branch</button>`
                : ""
            }
          </div>`
        )
        .join("")
    : `<div class="mono">No active team hand-offs. Use "Delegate" in Chat to test typed envelopes.</div>`;

  const hud = state.drive.hud || { active: false, halted: false, intent: "" };
  const env = state.drive.environment;
  const envLine = env
    ? `${env.os} · ${env.session_type} · ${env.desktop} · pipewire=${env.has_pipewire} · podman=${env.has_podman}`
    : "probing desktop...";
  const driveHtml = `
    <div class="card">
      <div class="card-row">
        <strong>${hud.active ? "Driving Active" : hud.halted ? "Halted (Kill Switch)" : "Standby (Safe)"}</strong>
        <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${hud.active ? "HUD ON" : "OFF"}</span>
      </div>
      <div class="mono">${escapeHtml(envLine)}</div>
      ${hud.intent ? `<div class="mono">Intent: ${escapeHtml(hud.intent)}</div>` : ""}
      <div class="card-row">
        <button class="btn btn-sm btn-accent" id="btn-drive-start">▶ Start Virtual Drive</button>
        <button class="btn btn-sm btn-danger" id="btn-drive-halt">■ Kill Switch (Esc×2)</button>
      </div>
      ${
        hud.active
          ? `<div class="card-row">
               <input id="drive-steer-input" class="btn-sm" style="flex:1;background:rgba(15,23,42,.9);color:var(--text);border:1px solid var(--border);border-radius:6px" placeholder="Steer mid-flight..." />
               <button class="btn btn-sm" id="btn-drive-steer">Steer</button>
             </div>`
          : ""
      }
      <div class="mono">Blocked apps (${(state.drive.blocked_apps || []).length}): ${escapeHtml((state.drive.blocked_apps || []).slice(0, 6).join(", "))}</div>
    </div>`;

  return [
    renderFence("projects", "Native Projects", `${state.projects.length}`, projHtml),
    renderFence("gpus", "Dual-GPU VRAM Deck", `${state.gpus.devices.length} GPUs`, gpuHtml),
    renderFence("skydive", "Local Skydive (Drive)", hud.active ? "ACTIVE" : "SAFE", driveHtml),
    renderFence("inbox", "Team Inbox & Branches", `${state.inbox.length}`, inboxHtml),
  ].join("");
}

function renderChatPanelBody() {
  const msgs = state.messages
    .map(
      (m) => `
      <div class="msg ${m.role === "user" ? "msg-user" : "msg-bot"}">
        <div class="msg-meta"><strong>${escapeHtml(m.who)}</strong></div>
        <div>${escapeHtml(m.text)}</div>
        ${
          m.inlineSim
            ? `<div style="margin-top:8px">
                 <iframe class="sim-frame" style="height:210px;min-height:210px" sandbox="allow-scripts" srcdoc="${PLAYABLE_GAME_SRCDOC.replace(/"/g, "&quot;")}"></iframe>
                 <div style="margin-top:4px;display:flex;justify-content:flex-end">
                   <button class="btn btn-sm btn-accent" data-popout-sim="1">↗ Pop Out to Stage Panel</button>
                 </div>
               </div>`
            : ""
        }
      </div>`
    )
    .join("");

  const botOpts = DEFAULT_BOTS.map(
    (b) => `<option value="${b}" ${b === state.activeBot ? "selected" : ""}>@${b}</option>`
  ).join("");

  return `
    <div class="card-row">
      <div style="display:flex;gap:6px;align-items:center">
        <span class="pill pill-ok">Active Bot</span>
        <select id="bot-select" class="btn btn-sm">${botOpts}</select>
      </div>
      <div style="display:flex;gap:5px">
        <button class="btn btn-sm btn-accent" id="btn-launch-game">▶ Run Game in Stage</button>
        <button class="btn btn-sm" id="btn-inline-card">◫ Inline Chat Card</button>
      </div>
    </div>
    <div id="chat-stream" class="chat-stream">${msgs}</div>
    <form id="chat-form" class="composer">
      <div class="composer-row">
        <input id="chat-input" type="text" placeholder="Message @${state.activeBot}, or type /delegate <goal>..." />
        <button type="submit" class="btn btn-accent">Send</button>
      </div>
    </form>
  `;
}

function renderStagePanelBody() {
  const tabs = `
    <div class="stage-tabs">
      <button class="btn btn-sm ${state.stageTab === "simulator" ? "active" : ""}" data-stage-tab="simulator">Live Simulator / Game</button>
      <button class="btn btn-sm ${state.stageTab === "bricks" ? "active" : ""}" data-stage-tab="bricks">Foundation Bricks (${state.bricks.length})</button>
      <button class="btn btn-sm ${state.stageTab === "audit" ? "active" : ""}" data-stage-tab="audit">Audit Log</button>
      <button class="btn btn-sm" id="btn-focus-stage" title="Swap Artifact Stage into the Center slot">⇄ Focus Center</button>
    </div>`;

  if (state.stageTab === "simulator") {
    return `
      ${tabs}
      <iframe id="stage-iframe" class="sim-frame" sandbox="allow-scripts" srcdoc="${PLAYABLE_GAME_SRCDOC.replace(/"/g, "&quot;")}"></iframe>
      <div class="card-row">
        <span class="mono">sandbox="allow-scripts" (isolated from 127.0.0.1:8788 RPC)</span>
        <button class="btn btn-sm" id="btn-reload-sim">↻ Restart Build</button>
      </div>
      <div id="stage-console-box" class="console-box">
        ${state.stageConsole.map((l) => `<div class="console-line">${escapeHtml(l)}</div>`).join("")}
      </div>`;
  }

  if (state.stageTab === "bricks") {
    const rows = state.bricks
      .map(
        (b) => `
        <div class="card">
          <div class="card-row"><strong>${escapeHtml(b.id)}</strong><span class="pill pill-ok">${escapeHtml(b.state)}</span></div>
          <div class="mono">provides: ${escapeHtml(b.provides.join(", "))}</div>
          <div class="mono">requires: ${escapeHtml(b.requires.join(", ") || "none")}</div>
        </div>`
      )
      .join("");
    return `${tabs}<div style="display:flex;flex-direction:column;gap:7px">${rows}</div>`;
  }

  const auditRows = state.audit.length
    ? state.audit
        .map(
          (a) => `
          <div class="card">
            <div class="card-row"><strong>${escapeHtml(a.bot_id)} · ${escapeHtml(a.action_kind)}</strong><span class="pill pill-muted">${escapeHtml(a.decision)}</span></div>
            <div class="mono">${escapeHtml(a.summary)}</div>
          </div>`
        )
        .join("")
    : `<div class="mono">Append-only audit log has 0 entries yet.</div>`;
  return `${tabs}<div style="display:flex;flex-direction:column;gap:7px">${auditRows}</div>`;
}

const PANEL_META = {
  left_sidebar: { title: "Fences Workspace", icon: "⊞", render: renderLeftPanelBody },
  chat: { title: "Team Chat Stream", icon: "◈", render: renderChatPanelBody },
  artifact_stage: { title: "Artifact & Simulator Stage", icon: "◧", render: renderStagePanelBody },
};

function renderWorkspace() {
  const grid = document.getElementById("workspace-grid");
  const { order, widths } = state.layout;
  let html = "";

  order.forEach((role, idx) => {
    const meta = PANEL_META[role];
    const pct = (widths[idx] * 100).toFixed(2);
    html += `
      <section class="panel" data-panel-role="${role}" data-slot="${idx}" style="flex: 0 0 calc(${pct}% - 6px)">
        <div class="panel-head" draggable="true" data-drag-role="${role}" title="Drag header onto another panel to swap positions">
          <span class="panel-title"><span>${meta.icon}</span> ${meta.title}</span>
          <span class="mono">slot ${idx + 1} · drag to swap</span>
        </div>
        <div class="panel-body">${meta.render()}</div>
      </section>
    `;
    if (idx < 2) {
      html += `<div class="resizer" data-resize-left="${idx}" title="Drag to resize panels"></div>`;
    }
  });

  grid.innerHTML = html;
  bindWorkspaceEvents();
}

function bindWorkspaceEvents() {
  // Drag-to-swap panel headers
  document.querySelectorAll("[data-drag-role]").forEach((head) => {
    head.addEventListener("dragstart", () => {
      state.dragPanelRole = head.dataset.dragRole;
    });
  });
  document.querySelectorAll(".panel").forEach((panel) => {
    panel.addEventListener("dragover", (e) => {
      e.preventDefault();
      panel.classList.add("drag-over");
    });
    panel.addEventListener("dragleave", () => panel.classList.remove("drag-over"));
    panel.addEventListener("drop", (e) => {
      e.preventDefault();
      panel.classList.remove("drag-over");
      const target = panel.dataset.panelRole;
      if (state.dragPanelRole && target && state.dragPanelRole !== target) {
        swapRoles(state.dragPanelRole, target);
      }
      state.dragPanelRole = null;
    });
  });

  // Drag-to-resize split handles
  document.querySelectorAll(".resizer").forEach((bar) => {
    bar.addEventListener("mousedown", (ev) => {
      ev.preventDefault();
      const leftIdx = Number(bar.dataset.resizeLeft);
      const rightIdx = leftIdx + 1;
      const startX = ev.clientX;
      const totalW = document.getElementById("workspace-grid").clientWidth || 1200;
      const startWidths = [...state.layout.widths];
      bar.classList.add("active");

      const onMove = (m) => {
        const dx = (m.clientX - startX) / totalW;
        let wL = startWidths[leftIdx] + dx;
        let wR = startWidths[rightIdx] - dx;
        if (wL < 0.14) { wR -= 0.14 - wL; wL = 0.14; }
        if (wR < 0.14) { wL -= 0.14 - wR; wR = 0.14; }
        state.layout.widths[leftIdx] = wL;
        state.layout.widths[rightIdx] = wR;
        document.querySelectorAll(".panel").forEach((p, i) => {
          p.style.flex = `0 0 calc(${(state.layout.widths[i] * 100).toFixed(2)}% - 6px)`;
        });
      };
      const onUp = () => {
        bar.classList.remove("active");
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", onUp);
        persistLayout();
      };
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    });
  });

  // Collapsible Stardock Fences headers
  document.querySelectorAll("[data-toggle-fence]").forEach((el) => {
    el.addEventListener("click", () => {
      const id = el.dataset.toggleFence;
      if (state.collapsedFences.has(id)) state.collapsedFences.delete(id);
      else state.collapsedFences.add(id);
      renderWorkspace();
    });
  });

  // Checkbox multi-bot / multi-team project ownership toggles
  document.querySelectorAll("[data-owner-proj]").forEach((cb) => {
    cb.addEventListener("change", async () => {
      const pid = cb.dataset.ownerProj;
      const owner = { kind: cb.dataset.ownerKind, id: cb.dataset.ownerId };
      try {
        await api(`/rpc/v1/projects/${pid}/owners`, {
          method: "POST",
          body: JSON.stringify({ owner, assigned: cb.checked }),
        });
        await refreshAll();
      } catch (e) {
        logStage("err", e.message);
      }
    });
  });

  // In-project quick task creation
  document.querySelectorAll("[data-add-task]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const pid = btn.dataset.addTask;
      const input = document.querySelector(`[data-task-input="${pid}"]`);
      if (!input || !input.value.trim()) return;
      try {
        await api(`/rpc/v1/projects/${pid}/tasks`, {
          method: "POST",
          body: JSON.stringify({ title: input.value.trim(), assigned_bot: state.activeBot }),
        });
        state.messages.push({
          who: "Project Hub",
          role: "bot",
          text: `Assigned task "${input.value.trim()}" to @${state.activeBot}.`,
        });
        input.value = "";
        renderWorkspace();
      } catch (e) {
        logStage("err", e.message);
      }
    });
  });

  // Stop team hand-off branch
  document.querySelectorAll("[data-stop-branch]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      await api(`/rpc/v1/team/branches/${btn.dataset.stopBranch}/stop`, { method: "POST" });
      await refreshAll();
    });
  });

  // Local Skydive controls
  const driveStart = document.getElementById("btn-drive-start");
  if (driveStart) {
    driveStart.addEventListener("click", async () => {
      await api("/rpc/v1/drive/start", {
        method: "POST",
        body: JSON.stringify({
          bot_id: state.activeBot,
          target: "virtual_desktop",
          scope: { kind: "virtual_sandbox", container_name: "catbot-sandbox" },
          intent: "Interactive Local Skydive preview",
        }),
      });
      await refreshAll();
    });
  }
  const driveHalt = document.getElementById("btn-drive-halt");
  if (driveHalt) {
    driveHalt.addEventListener("click", async () => {
      await api("/rpc/v1/drive/halt", {
        method: "POST",
        body: JSON.stringify({ reason: "UI Kill Switch" }),
      });
      await refreshAll();
    });
  }
  const driveSteer = document.getElementById("btn-drive-steer");
  if (driveSteer) {
    driveSteer.addEventListener("click", async () => {
      const inp = document.getElementById("drive-steer-input");
      if (!inp || !inp.value.trim()) return;
      await api("/rpc/v1/drive/steer", {
        method: "POST",
        body: JSON.stringify({ text: inp.value.trim(), source: "ui-steer" }),
      });
      inp.value = "";
      await refreshAll();
    });
  }

  // Stage tabs & focus
  document.querySelectorAll("[data-stage-tab]").forEach((b) => {
    b.addEventListener("click", () => {
      state.stageTab = b.dataset.stageTab;
      renderWorkspace();
    });
  });
  const focusBtn = document.getElementById("btn-focus-stage");
  if (focusBtn) focusBtn.addEventListener("click", () => swapRoles("chat", "artifact_stage"));
  const reloadSim = document.getElementById("btn-reload-sim");
  if (reloadSim) reloadSim.addEventListener("click", () => renderWorkspace());

  // Chat controls
  const botSel = document.getElementById("bot-select");
  if (botSel) botSel.addEventListener("change", () => { state.activeBot = botSel.value; renderWorkspace(); });

  const launchGame = document.getElementById("btn-launch-game");
  if (launchGame) {
    launchGame.addEventListener("click", () => {
      state.stageTab = "simulator";
      logStage("log", "Mounted live HTML5 Canvas build in Artifact Stage.");
      renderWorkspace();
    });
  }

  const inlineCard = document.getElementById("btn-inline-card");
  if (inlineCard) {
    inlineCard.addEventListener("click", () => {
      state.messages.push({
        who: `@${state.activeBot}`,
        role: "bot",
        text: "Mounted compact interactive build directly inside the chat timeline (stage.embed/v1 ChatInlineCard):",
        inlineSim: true,
      });
      renderWorkspace();
    });
  }

  document.querySelectorAll("[data-popout-sim]").forEach((b) => {
    b.addEventListener("click", () => {
      state.stageTab = "simulator";
      swapRoles("chat", "artifact_stage");
    });
  });

  const chatForm = document.getElementById("chat-form");
  if (chatForm) {
    chatForm.addEventListener("submit", async (e) => {
      e.preventDefault();
      const input = document.getElementById("chat-input");
      const text = input.value.trim();
      if (!text) return;
      state.messages.push({ who: "You", role: "user", text });
      input.value = "";

      if (text.startsWith("/delegate ")) {
        const goal = text.slice("/delegate ".length).trim();
        const target = state.activeBot === "codemonkey" ? "palette" : "codemonkey";
        try {
          await api("/rpc/v1/team/dispatch", {
            method: "POST",
            body: JSON.stringify({
              kind: "delegate",
              task_id: crypto.randomUUID(),
              from_bot: state.activeBot,
              to_bot: target,
              goal,
              context_slice: { source: "ui-shell" },
              max_steps: 4,
            }),
          });
          state.messages.push({
            who: "Team Bus",
            role: "bot",
            text: `Dispatched typed Delegate envelope: @${state.activeBot} → @${target} ("${goal}"). Check Team Inbox.`,
          });
          await refreshAll();
          return;
        } catch (err) {
          state.messages.push({ who: "Team Bus", role: "bot", text: `Error: ${err.message}` });
        }
      } else {
        state.messages.push({
          who: `@${state.activeBot}`,
          role: "bot",
          text: `Received "${text}". Register a local llama-server/Ollama slot at /rpc/v1/infer/slots or use "/delegate <goal>" to test live team envelopes.`,
        });
      }
      renderWorkspace();
    });
  }
}

async function refreshAll() {
  try {
    const [health, bricks, gpus, projects, inbox, audit, layoutRes, driveRes] = await Promise.all([
      api("/api/health"),
      api("/api/bricks"),
      api("/rpc/v1/gpus"),
      api("/rpc/v1/projects"),
      api("/rpc/v1/team/inbox"),
      api("/rpc/v1/audit"),
      api("/rpc/v1/layout"),
      api("/rpc/v1/drive/status"),
    ]);
    document.getElementById("health-pill").textContent = `v${health.version} · ${health.bricks} bricks · ${health.sqlRevisions} SQL blocks`;
    document.getElementById("health-pill").className = "pill pill-ok";
    state.bricks = bricks.bricks || [];
    state.gpus = gpus;
    state.projects = projects.projects || [];
    state.inbox = inbox.items || [];
    state.audit = audit.entries || [];
    state.drive = driveRes || state.drive;
    document.body.classList.toggle("drive-active", Boolean(state.drive.hud && state.drive.hud.active));
    if (layoutRes.layout && Array.isArray(layoutRes.layout.order)) {
      state.layout = layoutRes.layout;
    }
    renderWorkspace();
  } catch (e) {
    logStage("err", "Refresh failed: " + e.message);
  }
}

// Listen for sandboxed simulator console messages
window.addEventListener("message", (ev) => {
  if (ev.data && ev.data.catbotStageConsole) {
    logStage(ev.data.level || "log", ev.data.msg || "");
  }
});

// Double-Esc emergency Kill Switch shortcut in UI
let lastEscMs = 0;
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    const now = Date.now();
    if (now - lastEscMs < 450) {
      api("/rpc/v1/drive/halt", { method: "POST", body: JSON.stringify({ reason: "Double-Esc Kill Switch" }) })
        .then(() => refreshAll())
        .catch(() => {});
    }
    lastEscMs = now;
  }
});

// Topbar buttons & Project Modal
document.getElementById("btn-swap-lc").addEventListener("click", () => swapSlots(0, 1));
document.getElementById("btn-swap-cr").addEventListener("click", () => swapSlots(1, 2));
document.getElementById("btn-swap-lr").addEventListener("click", () => swapSlots(0, 2));
document.getElementById("btn-reset-layout").addEventListener("click", () => {
  state.layout = { order: ["left_sidebar", "chat", "artifact_stage"], widths: [0.26, 0.39, 0.35] };
  renderWorkspace();
  persistLayout();
});

const modal = document.getElementById("project-modal");
document.getElementById("btn-new-project").addEventListener("click", () => modal.classList.remove("hidden"));
document.getElementById("btn-close-modal").addEventListener("click", () => modal.classList.add("hidden"));
document.getElementById("btn-cancel-modal").addEventListener("click", () => modal.classList.add("hidden"));
document.getElementById("project-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const name = document.getElementById("proj-name").value.trim();
  const root_path = document.getElementById("proj-path").value.trim();
  const standard_name = document.getElementById("proj-std").value.trim() || "VaultCodex-STE";
  try {
    await api("/rpc/v1/projects", {
      method: "POST",
      body: JSON.stringify({
        name,
        root_path,
        doc_standard: {
          standard_name,
          spec_rel_path: "docs/SPEC.md",
          index_rel_path: "docs/INDEX.md",
          enforce_ste: true,
        },
      }),
    });
    modal.classList.add("hidden");
    e.target.reset();
    await refreshAll();
  } catch (err) {
    alert("Could not save project: " + err.message);
  }
});

// Connect live SSE event stream
const sse = new EventSource("/stream/v1/events");
sse.onopen = () => {
  const el = document.getElementById("sse-pill");
  el.textContent = "SSE live";
  el.className = "pill pill-ok";
};
sse.addEventListener("project.saved", () => refreshAll());
sse.addEventListener("drive.hud", () => refreshAll());

refreshAll();
