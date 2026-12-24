const DEFAULT_TEAMS = ["studio", "headquarters"];

const state = {
  layout: { order: ["left_sidebar", "chat", "artifact_stage"], widths: [0.26, 0.39, 0.35] },
  // Collapse Team Inbox by default when empty; Bots, Projects, and Dual-GPU stay expanded.
  collapsedFences: new Set(["inbox"]),
  inboxUserToggled: false,
  openPopover: null, // "skydive" | "models" | "remote" | null
  botFilter: "",
  projectFilter: "",
  expandedProjects: new Set(),
  projectsDir: "~/Projects",
  projectEntries: [],
  projects: [],
  devices: [],
  lastPairingCode: null,
  pages: [],
  mcpServers: [],
  voiceStatus: null,
  autoSpeak: false,
  speaking: false,
  driveTargets: null,
  driveFrame: null,
  channels: [],
  activeChannelId: null,
  channelMessages: [],
  triggers: [],
  jobs: [],
  cloudSlots: [],
  deviceKey: localStorage.getItem("catbot_v2_device_key") || "",
  gpus: { devices: [], leases: [] },
  slots: [],
  bots: [],
  activeBot: "codemonkey",
  activeSlot: "",
  activeThreadId: null,
  threads: [],
  messages: [],
  pendingApproval: null,
  sendingChat: false,
  producingStudio: false,
  studioHealth: { online: false },
  studioResult: null,
  assets: [],
  bricks: [],
  inbox: [],
  audit: [],
  drive: { hud: { active: false, halted: false, intent: "" }, blocked_apps: [], environment: null },
  stageTab: "studio",
  stageConsole: ["[stage] Sandboxed Artifact & Simulator Stage ready (opaque origin)."],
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
  const headers = { "Content-Type": "application/json", ...(opts.headers || {}) };
  if (state.deviceKey) {
    headers["Authorization"] = `Bearer ${state.deviceKey}`;
  }
  const res = await fetch(path, {
    ...opts,
    headers,
  });
  if (res.status === 401 && !path.endsWith("/devices/pair")) {
    const code = prompt("Catbot V2 Remote Door requires pairing. Enter your 8-character pairing code from home PC:");
    if (code && code.trim()) {
      const name = prompt("Name this device (e.g. Work PC or Phone):", "Remote Browser") || "Remote Browser";
      const pairRes = await fetch("/rpc/v1/devices/pair", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ code: code.trim(), name }),
      });
      if (!pairRes.ok) throw new Error(await pairRes.text());
      const paired = await pairRes.json();
      state.deviceKey = paired.key;
      localStorage.setItem("catbot_v2_device_key", paired.key);
      return api(path, opts);
    }
  }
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

function renderBotsListHtml() {
  const q = state.botFilter.trim().toLowerCase();
  const bots = state.bots.length
    ? state.bots
    : [{ bot_id: "codemonkey", name: "Codemonkey", title: "Systems & Rust Engineer", color: "#2dd4bf" }];
  const filtered = q
    ? bots.filter((b) =>
        (b.name || "").toLowerCase().includes(q) ||
        (b.bot_id || "").toLowerCase().includes(q) ||
        (b.title || "").toLowerCase().includes(q)
      )
    : bots;
  if (!filtered.length) {
    return `<div class="mono">No bots match "${escapeHtml(state.botFilter)}".</div>`;
  }
  return filtered
    .map((b) => {
      const color = b.color && b.color.startsWith("#") ? b.color : "#2dd4bf";
      const active = b.bot_id === state.activeBot ? "active" : "";
      const role = b.title || `@${b.bot_id}`;
      return `
        <button type="button" class="bot-row ${active}" data-select-bot="${escapeHtml(b.bot_id)}">
          <span class="bot-dot" style="background:${escapeHtml(color)};color:${escapeHtml(color)}"></span>
          <span class="bot-info">
            <span class="bot-name">${escapeHtml(b.name || b.bot_id)}</span>
            <span class="bot-role">${escapeHtml(role)}</span>
          </span>
          <span class="mono">@${escapeHtml(b.bot_id)}</span>
        </button>`;
    })
    .join("");
}

function renderProjectsListHtml() {
  const q = state.projectFilter.trim().toLowerCase();
  const botIds = state.bots.length
    ? state.bots.slice(0, 8).map((b) => b.bot_id)
    : ["codemonkey", "palette", "gamewright", "moxie"];
  const filtered = q
    ? state.projectEntries.filter((e) =>
        (e.name || "").toLowerCase().includes(q) ||
        (e.root_path || "").toLowerCase().includes(q)
      )
    : state.projectEntries;

  if (!filtered.length) {
    return `<div class="mono">${q ? `No projects match "${escapeHtml(state.projectFilter)}".` : `No folders found in ${escapeHtml(state.projectsDir)}.`}</div>`;
  }

  return filtered
    .map((entry) => {
      const expanded = state.expandedProjects.has(entry.root_path);
      const proj = entry.project;
      const ownerSet = new Set(proj ? proj.owners.map((o) => `${o.kind}:${o.id}`) : []);
      const statusPill = entry.saved
        ? `<span class="pill pill-ok">open</span>`
        : `<span class="pill pill-muted">folder</span>`;

      let bodyHtml = "";
      if (expanded) {
        const checks = [
          ...botIds.map((b) => ({ kind: "bot", id: b, label: `@${b}` })),
          ...DEFAULT_TEAMS.map((t) => ({ kind: "team", id: t, label: `#${t}` })),
        ]
          .map((o) => {
            const checked = ownerSet.has(`${o.kind}:${o.id}`) ? "checked" : "";
            const pidAttr = proj ? proj.project_id : "";
            return `<label class="check-chip"><input type="checkbox" data-owner-proj="${escapeHtml(pidAttr)}" data-owner-path="${escapeHtml(entry.root_path)}" data-owner-name="${escapeHtml(entry.name)}" data-owner-kind="${o.kind}" data-owner-id="${escapeHtml(o.id)}" ${checked} />${escapeHtml(o.label)}</label>`;
          })
          .join("");

        const actionRow = proj
          ? `<div class="card-row">
               <input class="btn-sm filter-input" style="flex:1" placeholder="Quick task inside project..." data-task-input="${escapeHtml(proj.project_id)}" />
               <button type="button" class="btn btn-sm" data-add-task="${escapeHtml(proj.project_id)}">+ Task</button>
             </div>`
          : `<div class="card-row">
               <span class="mono">Not registered yet (toggle any owner or open).</span>
               <button type="button" class="btn btn-sm btn-accent" data-open-folder-path="${escapeHtml(entry.root_path)}" data-open-folder-name="${escapeHtml(entry.name)}">Open</button>
             </div>`;

        bodyHtml = `
          <div class="proj-row-body">
            <div class="mono" style="word-break:break-all">${escapeHtml(entry.root_path)}</div>
            <div class="checks-grid">${checks}</div>
            ${actionRow}
          </div>`;
      }

      return `
        <div class="proj-row ${expanded ? "expanded" : ""}">
          <div class="proj-row-head" data-toggle-project="${escapeHtml(entry.root_path)}">
            <span class="proj-row-name">${expanded ? "▾" : "▸"} ${escapeHtml(entry.name)}</span>
            ${statusPill}
          </div>
          ${bodyHtml}
        </div>`;
    })
    .join("");
}

