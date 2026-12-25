// The Team map: every bot in its team's box, on a canvas to pan and zoom. Drag a bot into another
// box to move it there (asked first: it changes what the bot reads and who it works with). Drag a
// box by its heading to place it; places stay on this device.
import { h, fill } from "../dom.js";
import { state, watch, load, botMood, teamMembers, botName } from "../store.js";
import { get, post, put, id } from "../api.js";
import { botMark, resolveColorHex } from "../mascots.js";
import { attempt, confirmDialog, openMenu } from "../dialogs.js";
import { showBotSettings } from "./bot_settings.js";
import { openTeamSettings } from "../bots.js";
import { lead } from "./parts.js";

const PLACES = "catbot_v2_team_map";
const BOX_W = 250;
const CARD_H = 58;
let places = {};
try { places = JSON.parse(localStorage.getItem(PLACES)) || {}; } catch { /* none */ }

const sections = () => {
  const placed = new Set();
  const list = state.teams.map((team) => {
    const bots = teamMembers(team).filter((b) => !placed.has(b.bot_id));
    bots.forEach((b) => placed.add(b.bot_id));
    return { key: team.team_id, team, bots };
  });
  return [...list, { key: "", team: null, bots: state.bots.filter((b) => !placed.has(b.bot_id)) }];
};

/** Zooms keeping the point under the pointer still. */
export const zoomAt = (view, scale, x, y) => {
  const s = Math.max(0.25, Math.min(2, scale));
  return { s, x: x - ((x - view.x) * s) / view.s, y: y - ((y - view.y) * s) / view.s };
};

