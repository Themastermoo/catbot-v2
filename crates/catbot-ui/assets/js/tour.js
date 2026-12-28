// Interactive first-run guided tour for Catbot V2.
import { h, fill } from "./dom.js";
import { openDialog } from "./dialogs.js";

const TOUR_KEY = "catbot_v2_tour_seen_v1";

const STEPS = [
  {
    title: "Welcome to Catbot V2",
    body: "Catbot V2 is your modular, local-first AI team workspace. Every card on the board can be opened, closed, dragged, stacked, or resized.",
  },
  {
    title: "Chief of Staff & Teams",
    body: "Your Chief of Staff sits up top, and Teams & Bots sit on the left. Click any team header to open its shared Team Chat, or open the team menu for its shared Team Note and Team Files.",
  },
  {
    title: "Bot Chat & Live Voice",
    body: "Message any bot across Ollama, Claude Code, Codex, Gemini, OpenRouter, or ACP engines. Click the microphone button for hands-free Live Voice Chat with automatic barge-in.",
  },
  {
    title: "Projects & 2x2 Folder Tiles",
    body: "The Projects card mirrors your ~/Projects folder. Click any folder tile to expand it in-place, assign bots or teams, or hide folders you do not want to see.",
  },
  {
    title: "Catbot | Studio Switch",
    body: "Use the Catbot | Studio toggle in the top-left to part the digital doors and open Catbot Studio V2 (ComfyUI + Local VLM) right beside Bot Chat.",
  },
  {
    title: "Phone Companion & Rollback Safety",
    body: "Pair your Android phone or Work PC from the Remote card. Anytime you want to snapshot, roll back, or replay this tour, open Settings -> Updates & Recovery.",
  },
];

export function startTour(force = false) {
  if (!force && localStorage.getItem(TOUR_KEY) === "1") return;
  let idx = 0;
  const heading = h("h3", { class: "tour-head" });
  const copy = h("p", { class: "dialog-words" });
  const counter = h("span", { class: "mono" });
  const backBtn = h("button", { type: "button", class: "btn btn-sm" }, "← Back");
  const nextBtn = h("button", { type: "button", class: "btn btn-sm btn-accent" }, "Next →");

  let dialog = null;
  const finish = () => {
    localStorage.setItem(TOUR_KEY, "1");
    dialog?.close();
  };

  const draw = () => {
    const step = STEPS[idx];
    heading.textContent = step.title;
    copy.textContent = step.body;
    counter.textContent = `Step ${idx + 1} of ${STEPS.length}`;
    backBtn.disabled = idx === 0;
    nextBtn.textContent = idx === STEPS.length - 1 ? "Done" : "Next →";
  };

  backBtn.onclick = () => { if (idx > 0) { idx -= 1; draw(); } };
  nextBtn.onclick = () => { if (idx < STEPS.length - 1) { idx += 1; draw(); } else finish(); };

  draw();
  dialog = openDialog({
    title: "Catbot V2 Guided Tour",
    onClose: () => localStorage.setItem(TOUR_KEY, "1"),
    body: [
      heading,
      copy,
      h("div", { class: "card-row" },
        counter,
        h("div", { class: "modal-actions" },
          h("button", { type: "button", class: "btn btn-sm", onclick: finish }, "Skip"),
          backBtn,
          nextBtn)),
    ],
  });
}

export function maybeStartFirstRunTour(botCount) {
  if (localStorage.getItem(TOUR_KEY) === "1") return;
  if (botCount === 0) startTour(false);
  else localStorage.setItem(TOUR_KEY, "1");
}
