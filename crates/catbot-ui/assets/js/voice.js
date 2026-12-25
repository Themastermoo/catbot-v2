// Reading replies aloud, one piece after another, and stopping at once.
import { state } from "./store.js";
import { post } from "./api.js";
import { toast } from "./dialogs.js";

let audio = null;
let queue = [];
let run = 0;
const KEY = "catbot_v2_auto_speak";
export let autoSpeak = localStorage.getItem(KEY) === "1";
export function setAutoSpeak(on) { autoSpeak = on; localStorage.setItem(KEY, on ? "1" : ""); if (!on) hush(); }

function hush() {
  run++;
  queue = [];
  audio?.pause();
  audio = null;
}
function next(mine) {
  if (mine !== run) return;
  const piece = queue.shift();
  if (!piece) { audio = null; return; }
  audio = new Audio(`data:${piece.mime_type || "audio/wav"};base64,${piece.audio_base64}`);
  audio.onended = audio.onerror = () => next(mine);
  audio.play().catch(() => next(mine));
}

/** Words to hear: no code, no marks, no addresses. */
export const speakable = (text) => text.replace(/^(`{3,}|~{3,})[^\n]*\n[\s\S]*?(?:^\1[`~]*[ \t]*$|$(?![\s\S]))/gm, " (code) ").replace(/!?\[([^\]\n]{0,500})\]\([^)\n]{0,2000}\)/g, "$1").replace(/https?:\/\/\S+/g, "a link").replace(/^[#>\s]+/gm, "").replace(/[*_`|]/g, "").trim();

export async function speak(text, botId = state.activeBot) {
  const words = speakable(text || "");
  if (!words) return;
  hush();
  const mine = run;
  try {
    const { chunks = [] } = await post("/rpc/v1/voice/speak", { text: words, bot_id: botId, interrupt: true });
    if (mine !== run) return;
    queue = chunks;
    if (!chunks.length) toast("The voice gave no sound. Look at Settings, Voice.");
    next(mine);
  } catch (e) {
    toast(`Could not read aloud: ${e.message}`, "error");
  }
}

export function stopSpeaking() {
  hush();
  post("/rpc/v1/voice/interrupt").catch(() => {});
}
