// Reading replies aloud: fast first-word sentence-by-sentence streaming TTS with instant barge-in.
import { state } from "./store.js";
import { post } from "./api.js";
import { toast } from "./dialogs.js";

let audio = null;
let queue = [];
let run = 0;
let playing = false;
const speakingListeners = new Set();

const KEY = "catbot_v2_auto_speak";
export let autoSpeak = localStorage.getItem(KEY) === "1";
export function setAutoSpeak(on) { autoSpeak = on; localStorage.setItem(KEY, on ? "1" : ""); if (!on) hush(); }

export const isSpeaking = () => playing;
export function onSpeakingChange(fn) {
  speakingListeners.add(fn);
  return () => speakingListeners.delete(fn);
}
function setPlaying(nextState) {
  if (playing === nextState) return;
  playing = nextState;
  for (const fn of speakingListeners) fn(playing);
}

function hush() {
  run++;
  queue = [];
  if (audio) {
    audio.onended = audio.onerror = null;
    audio.pause();
    audio = null;
  }
  setPlaying(false);
}

function pump(mine) {
  if (mine !== run) return;
  if (audio) return;
  const piece = queue.shift();
  if (!piece) {
    setPlaying(false);
    return;
  }
  setPlaying(true);
  audio = new Audio(`data:${piece.mime_type || "audio/wav"};base64,${piece.audio_base64}`);
  const advance = () => {
    if (mine !== run) return;
    audio = null;
    pump(mine);
  };
  audio.onended = audio.onerror = advance;
  audio.play().catch(advance);
}

/** Words to hear: no code, no marks, no addresses. */
export const speakable = (text) => text
  .replace(/^(`{3,}|~{3,})[^\n]*\n[\s\S]*?(?:^\1[`~]*[ \t]*$|$(?![\s\S]))/gm, " (code) ")
  .replace(/!?\[([^\]\n]{0,500})\]\([^)\n]{0,2000}\)/g, "$1")
  .replace(/https?:\/\/\S+/g, "a link")
  .replace(/^[#>\s]+/gm, "")
  .replace(/[*_`|]/g, "")
  .trim();

/**
 * Pulls ready-to-speak sentence chunks out of a growing markdown reply so TTS starts on the very
 * first finished sentence instead of waiting for the entire turn to end.
 */
export function pullReadySentences(raw, fromOffset, firstChunk) {
  const rest = raw.slice(fromOffset);
  if (!rest.trim()) return { chunks: [], nextOffset: fromOffset };
  // Pause while inside an unclosed fenced code block so code isn't spoken.
  const fences = (raw.match(/^(`{3,}|~{3,})/gm) || []).length;
  if (fences % 2 === 1) return { chunks: [], nextOffset: fromOffset };

  const chunks = [];
  let cursor = 0;
  let isFirst = firstChunk;
  while (cursor < rest.length) {
    const slice = rest.slice(cursor);
    const minChars = isFirst ? 20 : 40;
    let cut = -1;
    // Paragraph break or sentence terminator followed by whitespace.
    const sent = /([.!?]["')\]]?(?:\s+|$)|\n\n+)/g;
    let m;
    while ((m = sent.exec(slice)) !== null) {
      const end = m.index + m[0].length;
      // Don't cut at the very end of the buffer unless it's a double newline (sentence may still be streaming).
      if (end >= slice.length && !m[0].includes("\n\n")) break;
      if (end >= minChars) { cut = end; break; }
    }
    // Soft clause boundary for fast first-word latency on long run-on sentences.
    if (cut < 0 && slice.length >= (isFirst ? 110 : 180)) {
      const clause = /[,;:]\s+/g;
      while ((m = clause.exec(slice)) !== null) {
        const end = m.index + m[0].length;
        if (end >= (isFirst ? 60 : 100)) { cut = end; break; }
      }
    }
    if (cut < 0) break;
    const rawPiece = slice.slice(0, cut);
    cursor += cut;
    const words = speakable(rawPiece);
    if (words) {
      chunks.push(words);
      isFirst = false;
    }
  }
  return { chunks, nextOffset: fromOffset + cursor };
}

/**
 * Streams a live bot reply sentence-by-sentence: synthesizes sentence N+1 while sentence N plays,
 * achieving fast first-word speech and instant barge-in cancellation.
 */
export function createSpeechStream(botId = state.activeBot) {
  hush();
  const mine = run;
  let offset = 0;
  let firstSent = true;
  let synthChain = Promise.resolve();
  let spokenAny = false;

  const enqueueText = (words) => {
    if (!words || mine !== run) return;
    const interrupt = firstSent;
    firstSent = false;
    spokenAny = true;
    synthChain = synthChain.then(async () => {
      if (mine !== run) return;
      try {
        const { chunks = [] } = await post("/rpc/v1/voice/speak", { text: words, bot_id: botId, interrupt });
        if (mine !== run) return;
        if (chunks.length) {
          queue.push(...chunks);
          pump(mine);
        }
      } catch {
        // Silent fallback on transient per-sentence synthesis error.
      }
    });
  };

  return {
    push(fullText) {
      if (mine !== run || !fullText) return;
      const { chunks, nextOffset } = pullReadySentences(fullText, offset, firstSent);
      offset = nextOffset;
      for (const words of chunks) enqueueText(words);
    },
    finish(finalText) {
      if (mine !== run) return;
      const tail = (finalText || "").slice(offset);
      offset = (finalText || "").length;
      const words = speakable(tail);
      if (words) enqueueText(words);
      else if (!spokenAny && finalText) {
        const whole = speakable(finalText);
        if (whole) enqueueText(whole);
      }
    },
    cancel() {
      if (mine === run) stopSpeaking();
    },
  };
}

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
    pump(mine);
  } catch (e) {
    toast(`Could not read aloud: ${e.message}`, "error");
  }
}

export function stopSpeaking() {
  hush();
  post("/rpc/v1/voice/interrupt").catch(() => {});
}
