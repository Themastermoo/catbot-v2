// The microphone: hold the button to talk, or press once to start and once to stop. The words land
// in the message box.
import { h, icon } from "../dom.js";
import { post } from "../api.js";
import { toast } from "../dialogs.js";
import { stopSpeaking } from "../voice.js";

const MIC = ["M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3z", "M5 11a7 7 0 0 0 14 0M12 18v3"];
const LONGEST = 5 * 60 * 1000;
const NONE = "This window has no microphone. Open Catbot in your browser to talk, or type.";

/** Recorded sound as a 16 kHz mono WAV, which is what the listener reads. */
export async function toWav(blob) {
  const ctx = new AudioContext();
  let sound;
  try { sound = await ctx.decodeAudioData(await blob.arrayBuffer()); } finally { ctx.close(); }
  const rate = 16000;
  const off = new OfflineAudioContext(1, Math.max(1, Math.ceil(sound.duration * rate)), rate);
  const src = off.createBufferSource();
  src.buffer = sound;
  src.connect(off.destination);
  src.start();
  const data = (await off.startRendering()).getChannelData(0);
  const view = new DataView(new ArrayBuffer(44 + data.length * 2));
  const word = (at, s) => [...s].forEach((c, i) => view.setUint8(at + i, c.charCodeAt(0)));
  word(0, "RIFF"); view.setUint32(4, 36 + data.length * 2, true); word(8, "WAVEfmt ");
  view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true); view.setUint32(24, rate, true);
  view.setUint32(28, rate * 2, true); view.setUint16(32, 2, true); view.setUint16(34, 16, true); word(36, "data"); view.setUint32(40, data.length * 2, true);
  data.forEach((v, i) => view.setInt16(44 + i * 2, Math.max(-1, Math.min(1, v)) * 0x7fff, true));
  return new Blob([view], { type: "audio/wav" });
}

export const base64 = (blob) => new Promise((ok, no) => {
  const r = new FileReader();
  r.onload = () => ok(r.result.slice(r.result.indexOf(",") + 1));
  r.onerror = () => no(new Error("the sound could not be read"));
  r.readAsDataURL(blob);
});

export function createMic({ onWords }) {
  let recorder = null;
  let phase = "idle"; // "idle" | "asking" | "recording" | "reading"
  let wanted = false; // false once the button is let go while the window still asks
  let held = 0;
  let timer = 0;
  const button = h("button", { class: "icon-btn tool-btn mic", title: "Hold to talk, or press to start and stop", "aria-label": "Talk", "aria-pressed": "false" }, icon(MIC, 15));

  const face = (next) => {
    phase = next;
    button.classList.toggle("recording", next === "recording");
    button.classList.toggle("busy", next === "asking" || next === "reading");
    button.setAttribute("aria-pressed", String(next === "recording"));
    button.setAttribute("aria-label", { idle: "Talk", asking: "Waiting for the microphone", recording: "Stop and write my words", reading: "Writing your words" }[next]);
  };

  async function start() {
    if (phase !== "idle") return;
    if (!navigator.mediaDevices?.getUserMedia || !window.MediaRecorder) return void toast(NONE, "error");
    stopSpeaking();
    wanted = true;
    face("asking");
    let stream;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    } catch (e) {
      face("idle");
      return void toast(e.name === "NotFoundError" ? "No microphone is connected." : e.name === "NotAllowedError" ? "Catbot may not use the microphone. Allow it for this window, then try again." : NONE, "error");
    }
    if (!wanted) { stream.getTracks().forEach((t) => t.stop()); return face("idle"); }
    const parts = [];
    recorder = new MediaRecorder(stream);
    recorder.ondataavailable = (e) => parts.push(e.data);
    recorder.onstop = async () => {
      clearTimeout(timer);
      stream.getTracks().forEach((t) => t.stop());
      face("reading");
      try {
        const wav = await toWav(new Blob(parts, { type: recorder.mimeType }));
        const { utterance } = await post("/rpc/v1/voice/transcribe", { wav_base64: await base64(wav), source: "ui-mic" });
        const words = utterance?.text?.trim();
        if (words) onWords(words); else toast("I heard no words.");
      } catch (e) {
        toast(`Could not write your words: ${e.message}`, "error");
      }
      face("idle");
    };
    recorder.start();
    timer = setTimeout(stop, LONGEST);
    face("recording");
  }
  function stop() {
    wanted = false;
    if (recorder?.state === "recording") recorder.stop();
  }

  let byPointer = false;
  button.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    byPointer = true;
    if (phase === "recording") { held = 0; return stop(); }
    held = performance.now();
    start();
    const up = () => {
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
      if (held && performance.now() - held > 400) stop();
    };
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  });
  // The keyboard has a press only.
  button.addEventListener("click", () => {
    if (byPointer) { byPointer = false; return; }
    if (phase === "recording") stop(); else start();
  });
  return { button };
}
