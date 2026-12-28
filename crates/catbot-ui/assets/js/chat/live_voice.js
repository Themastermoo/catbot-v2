// Hands-free Live Voice Chat: continuous microphone monitoring with RMS voice activity detection
// (VAD), automatic utterance start/stop, barge-in interruption while the bot speaks or thinks,
// and automatic turn submission.
import { h } from "../dom.js";
import { post } from "../api.js";
import { toast } from "../dialogs.js";
import { isSpeaking, onSpeakingChange, stopSpeaking } from "../voice.js";
import { toWav, base64 } from "./mic.js";

const SPEECH_RMS = 0.022;
const BARGE_RMS = 0.048;
const SILENCE_RMS = 0.014;
const START_MS = 160;
const BARGE_MS = 220;
const SILENCE_TAIL_MS = 1050;
const MAX_UTTERANCE_MS = 45_000;
const NONE = "This window has no microphone. Open Catbot in your browser for Live Voice.";

export function createLiveVoice({ send, isBusy, stopBusy }) {
  let on = false;
  let muted = false;
  let phase = "off"; // "off" | "listening" | "hearing" | "transcribing" | "thinking" | "speaking" | "muted"
  let stream = null;
  let audioCtx = null;
  let analyser = null;
  let samples = null;
  let recorder = null;
  let parts = [];
  let raf = 0;
  let speechStartAt = 0;
  let loudSince = 0;
  let quietSince = 0;
  let unsubSpeak = null;

  const button = h("button", {
    class: "icon-btn live-voice-btn",
    title: "Live voice chat: hands-free listening with barge-in and fast first words",
    "aria-label": "Live voice chat",
    "aria-pressed": "false",
    onclick: () => (on ? stop() : start()),
  }, "🎙");

  const dot = h("span", { class: "lv-dot" });
  const label = h("span", { class: "lv-status" }, "Live voice off");
  const meterFill = h("span", { class: "lv-fill" });
  const muteBtn = h("button", { class: "btn btn-sm", onclick: toggleMute }, "Mute");
  const endBtn = h("button", { class: "btn btn-sm btn-danger", onclick: () => stop() }, "End");
  const bar = h("div", { class: "live-voice-bar", hidden: true, role: "status", "aria-live": "polite" },
    dot,
    label,
    h("span", { class: "lv-meter", "aria-hidden": "true" }, meterFill),
    muteBtn,
    endBtn);

  function setPhase(next) {
    phase = next;
    bar.dataset.phase = next;
    const words = {
      off: "Live voice off",
      listening: "Listening… speak anytime",
      hearing: "Hearing you…",
      transcribing: "Transcribing…",
      thinking: "Bot thinking… (speak to cut in)",
      speaking: "Speaking… (speak to interrupt)",
      muted: "Mic muted",
    };
    label.textContent = words[next] || next;
  }

  function syncIdlePhase() {
    if (!on) return;
    if (muted) setPhase("muted");
    else if (phase === "hearing" || phase === "transcribing") return;
    else if (isSpeaking()) setPhase("speaking");
    else if (isBusy()) setPhase("thinking");
    else setPhase("listening");
  }

  function toggleMute() {
    if (!on) return;
    muted = !muted;
    muteBtn.textContent = muted ? "Unmute" : "Mute";
    if (muted && recorder?.state === "recording") cancelRecording();
    syncIdlePhase();
  }

  function beginRecording() {
    if (!stream || recorder?.state === "recording") return;
    parts = [];
    try {
      recorder = new MediaRecorder(stream);
    } catch {
      return;
    }
    recorder.ondataavailable = (e) => { if (e.data?.size) parts.push(e.data); };
    recorder.start();
    speechStartAt = performance.now();
    quietSince = 0;
    setPhase("hearing");
  }

  function cancelRecording() {
    if (!recorder || recorder.state !== "recording") return;
    const rec = recorder;
    recorder = null;
    rec.onstop = null;
    try { rec.stop(); } catch { /* ignore */ }
    parts = [];
  }

  function finishRecording() {
    if (!recorder || recorder.state !== "recording") return;
    const rec = recorder;
    recorder = null;
    setPhase("transcribing");
    rec.onstop = async () => {
      const captured = parts;
      parts = [];
      if (!on || !captured.length) { syncIdlePhase(); return; }
      try {
        const wav = await toWav(new Blob(captured, { type: rec.mimeType }));
        const { utterance } = await post("/rpc/v1/voice/transcribe", { wav_base64: await base64(wav), source: "live-voice" });
        const words = utterance?.text?.trim();
        if (words && on) {
          setPhase("thinking");
          await send(words);
        }
      } catch (e) {
        if (on) toast(`Live voice could not transcribe: ${e.message}`, "error");
      }
      if (on) {
        if (phase === "transcribing") setPhase(isSpeaking() ? "speaking" : isBusy() ? "thinking" : "listening");
      }
    };
    try { rec.stop(); } catch { syncIdlePhase(); }
  }

  function tick() {
    if (!on || !analyser || !samples) return;
    analyser.getFloatTimeDomainData(samples);
    let sum = 0;
    for (let i = 0; i < samples.length; i++) sum += samples[i] * samples[i];
    const rms = Math.sqrt(sum / samples.length);
    const pct = Math.min(100, Math.round(rms * 550));
    meterFill.style.width = `${muted ? 0 : pct}%`;

    const now = performance.now();
    if (!muted && phase !== "transcribing") {
      const busyOrSpeaking = isSpeaking() || isBusy();
      if (phase === "hearing") {
        if (rms < SILENCE_RMS) {
          if (!quietSince) quietSince = now;
          else if (now - quietSince >= SILENCE_TAIL_MS) finishRecording();
        } else {
          quietSince = 0;
        }
        if (speechStartAt && now - speechStartAt >= MAX_UTTERANCE_MS) finishRecording();
      } else {
        const threshold = busyOrSpeaking ? BARGE_RMS : SPEECH_RMS;
        const holdMs = busyOrSpeaking ? BARGE_MS : START_MS;
        if (rms >= threshold) {
          if (!loudSince) loudSince = now;
          else if (now - loudSince >= holdMs) {
            loudSince = 0;
            if (busyOrSpeaking) {
              stopSpeaking();
              stopBusy();
            }
            beginRecording();
          }
        } else {
          loudSince = 0;
          syncIdlePhase();
        }
      }
    }
    raf = requestAnimationFrame(tick);
  }

  async function start() {
    if (on) return;
    if (!navigator.mediaDevices?.getUserMedia || !window.MediaRecorder) return void toast(NONE, "error");
    try {
      stream = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      });
    } catch (e) {
      return void toast(
        e.name === "NotFoundError" ? "No microphone is connected."
          : e.name === "NotAllowedError" ? "Catbot may not use the microphone. Allow it and try again."
            : NONE,
        "error",
      );
    }
    audioCtx = new AudioContext();
    const src = audioCtx.createMediaStreamSource(stream);
    analyser = audioCtx.createAnalyser();
    analyser.fftSize = 1024;
    samples = new Float32Array(analyser.fftSize);
    src.connect(analyser);

    on = true;
    muted = false;
    muteBtn.textContent = "Mute";
    button.classList.add("active");
    button.setAttribute("aria-pressed", "true");
    bar.hidden = false;
    unsubSpeak = onSpeakingChange(() => syncIdlePhase());
    syncIdlePhase();
    raf = requestAnimationFrame(tick);
  }

  function stop() {
    if (!on) return;
    on = false;
    cancelAnimationFrame(raf);
    cancelRecording();
    stopSpeaking();
    unsubSpeak?.();
    unsubSpeak = null;
    stream?.getTracks().forEach((t) => t.stop());
    stream = null;
    audioCtx?.close().catch(() => {});
    audioCtx = null;
    analyser = null;
    samples = null;
    button.classList.remove("active");
    button.setAttribute("aria-pressed", "false");
    bar.hidden = true;
    setPhase("off");
  }

  return {
    button,
    bar,
    active: () => on,
    notifyTurnDone: () => syncIdlePhase(),
    stop,
  };
}