function renderPopoverHtml() {
  if (!state.openPopover) return "";

  if (state.openPopover === "skydive") {
    const hud = state.drive.hud || { active: false, halted: false, intent: "" };
    const env = state.drive.environment;
    const envLine = env
      ? `${env.os} · ${env.session_type} · ${env.desktop} · pipewire=${env.has_pipewire} · docker=${env.has_docker}`
      : "probing desktop...";
    return `
      <div class="popout-card" role="dialog" aria-label="Local Skydive controls">
        <div class="popout-head">
          <strong style="font-size:12.5px">⚡ Local Skydive (Drive)</strong>
          <div style="display:flex;align-items:center;gap:6px">
            <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${hud.active ? "HUD ON" : hud.halted ? "HALTED" : "SAFE"}</span>
            <button type="button" class="icon-btn" data-close-popover="1" title="Close">✕</button>
          </div>
        </div>
        <div class="popout-body">
          <div class="card-row">
            <strong>${hud.active ? "Driving Active" : hud.halted ? "Halted (Kill Switch)" : "Standby (Safe)"}</strong>
          </div>
          <div class="mono">${escapeHtml(envLine)}</div>
          ${hud.intent ? `<div class="mono">Intent: ${escapeHtml(hud.intent)}</div>` : ""}
          <div class="card-row">
            <button type="button" class="btn btn-sm btn-accent" id="btn-drive-start">▶ Start Virtual Drive</button>
            <button type="button" class="btn btn-sm btn-danger" id="btn-drive-halt">■ Kill Switch (Esc×2)</button>
          </div>
          ${
            hud.active
              ? `<div class="card-row">
                   <input id="drive-steer-input" class="filter-input" style="flex:1" placeholder="Steer mid-flight..." />
                   <button type="button" class="btn btn-sm" id="btn-drive-steer">Steer</button>
                 </div>`
              : ""
          }
          <div class="mono">Blocked apps (${(state.drive.blocked_apps || []).length}): ${escapeHtml((state.drive.blocked_apps || []).slice(0, 6).join(", "))}</div>
        </div>
      </div>`;
  }

  if (state.openPopover === "models") {
    const modelsList = state.slots.length
      ? state.slots
          .map(
            (s) => `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(s.slot.model_name)}</strong>
                <span class="pill ${s.slot.supports_vision ? "pill-ok" : "pill-muted"}">${escapeHtml(s.slot.tier)}</span>
              </div>
              <div class="mono">gpu=${escapeHtml(s.preferred_gpu_id || "auto")} · ${s.slot.vram_mb} MiB · ctx=${s.slot.context_tokens}</div>
            </div>`
          )
          .join("")
      : `<div class="mono">No local models registered yet. Click "↻ Discover Models" below.</div>`;

    return `
      <div class="popout-card" role="dialog" aria-label="Local Models">
        <div class="popout-head">
          <strong style="font-size:12.5px">⚙ Local Models (${state.slots.length})</strong>
          <button type="button" class="icon-btn" data-close-popover="1" title="Close">✕</button>
        </div>
        <div class="popout-body">
          <button type="button" class="btn btn-sm btn-accent" id="btn-discover-models" title="Probe local Ollama models (no cloning)">↻ Discover Models</button>
          ${modelsList}
        </div>
      </div>`;
  }

  if (state.openPopover === "remote") {
    const activeDevs = state.devices.filter((d) => d.active);
    const devsHtml = activeDevs.length
      ? activeDevs
          .map(
            (d) => `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(d.name)}</strong>
                <button type="button" class="btn btn-sm btn-danger" data-unpair-device="${escapeHtml(d.device_id)}">Unpair</button>
              </div>
              <div class="mono">paired ${escapeHtml(d.paired_at || "")}</div>
            </div>`
          )
          .join("")
      : `<div class="mono">No active paired remote devices yet.</div>`;

    const codeBox = state.lastPairingCode
      ? `<div class="card">
           <div class="card-row">
             <strong>Pairing Code (10m, 1-use)</strong>
             <span class="pill pill-ok">${escapeHtml(state.lastPairingCode.code)}</span>
           </div>
           <div class="mono">Enter this on your phone or work PC connected to the Remote Door (:8789).</div>
         </div>`
      : "";

    const pagesHtml = state.pages.length
      ? state.pages
          .slice(0, 5)
          .map((p) => `<a class="mono" style="color:var(--accent)" href="/pages/${encodeURIComponent(p.slug)}" target="_blank">/pages/${escapeHtml(p.slug)} — ${escapeHtml(p.title)}</a>`)
          .join("")
      : `<div class="mono">No published pages yet · MCP servers: ${state.mcpServers.length}</div>`;

    return `
      <div class="popout-card" role="dialog" aria-label="Remote Door and Apps">
        <div class="popout-head">
          <strong style="font-size:12.5px">📡 Remote Door &amp; Apps</strong>
          <button type="button" class="icon-btn" data-close-popover="1" title="Close">✕</button>
        </div>
        <div class="popout-body">
          <div class="card-row">
            <button type="button" class="btn btn-sm btn-accent" id="btn-create-pair-code">+ Pairing Code</button>
            <button type="button" class="btn btn-sm" id="btn-import-v1-history">⬇ Import V1 History</button>
          </div>
          ${codeBox}
          ${devsHtml}
          <div class="card">
            <strong style="font-size:11.5px">Published Pages &amp; MCP (${state.mcpServers.length})</strong>
            ${pagesHtml}
          </div>
        </div>
      </div>`;
  }

  return "";
}