export const teamMapPanel = {
  id: "teammap", group: "Team", icon: "🗺", title: "Team map",
  mount(body) {
    let view = { s: 1, x: 12, y: 12 };
    let drag = null;
    const world = h("div", { class: "map-world" });
    const port = h("div", { class: "map-port", tabindex: "0", "aria-label": "Team map. Arrow keys move it, plus and minus zoom." }, world);
    const look = () => { world.style.transform = `translate(${view.x}px,${view.y}px) scale(${view.s})`; };

    const moveBot = async (bot, key) => {
      const to = state.teams.find((t) => t.team_id === key);
      if ((bot.team_id || "") === key) return;
      if (!(await confirmDialog(`Move ${bot.name}?`, to ? `${bot.name} joins ${to.name}: it reads that team's instructions and works with its bots.` : `${bot.name} leaves its team.`, "Move", false))) return;
      await attempt(() => post(`/rpc/v1/teams/${id(to ? key : bot.team_id)}/members`, { bot_id: bot.bot_id, assigned: Boolean(to) }), { failed: `${bot.name} did not move` });
      load("bots", "teams");
    };
    const botCard = (bot, section) => {
      const mood = botMood(bot.bot_id);
      const card = h("div", { class: `map-bot ${mood}`, data: { bot: bot.bot_id, catFollow: true } }, botMark(bot, 34, mood),
        h("div", { class: "bot-info" }, h("span", { class: "bot-name" }, bot.name, bot.bot_id === state.chiefBotId ? h("span", { class: "chief-star", title: "Chief of Staff" }, "♛") : bot.bot_id === section.team?.chief_bot_id ? h("span", { class: "chief-star", title: "Team Chief" }, "★") : null), h("span", { class: "bot-role" }, { working: "working", waiting: "waits for you", idle: bot.title || `@${bot.bot_id}` }[mood])),
        h("button", { class: "icon-btn", "aria-label": `More for ${bot.name}`, "aria-haspopup": "menu", onclick: (e) => { const at = e.currentTarget; openMenu(at, [
          { label: "Open chat", run: () => document.dispatchEvent(new CustomEvent("catbot:open-bot", { detail: bot.bot_id })) }, { label: "Settings", run: () => showBotSettings(bot.bot_id) }, null,
          ...state.teams.filter((t) => t.team_id !== bot.team_id).map((t) => ({ label: `Move to ${t.name}`, run: () => moveBot(bot, t.team_id) })), ...(bot.team_id ? [{ label: "Out of its team", run: () => moveBot(bot, "") }] : []), null,
          { label: "Archive…", danger: true, run: async () => { if (await confirmDialog(`Archive ${bot.name}?`, "It takes no more work. Its chats and settings stay, and you can bring it back below the map.", "Archive") && await attempt(() => put(`/rpc/v1/team/archived/${id(bot.bot_id)}`, { archived: true }), { failed: "Not archived" })) { load("bots"); drawArchive(); } } },
        ]); } }, "⋯"));
      card.addEventListener("pointerdown", (e) => {
        if (e.button || e.target.closest("button")) return;
        e.stopPropagation();
        e.preventDefault();
        const copy = card.cloneNode(true);
        copy.classList.add("map-held");
        let far = false;
        let over = null;
        track(e, (m) => {
          if (!far && Math.hypot(m.clientX - e.clientX, m.clientY - e.clientY) < 6) return;
          if (!far) { far = true; document.body.append(copy); card.classList.add("dragging-source"); }
          copy.style.left = `${m.clientX - 20}px`;
          copy.style.top = `${m.clientY - 20}px`;
          over?.classList.remove("drop-here");
          over = document.elementsFromPoint(m.clientX, m.clientY).find((el) => el.classList.contains("map-team")) || null;
          over?.classList.add("drop-here");
        }, (gone) => {
          copy.remove();
          card.classList.remove("dragging-source");
          over?.classList.remove("drop-here");
          if (gone) return;
          if (!far) document.dispatchEvent(new CustomEvent("catbot:open-bot", { detail: bot.bot_id }));
          else if (over) moveBot(bot, over.dataset.team);
        });
      });
      return card;
    };
    /** Follows a press. The list is not drawn anew meanwhile. */
    const track = (e, move, up) => {
      drag = true;
      const end = (u) => { window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", end); window.removeEventListener("pointercancel", end); drag = null; up(u.type === "pointercancel"); };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", end);
      window.addEventListener("pointercancel", end);
    };

    let width = 0;
    let height = 0;
    const draw = () => {
      if (drag) return;
      const tall = [0, 0, 0];
      width = height = 0;
      fill(world, sections().map((s) => {
        const h1 = 46 + Math.max(1, s.bots.length) * CARD_H;
        const col = tall.indexOf(Math.min(...tall));
        const at = places[s.key] || [col * (BOX_W + 22), tall[col]];
        if (!places[s.key]) tall[col] += h1 + 22;
        width = Math.max(width, at[0] + BOX_W);
        height = Math.max(height, at[1] + h1);
        const color = s.team ? resolveColorHex(s.team.color) : "#475569";
        const head = h("div", { class: "map-team-head", style: `border-color:${color}` }, h("span", { class: "team-badge", style: `background:${color}`, "aria-hidden": "true" }, s.team ? "#" : "•"), h("strong", { class: "one-line grow" }, s.team?.name || "No team"), h("span", { class: "pill pill-muted" }, String(s.bots.length)), s.team ? h("button", { class: "icon-btn", "aria-label": `Change ${s.team.name}`, onclick: () => openTeamSettings(s.team) }, "✎") : null);
        const box = h("div", { class: "map-team", data: { team: s.key }, style: `left:${at[0]}px;top:${at[1]}px;width:${BOX_W}px` }, head, s.bots.length ? s.bots.map((b) => botCard(b, s)) : h("div", { class: "mono map-empty" }, "Drag a bot here"));
        head.addEventListener("pointerdown", (e) => {
          if (e.button || e.target.closest("button")) return;
          e.stopPropagation();
          e.preventDefault();
          const now = [...at];
          track(e, (m) => { now[0] = at[0] + (m.clientX - e.clientX) / view.s; now[1] = at[1] + (m.clientY - e.clientY) / view.s; box.style.left = `${now[0]}px`; box.style.top = `${now[1]}px`; }, (gone) => {
            if (!gone && (now[0] !== at[0] || now[1] !== at[1])) { places[s.key] = now.map(Math.round); localStorage.setItem(PLACES, JSON.stringify(places)); }
            draw();
          });
        });
        return box;
      }));
    };
    const fit = () => {
      const s = Math.min(1, (port.clientWidth - 24) / Math.max(1, width), (port.clientHeight - 24) / Math.max(1, height));
      view = { s: Math.max(0.25, s), x: 12, y: 12 };
      look();
    };
    port.addEventListener("pointerdown", (e) => {
      if (e.button) return;
      const from = { ...view };
      port.classList.add("panning");
      track(e, (m) => { view.x = from.x + m.clientX - e.clientX; view.y = from.y + m.clientY - e.clientY; look(); }, () => { port.classList.remove("panning"); draw(); });
    });
    port.addEventListener("wheel", (e) => {
      e.preventDefault();
      const px = e.deltaY * (e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? 400 : 1);
      if (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) { view.x -= e.deltaX || px; look(); return; }
      const r = port.getBoundingClientRect();
      view = zoomAt(view, view.s * Math.exp(-px * 0.0018), e.clientX - r.left, e.clientY - r.top);
      look();
    }, { passive: false });
    port.addEventListener("keydown", (e) => {
      if (e.target !== port) return;
      const step = { ArrowLeft: [40, 0], ArrowRight: [-40, 0], ArrowUp: [0, 40], ArrowDown: [0, -40] }[e.key];
      if (step) { view.x += step[0]; view.y += step[1]; } else if (e.key === "+" || e.key === "=") view = zoomAt(view, view.s * 1.2, port.clientWidth / 2, port.clientHeight / 2); else if (e.key === "-") view = zoomAt(view, view.s / 1.2, port.clientWidth / 2, port.clientHeight / 2); else return;
      e.preventDefault();
      look();
    });
    const work = h("div", { class: "stack" });
    const drawWork = () => {
      const pairs = new Map();
      for (const x of state.handoffs) pairs.set(`${x.from_bot}\n${x.to_bot}`, (pairs.get(`${x.from_bot}\n${x.to_bot}`) || 0) + 1);
      fill(work, pairs.size ? h("h4", { class: "panel-head-line" }, "Who gave work to whom") : null, [...pairs].map(([k, n]) => h("div", { class: "mono" }, `${k.split("\n").map(botName).join(" → ")} · ${n}`)));
    };
    const shelf = h("div", { class: "chat-banner-row" });
    const drawArchive = async () => {
      try {
        const r = await get("/rpc/v1/team/archived");
        const ids = (r.archived || r.bots || r.bot_ids || []).map((b) => (typeof b === "string" ? b : b.bot_id));
        fill(shelf, ids.length ? h("span", { class: "mono" }, "Archived:") : null, ids.map((b) => h("button", { class: "btn btn-sm", title: "Bring it back", onclick: async (e) => { if (await attempt(() => put(`/rpc/v1/team/archived/${id(b)}`, { archived: false }), { button: e.currentTarget, failed: "Still archived" })) { load("bots"); drawArchive(); } } }, `↩ ${botName(b)}`)));
      } catch { fill(shelf); }
    };
    drawArchive();
    fill(body, h("div", { class: "card-row" }, lead("Drag a bot into another team to move it. Drag the background to move the map; the wheel zooms."),
      h("span", { class: "chat-banner-row nowrap" }, h("button", { class: "btn btn-sm", onclick: fit }, "Show all"), h("button", { class: "btn btn-sm", onclick: () => { places = {}; localStorage.removeItem(PLACES); draw(); fit(); } }, "Tidy up"), h("button", { class: "btn btn-sm", onclick: () => openTeamSettings(null) }, "+ Team"))), port, shelf, work);
    draw();
    drawWork();
    requestAnimationFrame(fit);
    const stops = [watch(["bots", "teams", "chiefBotId", "turns", "asks"], draw), watch(["handoffs", "bots"], drawWork)];
    return () => stops.forEach((s) => s());
  },
};
