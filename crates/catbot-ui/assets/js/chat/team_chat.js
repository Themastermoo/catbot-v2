// A team's own chat, where every member reads along and can answer.
import { h, fill, reconcile } from "../dom.js";
import { state, set, watch, botOr, botById, teamMembers, load, missing } from "../store.js";
import { get, post, patch, id } from "../api.js";
import { on } from "../events.js";
import { botMark, resolveColorHex } from "../mascots.js";
import { attempt, toast, notReady } from "../dialogs.js";
import { clock } from "../words.js";
import { createComposer } from "./composer.js";
import { showMarkdown } from "./markdown.js";

export function createTeamChat() {
  let channelId = null;
  let messages = [];
  const channelOf = (t) => state.channels.find((c) => c.team_id === t.team_id);
  /** The team, or an old chat whose team is gone, in one shape. */
  const team = () => {
    if (!state.activeChannelId) return state.teams.find((t) => t.team_id === state.activeTeamId) || null;
    const c = state.channels.find((x) => x.id === state.activeChannelId);
    return c ? { name: c.name, color: "#475569", chief_bot_id: c.lead, old: c, members: c.members } : null;
  };
  const chatNow = (t) => t.old || channelOf(t);
  const membersOf = (t) => (t?.old ? t.members.map(botById).filter(Boolean) : teamMembers(t));

  const banner = h("div", { class: "chat-bot-banner" });
  const scroll = h("div", { class: "chat-scroll", tabindex: "0", role: "log", "aria-label": "Team messages" });
  const stream = h("div", { class: "chat-stream" }, scroll);
  const composer = createComposer({
    label: "Message to the team", files: false, send,
    sources: (kind) => (kind === "@" ? membersOf(team()).map((b) => ({ insert: `@${b.bot_id}`, label: b.name, hint: b.title || b.name, icon: () => botMark(b, 20) })) : []),
  });
  const root = h("div", { class: "chat-view" }, banner, stream, composer.form);

  async function open(teamId) {
    set({ chatMode: "team", activeTeamId: teamId, activeChannelId: null });
    await begin();
  }
  async function openOld(oldId) {
    set({ chatMode: "team", activeTeamId: null, activeChannelId: oldId });
    await begin();
  }
  async function begin() {
    const { activeTeamId, activeChannelId } = state;
    messages = [];
    channelId = null;
    draw();
    try {
      // Catbot makes a team's chat with its first bot.
      if (team() && !chatNow(team())) await load("channels");
      if (state.activeTeamId !== activeTeamId || state.activeChannelId !== activeChannelId) return;
      const channel = team() && chatNow(team());
      if (!channel) return missing.has("channels") ? fill(scroll, notReady("Team chat")) : draw();
      channelId = channel.id;
      composer.open(`team-${channelId}`);
      await reload();
    } catch (e) {
      fill(scroll, e.missing ? notReady("Team chat") : h("div", { class: "problem", role: "alert" }, e.message));
    }
  }
  async function reload() {
    const want = channelId;
    if (!want) return;
    const r = await get(`/rpc/v1/channels/${id(want)}/messages`);
    if (want !== channelId) return;
    messages = r.messages || [];
    draw();
  }
  async function send(text) {
    if (!channelId) await begin();
    if (!channelId) throw new Error("put a bot in this team first");
    const { message } = await post(`/rpc/v1/channels/${id(channelId)}/messages`, { sender_id: "you", sender_is_bot: false, body: text });
    add(message);
  }
  function add(m) {
    if (!m || m.channel_id !== channelId || messages.some((x) => x.id === m.id)) return;
    messages.push(m);
    draw();
  }
  on("channel.message", (e) => add(e.message || e));
  on("back", () => reload().catch(() => {}));

  const row = (m) => {
    if (m.kind === "note") return h("div", { class: "day-line" }, m.body);
    const bot = m.sender_is_bot ? botById(m.sender_id) || botOr(m.sender_id) : null;
    const body = h("div", { class: `msg-words ${bot ? "md" : "plain"}`, dir: "auto" });
    if (bot) showMarkdown(body, m.body); else body.textContent = m.body || "";
    return h("div", { class: `msg ${bot ? "msg-bot" : "msg-user"}`, data: { catFollow: Boolean(bot) } }, h("div", { class: "msg-meta" }, bot ? botMark(bot, 22) : null, h("strong", null, bot ? bot.name : "You"), h("span", { class: "mono" }, clock(m.created_at))), body);
  };
  /** The team was deleted while its chat was open: the chat goes on as an old one, or the bots' chats do. */
  function gone() {
    const kept = !state.activeChannelId && state.channels.some((c) => c.id === channelId);
    set(kept ? { activeTeamId: null, activeChannelId: channelId } : { chatMode: "bot", activeTeamId: null, activeChannelId: null });
  }
  function draw() {
    if (state.chatMode !== "team") return;
    const t = team();
    if (!t) return gone();
    const members = membersOf(t);
    const color = resolveColorHex(t.color);
    const lead = members.find((b) => b.bot_id === t.chief_bot_id) || members[0];
    const channel = chatNow(t);
    fill(banner,
      h("span", { class: "team-badge big", style: `background:linear-gradient(150deg,color-mix(in srgb,${color} 80%,#fff),${color})` }, "#"),
      h("div", { class: "chat-banner-main" },
        h("div", { class: "chat-banner-row" }, h("strong", { class: "chat-name" }, t.name),
          h("button", { class: `pill pill-button ${channel?.burst_mode === false ? "pill-muted" : "pill-ok"}`, title: "In Burst Mode every member may answer at once. Off: only the bots you name.", onclick: () => channelId && attempt(async () => { await patch(`/rpc/v1/channels/${id(channelId)}`, { burst_mode: channel?.burst_mode === false }); await load("channels"); }, { failed: "Not changed" }) }, channel?.burst_mode === false ? "Named bots only" : "Burst Mode"),
          t.old ? h("span", { class: "pill pill-muted", title: "Its team was deleted. Its bots still answer here." }, "Old team chat") : null,
          lead ? h("span", { class: "pill pill-muted" }, `★ Lead: ${lead.name}`) : null,
          h("button", { class: "btn btn-sm btn-danger", title: "Stop every bot that answers here", onclick: () => channelId && attempt(() => post(`/rpc/v1/channels/${id(channelId)}/stop`), { failed: "Could not stop them" }).then((ok) => ok && toast("The team's bots stop.")) }, "■ Stop the bots")),
        h("div", { class: "team-members-strip" }, members.length ? members.map((m) => h("button", { class: "team-member-chip", data: { selectBot: m.bot_id }, title: `Chat with ${m.name} alone` }, botMark(m, 18), h("span", null, m.name, m.bot_id === t.chief_bot_id ? h("span", { class: "chief-star" }, " ★") : null))) : h("span", { class: "mono" }, "No members yet"))));
    const end = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 60;
    reconcile(scroll, messages, (m) => m.id, (m) => `${m.body?.length}${botById(m.sender_id)?.name}`, row);
    if (!messages.length) fill(scroll, h("div", { class: "mono" }, members.length ? `The team chat of ${t.name}. Write to all ${members.length} members, or name one with @.` : `${t.name} has no bots yet. Move one here, and you can talk to it.`));
    if (end) scroll.scrollTop = scroll.scrollHeight;
    composer.setPlaceholder(`Message #${t.name}, or @ a member`);
  }
  watch(["teams", "bots", "channels", "activeTeamId", "activeChannelId", "chatMode"], draw);
  return { root, open, openOld };
}