function renderLeftPanelBody() {
  // 1. Bots card (default V1-style Bots sidebar)
  const botsBody = `
    <input id="bot-filter-input" class="filter-input" type="text" placeholder="Filter bots..." value="${escapeHtml(state.botFilter)}" />
    <div id="bots-list-container" class="sidebar-scroll-list bots-list">${renderBotsListHtml()}</div>
  `;

  // 2. Projects card (reads ~/Projects folder read-only)
  const projectsBody = `
    <div class="mono" style="white-space:nowrap;overflow:hidden;text-overflow:ellipsis" title="${escapeHtml(state.projectsDir)}">${escapeHtml(state.projectsDir)}</div>
    <input id="project-filter-input" class="filter-input" type="text" placeholder="Filter projects..." value="${escapeHtml(state.projectFilter)}" />
    <div id="projects-list-container" class="sidebar-scroll-list projects-list">${renderProjectsListHtml()}</div>
  `;

  // 3. Standalone Dual-GPU VRAM Deck card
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

  // 4. Team Inbox & Branches card (collapsed by default when empty)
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
                ? `<button type="button" class="btn btn-sm btn-danger" data-stop-branch="${i.ref_id}">Stop Branch</button>`
                : ""
            }
          </div>`
        )
        .join("")
    : `<div class="mono">No active team hand-offs. Use "/delegate &lt;goal&gt;" in Chat.</div>`;

  const hud = state.drive.hud || { active: false, halted: false };
  const driveBadge = hud.active ? "HUD ON" : hud.halted ? "HALTED" : "SAFE";

  const cardsHtml = [
    renderFence("bots", "Bots", `${state.bots.length || 1}`, botsBody),
    renderFence("projects", "Projects", `${state.projectEntries.length}`, projectsBody),
    renderFence("gpus", "Dual-GPU VRAM Deck", `${state.gpus.devices.length} GPUs`, gpuHtml),
    renderFence("inbox", "Team Inbox & Branches", `${state.inbox.length}`, inboxHtml),
  ].join("");

  return `
    <div class="sidebar-cards">${cardsHtml}</div>
    <div class="sidebar-dock">
      ${renderPopoverHtml()}
      <button type="button" class="btn btn-sm dock-btn ${state.openPopover === "skydive" ? "active" : ""}" data-toggle-popover="skydive">
        <span>⚡ Skydive</span>
        <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${driveBadge}</span>
      </button>
      <button type="button" class="btn btn-sm dock-btn ${state.openPopover === "models" ? "active" : ""}" data-toggle-popover="models">
        <span>⚙ Models (${state.slots.length})</span>
      </button>
      <button type="button" class="btn btn-sm dock-btn ${state.openPopover === "remote" ? "active" : ""}" data-toggle-popover="remote">
        <span>📡 Remote</span>
      </button>
    </div>
  `;
}

let activeAudio = null;
let audioQueue = [];

function stopLocalAudio() {
  audioQueue = [];
  if (activeAudio) {
    try { activeAudio.pause(); } catch (_) {}
    activeAudio = null;
  }
  state.speaking = false;
}

function playNextAudioChunk() {
  if (!audioQueue.length) {
    state.speaking = false;
    activeAudio = null;
    return;
  }
  const next = audioQueue.shift();
  const audio = new Audio(`data:${next.mime_type || "audio/wav"};base64,${next.audio_base64}`);
  activeAudio = audio;
  audio.onended = () => playNextAudioChunk();
  audio.onerror = () => playNextAudioChunk();
  audio.play().catch(() => playNextAudioChunk());
}

async function speakText(text) {
  if (!text || !text.trim()) return;
  stopLocalAudio();
  state.speaking = true;
  try {
    const res = await api("/rpc/v1/voice/speak", {
      method: "POST",
      body: JSON.stringify({ text, bot_id: state.activeBot, interrupt: true }),
    });
    const chunks = res.chunks || [];
    if (!chunks.length) {
      state.speaking = false;
      return;
    }
    audioQueue = chunks;
    playNextAudioChunk();
  } catch (e) {
    state.speaking = false;
    logStage("err", "Voice speak failed: " + e.message);
  }
}

async function interruptVoice() {
  stopLocalAudio();
  try {
    await api("/rpc/v1/voice/interrupt", { method: "POST" });
  } catch (_) {}
}

function renderChatPanelBody() {
  const msgs = state.messages.length
    ? state.messages
        .map((m, idx) => {
          const traces = (m.tool_trace || [])
            .map((t) => `<span class="tool-badge">⚙ ${escapeHtml(t.tool)} ${t.ok ? "✓" : "✕"}</span>`)
            .join("");
          const usageStr =
            m.usage && (m.usage.prompt_tokens || m.usage.completion_tokens)
              ? `<span class="mono">${m.usage.prompt_tokens}p / ${m.usage.completion_tokens}c</span>`
              : "";
          const speakBtn =
            m.role !== "user"
              ? `<button type="button" class="icon-btn" data-speak-msg="${idx}" title="Speak with local Kokoro/Piper">🔊</button>`
              : "";
          return `
          <div class="msg ${m.role === "user" ? "msg-user" : "msg-bot"}">
            <div class="msg-meta">
              <strong>${escapeHtml(m.sender || m.who || m.role)}</strong>
              ${m.slot_id ? `<span class="mono">${escapeHtml(m.slot_id)}</span>` : ""}
              ${usageStr}
              ${speakBtn}
            </div>
            ${traces ? `<div>${traces}</div>` : ""}
            <div style="white-space:pre-wrap">${escapeHtml(m.content || m.text || "")}</div>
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
          </div>`;
        })
        .join("")
    : `<div class="mono">Live thread ready for @${escapeHtml(state.activeBot)}. Send a message to chat with your local Ollama model, use <b>/studio &lt;prompt&gt;</b> for live ComfyUI concept art, or <b>/delegate &lt;goal&gt;</b> for team hand-offs.</div>`;

  const botList = state.bots.length ? state.bots : [{ bot_id: "codemonkey", name: "Codemonkey" }];
  const botOpts = botList
    .map((b) => `<option value="${escapeHtml(b.bot_id)}" ${b.bot_id === state.activeBot ? "selected" : ""}>@${escapeHtml(b.bot_id)} — ${escapeHtml(b.name)}</option>`)
    .join("");

  const slotOpts = state.slots.length
    ? state.slots
        .map((s) => `<option value="${escapeHtml(s.slot.id)}" ${s.slot.id === state.activeSlot ? "selected" : ""}>${escapeHtml(s.slot.model_name)}</option>`)
        .join("")
    : `<option value="">(open Models dock)</option>`;

  const approvalBanner = state.pendingApproval
    ? `<div class="approval-bar">
         <div><strong>Approval needed:</strong> ${escapeHtml(state.pendingApproval.summary)}</div>
         <button class="btn btn-sm btn-accent" id="btn-approve-rule">Allow Always</button>
       </div>`
    : "";

  return `
    <div class="card-row" style="flex-wrap:wrap">
      <div style="display:flex;gap:5px;align-items:center;flex-wrap:wrap">
        <select id="bot-select" class="btn btn-sm">${botOpts}</select>
        <button type="button" class="btn btn-sm" id="btn-edit-bot" title="Edit bot instructions, title, color, and default model">✎ Edit</button>
        <select id="slot-select" class="btn btn-sm">${slotOpts}</select>
      </div>
      <div style="display:flex;gap:5px;flex-wrap:wrap">
        <button type="button" class="btn btn-sm ${state.autoSpeak ? "btn-accent" : ""}" id="btn-toggle-autospeak" title="Auto-speak replies via local Kokoro/Piper">${state.autoSpeak ? "🔊 Auto" : "🔇 Voice"}</button>
        <button type="button" class="btn btn-sm btn-danger" id="btn-stop-voice" title="Instant barge-in voice stop">■</button>
        <button type="button" class="btn btn-sm" id="btn-new-thread">+ Thread</button>
        <button type="button" class="btn btn-sm btn-accent" id="btn-launch-game">▶ Game</button>
        <button type="button" class="btn btn-sm" id="btn-inline-card">◫ Card</button>
      </div>
    </div>
    ${approvalBanner}
    <div id="chat-stream" class="chat-stream">${msgs}</div>
    <form id="chat-form" class="composer">
      <div class="composer-row">
        <input id="chat-input" type="text" ${state.sendingChat ? "disabled" : ""} placeholder="${state.sendingChat ? "Thinking on local GPU..." : `Message @${state.activeBot}, /studio <concept>, or /delegate <goal>...`}" />
        <button type="submit" class="btn btn-accent" ${state.sendingChat ? "disabled" : ""}>${state.sendingChat ? "..." : "Send"}</button>
      </div>
    </form>
  `;
}

function renderStagePanelBody() {
  const studioBadge = state.studioHealth.online ? "ONLINE" : "OFFLINE";
  const tabs = `
    <div class="stage-tabs">
      <button class="btn btn-sm ${state.stageTab === "studio" ? "active" : ""}" data-stage-tab="studio">Studio V2 (${studioBadge})</button>
      <button class="btn btn-sm ${state.stageTab === "simulator" ? "active" : ""}" data-stage-tab="simulator">Simulator</button>
      <button class="btn btn-sm ${state.stageTab === "skydive" ? "active" : ""}" data-stage-tab="skydive">Skydive View</button>
      <button class="btn btn-sm ${state.stageTab === "channels" ? "active" : ""}" data-stage-tab="channels">Channels (${state.channels.length})</button>
      <button class="btn btn-sm ${state.stageTab === "bricks" ? "active" : ""}" data-stage-tab="bricks">Bricks (${state.bricks.length})</button>
      <button class="btn btn-sm ${state.stageTab === "audit" ? "active" : ""}" data-stage-tab="audit">Audit</button>
      <button class="btn btn-sm" id="btn-focus-stage" title="Swap Artifact Stage into the Center slot">⇄ Center</button>
    </div>`;

  if (state.stageTab === "studio") {
    const sh = state.studioHealth;
    const ckpts = (sh.studio && sh.studio.checkpoints) ? sh.studio.checkpoints.join(", ") : "none";
    const critic = (sh.studio && sh.studio.critic_model) ? sh.studio.critic_model : "qwen3-vl:4b-instruct";
    const imgAssets = state.assets.filter((a) => a.kind === "image").slice(0, 4);
    const verdictHtml = state.studioResult && state.studioResult.outcome && state.studioResult.outcome.verdicts
      ? state.studioResult.outcome.verdicts
          .map((v) => `
            <div class="card">
              <div class="card-row">
                <strong>Round ${v.iteration} · VLM Critic Score: ${v.score}/100</strong>
                <span class="pill ${v.passed ? "pill-ok" : "pill-muted"}">${v.passed ? "PASSED" : "ITERATED"}</span>
              </div>
              ${v.issues && v.issues.length ? `<div class="mono">Issues: ${escapeHtml(v.issues.join("; "))}</div>` : ""}
              ${v.prompt_delta ? `<div class="mono">Next tweak: ${escapeHtml(v.prompt_delta)}</div>` : ""}
            </div>`)
          .join("")
      : "";

    const galleryHtml = imgAssets.length
      ? imgAssets
          .map((a) => `
            <div class="card">
              <div class="card-row">
                <strong>${escapeHtml(a.filename)}</strong>
                <span class="mono">${Math.round(a.size_bytes / 1024)} KB</span>
              </div>
              <img class="studio-img" src="/rpc/v1/assets/${a.asset_id}/blob" alt="${escapeHtml(a.filename)}" />
            </div>`)
          .join("")
      : `<div class="mono">No Studio V2 concept renders on the Asset Bus yet. Run a concept brief below!</div>`;

    return `
      ${tabs}
      <div class="card">
        <div class="card-row">
          <strong>Catbot Studio V2 (ComfyUI + Local VLM)</strong>
          <span class="pill ${sh.online ? "pill-ok" : "pill-muted"}">${studioBadge}</span>
        </div>
        <div class="mono">Checkpoints: ${escapeHtml(ckpts)} · Critic: ${escapeHtml(critic)}</div>
        <form id="studio-form" style="display:flex;flex-direction:column;gap:6px;margin-top:4px">
          <input id="studio-prompt" class="filter-input" placeholder="Concept art brief (e.g. bioluminescent cybernetic cat workshop)..." required />
          <div class="card-row">
            <input id="studio-style" class="filter-input" style="flex:1" value="painterly concept art, dramatic volumetric lighting" />
            <select id="studio-rounds" class="btn btn-sm">
              <option value="1" selected>1 round</option>
              <option value="2">2 rounds</option>
              <option value="3">3 rounds</option>
            </select>
            <button type="submit" class="btn btn-sm btn-accent" ${state.producingStudio ? "disabled" : ""}>${state.producingStudio ? "Rendering..." : "▶ Produce"}</button>
          </div>
        </form>
      </div>
      ${verdictHtml}
      ${galleryHtml}`;
  }

  if (state.stageTab === "simulator") {
    return `
      ${tabs}
      <iframe id="stage-iframe" class="sim-frame" sandbox="allow-scripts" srcdoc="${PLAYABLE_GAME_SRCDOC.replace(/"/g, "&quot;")}"></iframe>
      <div class="card-row">
        <span class="mono">sandbox="allow-scripts" (isolated from host RPC)</span>
        <button class="btn btn-sm" id="btn-reload-sim">↻ Restart Build</button>
      </div>
      <div id="stage-console-box" class="console-box">
        ${state.stageConsole.map((l) => `<div class="console-line">${escapeHtml(l)}</div>`).join("")}
      </div>`;
  }

  if (state.stageTab === "skydive") {
    const hud = state.drive.hud || { active: false, halted: false, intent: "" };
    const dt = state.driveTargets || {};
    const displays = (dt.kde_wayland_live && dt.kde_wayland_live.displays) ? dt.kde_wayland_live.displays : [];
    const dispHtml = displays.length
      ? displays.map((d) => `<div class="mono">Display #${d.display_id}: ${d.logical_width}×${d.logical_height} @ (${d.offset_x},${d.offset_y}) scale ${d.scale_factor}x</div>`).join("")
      : `<div class="mono">No live KDE displays probed.</div>`;
    const dockerLine = dt.docker_sandbox
      ? `Docker: available=${dt.docker_sandbox.docker_available} · container=${dt.docker_sandbox.container_state}`
      : "Docker target unavailable";
    const frameHtml = state.driveFrame && state.driveFrame.data_url
      ? `<img class="studio-img" src="${state.driveFrame.data_url}" alt="Skydive live frame" />
         <div class="mono">Frame #${state.driveFrame.seq} · ${state.driveFrame.width || "?"}×${state.driveFrame.height || "?"} · changed=${state.driveFrame.changed}</div>`
      : `<div class="mono">Start a Local Skydive session and click "📷 Capture Frame" to inspect a gated live snapshot (strictly enforces Kill Switch &amp; blocked_apps).</div>`;
    return `
      ${tabs}
      <div class="card">
        <div class="card-row">
          <strong>Live Skydive Viewport</strong>
          <span class="pill ${hud.active ? "pill-ok" : "pill-muted"}">${hud.active ? "HUD ON" : "SAFE"}</span>
        </div>
        ${dispHtml}
        <div class="mono">${escapeHtml(dockerLine)}</div>
        <div class="card-row">
          <button type="button" class="btn btn-sm btn-accent" id="btn-stage-capture">📷 Capture Frame</button>
          <button type="button" class="btn btn-sm btn-danger" id="btn-stage-halt">■ Kill Switch (Esc×2)</button>
        </div>
      </div>
      <div class="card">${frameHtml}</div>`;
  }

  if (state.stageTab === "channels") {
    const chList = state.channels.length
      ? state.channels
          .map(
            (c) => `
            <div class="card">
              <div class="card-row">
                <strong>#${escapeHtml(c.name)}</strong>
                <span class="pill ${c.burst_mode ? "pill-ok" : "pill-muted"}">${c.burst_mode ? "BURST ON" : "STANDARD"}</span>
              </div>
              <div class="mono">${escapeHtml(c.topic || "No topic")}</div>
              <div class="card-row">
                <input class="filter-input" style="flex:1" placeholder="Post to #${escapeHtml(c.name)}..." data-ch-msg-input="${escapeHtml(c.id)}" />
                <button type="button" class="btn btn-sm btn-accent" data-ch-post="${escapeHtml(c.id)}">Send</button>
              </div>
            </div>`
          )
          .join("")
      : `<div class="mono">No team channels yet. Create one below (enable Burst Mode for parallel bot fan-out!).</div>`;
    return `
      ${tabs}
      <div class="card">
        <strong>Create Team Channel</strong>
        <form id="channel-create-form" style="display:flex;flex-direction:column;gap:6px;margin-top:4px">
          <div class="card-row">
            <input id="ch-name" class="filter-input" style="flex:1" placeholder="e.g. architecture" required />
            <label class="check-chip"><input type="checkbox" id="ch-burst" checked />Burst Mode</label>
          </div>
          <div class="card-row">
            <input id="ch-topic" class="filter-input" style="flex:1" placeholder="Channel topic..." />
            <button type="submit" class="btn btn-sm btn-accent">+ Create</button>
          </div>
        </form>
      </div>
      ${chList}
      <div class="card">
        <div class="card-row">
          <strong>Automation &amp; Cloud Escalation</strong>
          <span class="mono">triggers=${state.triggers.length} · jobs=${state.jobs.length} · cloud=${state.cloudSlots.length}</span>
        </div>
        <div class="mono">Background scheduler ticks every 15s and listens to FoundationEvent topics automatically.</div>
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
  left_sidebar: { title: "Workspace", icon: "⊞", bodyClass: "sidebar-layout", render: renderLeftPanelBody },
  chat: { title: "Team Chat Stream", icon: "◈", bodyClass: "", render: renderChatPanelBody },
  artifact_stage: { title: "Artifact & Simulator Stage", icon: "◧", bodyClass: "", render: renderStagePanelBody },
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
        <div class="panel-body ${meta.bodyClass}">${meta.render()}</div>
      </section>
    `;
    if (idx < 2) {
      html += `<div class="resizer" data-resize-left="${idx}" title="Drag to resize panels"></div>`;
    }
  });

  grid.innerHTML = html;
  const chatStream = document.getElementById("chat-stream");
  if (chatStream) chatStream.scrollTop = chatStream.scrollHeight;
  bindWorkspaceEvents();
}

async function openProjectFolder(name, rootPath) {
  const res = await api("/rpc/v1/projects", {
    method: "POST",
    body: JSON.stringify({
      name,
      root_path: rootPath,
      doc_standard: {
        standard_name: "VaultCodex-STE",
        spec_rel_path: "docs/SPEC.md",
        index_rel_path: "docs/INDEX.md",
        enforce_ste: true,
      },
    }),
  });
  return res.project;
}

async function loadActiveBotThread() {
  try {
    const res = await api(`/rpc/v1/bots/${encodeURIComponent(state.activeBot)}/threads`);
    state.threads = res.threads || [];
    if (state.threads.length) {
      if (!state.activeThreadId || !state.threads.some((t) => t.thread_id === state.activeThreadId)) {
        state.activeThreadId = state.threads[0].thread_id;
      }
      const mRes = await api(`/rpc/v1/threads/${state.activeThreadId}/messages`);
      state.messages = mRes.messages || [];
    } else {
      state.activeThreadId = null;
      state.messages = [];
    }
  } catch (e) {
    logStage("err", "Thread load failed: " + e.message);
  }
}

async function runStudioConcept(promptGoal, styleNotes, maxIterations) {
  state.producingStudio = true;
  state.stageTab = "studio";
  renderWorkspace();
  try {
    const res = await api("/rpc/v1/studio/produce", {
      method: "POST",
      body: JSON.stringify({
        title: promptGoal.slice(0, 48),
        prompt_goal: promptGoal,
        style_notes: styleNotes,
        max_iterations: maxIterations,
      }),
    });
    state.studioResult = res;
    logStage("log", `Studio V2 finished ${res.outcome.iterations_run} round(s), best score ${res.outcome.best_score}/100.`);
    await refreshAll();
  } catch (err) {
    logStage("err", "Studio V2 error: " + err.message);
    alert("Studio V2 error: " + err.message);
  } finally {
    state.producingStudio = false;
    renderWorkspace();
  }
}

function bindBotRowEvents() {
  document.querySelectorAll("[data-select-bot]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      state.activeBot = btn.dataset.selectBot;
      state.activeThreadId = null;
      await loadActiveBotThread();
      renderWorkspace();
    });
  });
}

function bindProjectRowEvents() {
  document.querySelectorAll("[data-toggle-project]").forEach((head) => {
    head.addEventListener("click", () => {
      const path = head.dataset.toggleProject;
      if (state.expandedProjects.has(path)) state.expandedProjects.delete(path);
      else state.expandedProjects.add(path);
      const box = document.getElementById("projects-list-container");
      if (box) {
        box.innerHTML = renderProjectsListHtml();
        bindProjectRowEvents();
      }
    });
  });

  document.querySelectorAll("[data-open-folder-path]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        await openProjectFolder(btn.dataset.openFolderName, btn.dataset.openFolderPath);
        await refreshAll();
      } catch (e) {
        logStage("err", "Open project failed: " + e.message);
      }
    });
  });

  document.querySelectorAll("[data-owner-proj]").forEach((cb) => {
    cb.addEventListener("change", async () => {
      let pid = cb.dataset.ownerProj;
      const owner = { kind: cb.dataset.ownerKind, id: cb.dataset.ownerId };
      try {
        if (!pid) {
          const opened = await openProjectFolder(cb.dataset.ownerName, cb.dataset.ownerPath);
          pid = opened.project_id;
        }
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
        input.value = "";
        await refreshAll();
      } catch (e) {
        logStage("err", e.message);
      }
    });
  });
}

function bindWorkspaceEvents() {
  document.querySelectorAll("[data-drag-role]").forEach((head) => {
    head.addEventListener("dragstart", () => { state.dragPanelRole = head.dataset.dragRole; });
  });
  document.querySelectorAll(".panel").forEach((panel) => {
    panel.addEventListener("dragover", (e) => { e.preventDefault(); panel.classList.add("drag-over"); });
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

  document.querySelectorAll("[data-toggle-fence]").forEach((el) => {
    el.addEventListener("click", () => {
      const id = el.dataset.toggleFence;
      if (id === "inbox") state.inboxUserToggled = true;
      if (state.collapsedFences.has(id)) state.collapsedFences.delete(id);
      else state.collapsedFences.add(id);
      renderWorkspace();
    });
  });

  // Search filters update only the inner list DOM so typing keeps focus seamlessly.
  const botFilterInput = document.getElementById("bot-filter-input");
  if (botFilterInput) {
    botFilterInput.addEventListener("input", () => {
      state.botFilter = botFilterInput.value;
      const box = document.getElementById("bots-list-container");
      if (box) {
        box.innerHTML = renderBotsListHtml();
        bindBotRowEvents();
      }
    });
  }

  const projFilterInput = document.getElementById("project-filter-input");
  if (projFilterInput) {
    projFilterInput.addEventListener("input", () => {
      state.projectFilter = projFilterInput.value;
      const box = document.getElementById("projects-list-container");
      if (box) {
        box.innerHTML = renderProjectsListHtml();
        bindProjectRowEvents();
      }
    });
  }

  bindBotRowEvents();
  bindProjectRowEvents();

  // Pinned bottom dock pop-out toggles
  document.querySelectorAll("[data-toggle-popover]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = btn.dataset.togglePopover;
      state.openPopover = state.openPopover === target ? null : target;
      renderWorkspace();
    });
  });
  document.querySelectorAll("[data-close-popover]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.openPopover = null;
      renderWorkspace();
    });
  });

  const discoverBtn = document.getElementById("btn-discover-models");
  if (discoverBtn) {
    discoverBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/infer/discover", { method: "POST", body: JSON.stringify({}) });
        logStage("log", `Discovered ${res.discovered} local Ollama models from ${res.endpoint}.`);
        await refreshAll();
      } catch (e) {
        alert("Could not discover Ollama models: " + e.message);
      }
    });
  }

  const pairBtn = document.getElementById("btn-create-pair-code");
  if (pairBtn) {
    pairBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/devices/pairing", { method: "POST" });
        state.lastPairingCode = res.pairing;
        renderWorkspace();
      } catch (e) {
        alert("Could not create pairing code (Home Door only): " + e.message);
      }
    });
  }

  document.querySelectorAll("[data-unpair-device]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      await api(`/rpc/v1/devices/${btn.dataset.unpairDevice}/unpair`, { method: "POST" });
      await refreshAll();
    });
  });

  const histBtn = document.getElementById("btn-import-v1-history");
  if (histBtn) {
    histBtn.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/bots/import-v1-history", { method: "POST", body: JSON.stringify({}) });
        const s = res.summary;
        logStage("log", `Imported V1 history: ${s.threads_imported} threads, ${s.messages_imported} messages, ${s.attachments_imported} attachments.`);
        alert(`V1 History Import complete:\n• Threads: ${s.threads_imported} new (${s.threads_skipped_existing} existing)\n• Messages: ${s.messages_imported} new\n• Attachments: ${s.attachments_imported}/${s.attachments_found}`);
        await refreshAll();
      } catch (e) {
        alert("Could not import V1 history: " + e.message);
      }
    });
  }

  document.querySelectorAll("[data-stop-branch]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      await api(`/rpc/v1/team/branches/${btn.dataset.stopBranch}/stop`, { method: "POST" });
      await refreshAll();
    });
  });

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
      await api("/rpc/v1/drive/halt", { method: "POST", body: JSON.stringify({ reason: "UI Kill Switch" }) });
      await refreshAll();
    });
  }
  const driveSteer = document.getElementById("btn-drive-steer");
  if (driveSteer) {
    driveSteer.addEventListener("click", async () => {
      const inp = document.getElementById("drive-steer-input");
      if (!inp || !inp.value.trim()) return;
      await api("/rpc/v1/drive/steer", { method: "POST", body: JSON.stringify({ text: inp.value.trim(), source: "ui-steer" }) });
      inp.value = "";
      await refreshAll();
    });
  }

  document.querySelectorAll("[data-stage-tab]").forEach((b) => {
    b.addEventListener("click", () => { state.stageTab = b.dataset.stageTab; renderWorkspace(); });
  });
  const focusBtn = document.getElementById("btn-focus-stage");
  if (focusBtn) focusBtn.addEventListener("click", () => swapRoles("chat", "artifact_stage"));
  const reloadSim = document.getElementById("btn-reload-sim");
  if (reloadSim) reloadSim.addEventListener("click", () => renderWorkspace());

  const studioForm = document.getElementById("studio-form");
  if (studioForm) {
    studioForm.addEventListener("submit", async (e) => {
      e.preventDefault();
      const promptGoal = document.getElementById("studio-prompt").value.trim();
      const styleNotes = document.getElementById("studio-style").value.trim();
      const rounds = Number(document.getElementById("studio-rounds").value) || 1;
      if (!promptGoal) return;
      await runStudioConcept(promptGoal, styleNotes, rounds);
    });
  }

  const botSel = document.getElementById("bot-select");
  if (botSel) {
    botSel.addEventListener("change", async () => {
      state.activeBot = botSel.value;
      state.activeThreadId = null;
      await loadActiveBotThread();
      renderWorkspace();
    });
  }

  const editBotBtn = document.getElementById("btn-edit-bot");
  if (editBotBtn) {
    editBotBtn.addEventListener("click", () => {
      const bot = state.bots.find((b) => b.bot_id === state.activeBot);
      if (!bot) return;
      document.getElementById("bot-edit-id").value = bot.bot_id;
      document.getElementById("bot-edit-name").value = bot.name || bot.bot_id;
      document.getElementById("bot-edit-title").value = bot.title || "";
      document.getElementById("bot-edit-color").value = bot.color || "#2dd4bf";
      document.getElementById("bot-edit-instructions").value = bot.instructions || "";
      const slotSel = document.getElementById("bot-edit-slot");
      slotSel.innerHTML = `<option value="">(auto)</option>` + state.slots
        .map((s) => `<option value="${escapeHtml(s.slot.id)}" ${s.slot.id === bot.default_slot_id ? "selected" : ""}>${escapeHtml(s.slot.model_name)}</option>`)
        .join("");
      document.getElementById("bot-modal").classList.remove("hidden");
    });
  }

  const autoSpeakBtn = document.getElementById("btn-toggle-autospeak");
  if (autoSpeakBtn) {
    autoSpeakBtn.addEventListener("click", () => {
      state.autoSpeak = !state.autoSpeak;
      renderWorkspace();
    });
  }

  const stopVoiceBtn = document.getElementById("btn-stop-voice");
  if (stopVoiceBtn) {
    stopVoiceBtn.addEventListener("click", () => interruptVoice());
  }

  document.querySelectorAll("[data-speak-msg]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const idx = Number(btn.dataset.speakMsg);
      const m = state.messages[idx];
      if (m) speakText(m.content || m.text || "");
    });
  });

  const stageCap = document.getElementById("btn-stage-capture");
  if (stageCap) {
    stageCap.addEventListener("click", async () => {
      try {
        const res = await api("/rpc/v1/drive/frame");
        state.driveFrame = res.frame;
        renderWorkspace();
      } catch (e) {
        alert("Capture blocked or unavailable: " + e.message);
      }
    });
  }
  const stageHalt = document.getElementById("btn-stage-halt");
  if (stageHalt) {
    stageHalt.addEventListener("click", async () => {
      await api("/rpc/v1/drive/halt", { method: "POST", body: JSON.stringify({ reason: "Stage Kill Switch" }) });
      await refreshAll();
    });
  }

  const chForm = document.getElementById("channel-create-form");
  if (chForm) {
    chForm.addEventListener("submit", async (e) => {
      e.preventDefault();
      const name = document.getElementById("ch-name").value.trim();
      const topic = document.getElementById("ch-topic").value.trim();
      const burst_mode = document.getElementById("ch-burst").checked;
      if (!name) return;
      try {
        const created = await api("/rpc/v1/channels", {
          method: "POST",
          body: JSON.stringify({ name, topic, burst_mode }),
        });
        // Add active bot automatically so Burst Mode works immediately.
        await api(`/rpc/v1/channels/${encodeURIComponent(created.channel.id)}/members`, {
          method: "POST",
          body: JSON.stringify({ bot_id: state.activeBot }),
        });
        await refreshAll();
      } catch (err) {
        alert("Could not create channel: " + err.message);
      }
    });
  }

  document.querySelectorAll("[data-ch-post]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const cid = btn.dataset.chPost;
      const inp = document.querySelector(`[data-ch-msg-input="${cid}"]`);
      if (!inp || !inp.value.trim()) return;
      try {
        const res = await api(`/rpc/v1/channels/${encodeURIComponent(cid)}/messages`, {
          method: "POST",
          body: JSON.stringify({ sender_id: "moo", sender_is_bot: false, body: inp.value.trim() }),
        });
        inp.value = "";
        logStage("log", `Posted to channel; Burst Mode dispatched ${res.dispatched} bot envelope(s).`);
        await refreshAll();
      } catch (err) {
        alert("Channel post error: " + err.message);
      }
    });
  });

  const slotSel = document.getElementById("slot-select");
  if (slotSel) {
    slotSel.addEventListener("change", () => { state.activeSlot = slotSel.value; });
  }

  const newThreadBtn = document.getElementById("btn-new-thread");
  if (newThreadBtn) {
    newThreadBtn.addEventListener("click", async () => {
      const res = await api(`/rpc/v1/bots/${encodeURIComponent(state.activeBot)}/threads`, {
        method: "POST",
        body: JSON.stringify({ title: "New Thread " + new Date().toLocaleTimeString() }),
      });
      state.activeThreadId = res.thread.thread_id;
      await loadActiveBotThread();
      renderWorkspace();
    });
  }

  const approveBtn = document.getElementById("btn-approve-rule");
  if (approveBtn && state.pendingApproval) {
    approveBtn.addEventListener("click", async () => {
      await api("/rpc/v1/approvals/grant", {
        method: "POST",
        body: JSON.stringify({
          bot_id: state.pendingApproval.bot_id,
          action_kind: state.pendingApproval.action_kind,
        }),
      });
      state.pendingApproval = null;
      await refreshAll();
    });
  }

  const launchGame = document.getElementById("btn-launch-game");
  if (launchGame) {
    launchGame.addEventListener("click", () => {
      state.stageTab = "simulator";
      renderWorkspace();
    });
  }

  const inlineCard = document.getElementById("btn-inline-card");
  if (inlineCard) {
    inlineCard.addEventListener("click", () => {
      state.messages.push({
        sender: `@${state.activeBot}`,
        role: "assistant",
        content: "Mounted compact interactive build directly inside the chat timeline (stage.embed/v1 ChatInlineCard):",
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
      if (!text || state.sendingChat) return;
      input.value = "";

      if (text.startsWith("/studio ")) {
        const promptGoal = text.slice("/studio ".length).trim();
        await runStudioConcept(promptGoal, "cinematic concept art, rich lighting", 1);
        return;
      }

      if (text.startsWith("/delegate ")) {
        const goal = text.slice("/delegate ".length).trim();
        const target = state.activeBot === "codemonkey" ? "palette" : "codemonkey";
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
        await refreshAll();
        return;
      }

      state.sendingChat = true;
      state.messages.push({ role: "user", sender: "You", content: text });
      renderWorkspace();
      try {
        const res = await api("/rpc/v1/chat/send", {
          method: "POST",
          body: JSON.stringify({
            bot_id: state.activeBot,
            thread_id: state.activeThreadId,
            slot_id: state.activeSlot || null,
            text,
          }),
        });
        state.activeThreadId = res.outcome.thread_id;
        state.pendingApproval = res.outcome.pending_approval || null;
        if (state.autoSpeak && res.outcome.reply && res.outcome.reply.content) {
          speakText(res.outcome.reply.content);
        }
        await loadActiveBotThread();
        await refreshAll();
      } catch (err) {
        state.messages.push({ role: "assistant", sender: "System", content: "Error: " + err.message });
      } finally {
        state.sendingChat = false;
        renderWorkspace();
      }
    });
  }
}

async function refreshAll() {
  try {
    const [health, bricks, gpus, slotsRes, botsRes, folderRes, inbox, audit, layoutRes, driveRes, assetsRes, studioH, devsRes, pagesRes, mcpRes, driveT, chRes, trRes, jobRes, cloudRes] =
      await Promise.all([
        api("/api/health"),
        api("/api/bricks"),
        api("/rpc/v1/gpus"),
        api("/rpc/v1/infer/slots"),
        api("/rpc/v1/bots"),
        api("/rpc/v1/projects/folder"),
        api("/rpc/v1/team/inbox"),
        api("/rpc/v1/audit"),
        api("/rpc/v1/layout"),
        api("/rpc/v1/drive/status"),
        api("/rpc/v1/assets"),
        api("/rpc/v1/studio/health"),
        api("/rpc/v1/devices"),
        api("/rpc/v1/pages"),
        api("/rpc/v1/mcp/servers"),
        api("/rpc/v1/drive/targets"),
        api("/rpc/v1/channels"),
        api("/rpc/v1/triggers"),
        api("/rpc/v1/jobs"),
        api("/rpc/v1/cloud/slots"),
      ]);
    document.getElementById("health-pill").textContent = `v${health.version} · ${health.bricks} bricks · ${health.sqlRevisions} SQL blocks`;
    document.getElementById("health-pill").className = "pill pill-ok";
    state.bricks = bricks.bricks || [];
    state.gpus = gpus;
    state.slots = slotsRes.slots || [];
    if (!state.activeSlot && state.slots.length) {
      const pref = state.slots.find((s) => s.slot.model_name.includes("llama3.1")) || state.slots[0];
      state.activeSlot = pref.slot.id;
    }
    state.bots = botsRes.bots || [];
    if (state.bots.length && !state.bots.some((b) => b.bot_id === state.activeBot)) {
      state.activeBot = state.bots[0].bot_id;
    }
    state.projectsDir = folderRes.projects_dir || "~/Projects";
    state.projectEntries = folderRes.entries || [];
    state.projects = state.projectEntries.filter((e) => e.saved && e.project).map((e) => e.project);
    state.inbox = inbox.items || [];
    if (!state.inboxUserToggled) {
      if (state.inbox.length > 0) state.collapsedFences.delete("inbox");
      else state.collapsedFences.add("inbox");
    }
    state.audit = audit.entries || [];
    state.drive = driveRes || state.drive;
    state.assets = assetsRes.assets || [];
    state.studioHealth = studioH || { online: false };
    state.devices = devsRes.devices || [];
    state.pages = pagesRes.pages || [];
    state.mcpServers = mcpRes.servers || [];
    state.driveTargets = driveT || null;
    state.channels = chRes.channels || [];
    state.triggers = trRes.triggers || [];
    state.jobs = jobRes.jobs || [];
    state.cloudSlots = cloudRes.slots || [];
    document.body.classList.toggle("drive-active", Boolean(state.drive.hud && state.drive.hud.active));
    if (layoutRes.layout && Array.isArray(layoutRes.layout.order)) {
      state.layout = layoutRes.layout;
    }
    await loadActiveBotThread();
    renderWorkspace();
  } catch (e) {
    logStage("err", "Refresh failed: " + e.message);
  }
}

window.addEventListener("message", (ev) => {
  if (ev.data && ev.data.catbotStageConsole) {
    logStage(ev.data.level || "log", ev.data.msg || "");
  }
});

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

document.getElementById("btn-import-v1").addEventListener("click", async () => {
  try {
    const res = await api("/rpc/v1/bots/import-v1", { method: "POST", body: JSON.stringify({}) });
    logStage("log", `Imported ${res.summary.bots_imported} bot(s) read-only from Catbot V1.`);
    await refreshAll();
  } catch (e) {
    alert("Could not import V1 bots: " + e.message);
  }
});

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
    alert("Could not open project: " + err.message);
  }
});

const botModal = document.getElementById("bot-modal");
document.getElementById("btn-close-bot-modal").addEventListener("click", () => botModal.classList.add("hidden"));
document.getElementById("btn-cancel-bot-modal").addEventListener("click", () => botModal.classList.add("hidden"));
document.getElementById("bot-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const bot_id = document.getElementById("bot-edit-id").value;
  const existing = state.bots.find((b) => b.bot_id === bot_id) || {};
  try {
    await api("/rpc/v1/bots", {
      method: "POST",
      body: JSON.stringify({
        bot_id,
        name: document.getElementById("bot-edit-name").value.trim(),
        title: document.getElementById("bot-edit-title").value.trim(),
        color: document.getElementById("bot-edit-color").value.trim() || "#2dd4bf",
        default_slot_id: document.getElementById("bot-edit-slot").value || null,
        instructions: document.getElementById("bot-edit-instructions").value,
        source: existing.source || "v2",
        updated_at: new Date().toISOString(),
      }),
    });
    botModal.classList.add("hidden");
    await refreshAll();
  } catch (err) {
    alert("Could not save bot profile: " + err.message);
  }
});

const sseUrl = state.deviceKey
  ? `/stream/v1/events?k=${encodeURIComponent(state.deviceKey)}`
  : "/stream/v1/events";
const sse = new EventSource(sseUrl);
sse.onopen = () => {
  const el = document.getElementById("sse-pill");
  el.textContent = "SSE live";
  el.className = "pill pill-ok";
};
sse.addEventListener("project.saved", () => refreshAll());
sse.addEventListener("drive.hud", () => refreshAll());
sse.addEventListener("studio.produced", () => refreshAll());

refreshAll();
