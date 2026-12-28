//! Desktop Pets routes (`/rpc/v1/pets`, `/pets/stage`).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use desktop_pets::PetPrefsPatch;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assembly::AssembledHost;

pub fn home() -> Router<Arc<AssembledHost>> {
    Router::new()
        .route("/rpc/v1/pets", get(get_pets).put(put_prefs))
        .route("/rpc/v1/pets/{bot_id}", patch(toggle_pet))
        .route("/rpc/v1/pets/open/{bot_id}", post(open_pet_chat))
        .route("/pets/stage", get(pet_stage_page))
}

#[derive(Deserialize)]
struct TogglePetReq {
    pet: bool,
}

async fn get_pets(State(host): State<Arc<AssembledHost>>) -> Json<Value> {
    let entries = host.desktop_pets.list();
    let bots = host.chat_hub.list_bots().unwrap_or_default();
    let open_asks = host.approval_desk.open();
    let prefs = host.desktop_pets.prefs();

    let pets: Vec<Value> = entries
        .into_iter()
        .filter_map(|e| {
            let bot = bots.iter().find(|b| b.bot_id == e.bot_id)?;
            let asking = open_asks.iter().any(|a| a.bot_id == bot.bot_id);
            let working = host.turn_runner.bot_busy(&bot.bot_id);
            let mood = if asking {
                "asking"
            } else if working {
                "working"
            } else {
                "idle"
            };
            let status_text = if asking {
                "Waiting for your approval!"
            } else if working {
                "Working on a task..."
            } else {
                "Click to open chat"
            };
            Some(json!({
                "bot_id": bot.bot_id,
                "name": bot.name,
                "color": bot.color,
                "mark": bot.mark,
                "mood": mood,
                "status_text": status_text,
                "scale": e.scale,
            }))
        })
        .collect();

    Json(json!({
        "pets": pets,
        "prefs": prefs,
    }))
}

async fn put_prefs(
    State(host): State<Arc<AssembledHost>>,
    Json(patch): Json<PetPrefsPatch>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let prefs = host
        .desktop_pets
        .update_prefs(patch)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    host.publish("pets.changed", "desktop-pets", json!({ "prefs": prefs }));
    Ok(Json(json!({ "ok": true, "prefs": prefs })))
}

async fn toggle_pet(
    State(host): State<Arc<AssembledHost>>,
    Path(bot_id): Path<String>,
    Json(req): Json<TogglePetReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    host.desktop_pets
        .set_pet(&bot_id, req.pet)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": e.to_string() }))))?;
    host.publish("pets.changed", "desktop-pets", json!({ "bot_id": bot_id, "pet": req.pet }));
    Ok(Json(json!({ "ok": true, "bot_id": bot_id, "pet": req.pet })))
}

async fn open_pet_chat(
    State(host): State<Arc<AssembledHost>>,
    Path(bot_id): Path<String>,
) -> Json<Value> {
    host.publish("pet.open_chat", "desktop-pets", json!({ "bot_id": bot_id }));
    Json(json!({ "ok": true, "bot_id": bot_id }))
}

/// Self-contained lightweight transparent overlay stage for the desktop pet window.
async fn pet_stage_page() -> Html<&'static str> {
    Html(PET_STAGE_HTML)
}

const PET_STAGE_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Catbot V2 Pets</title>
<style>
  html, body {
    margin: 0; padding: 0; width: 100%; height: 100%; overflow: hidden;
    background: transparent; font-family: system-ui, -apple-system, sans-serif;
    user-select: none; color: #e6edf7;
  }
  .stage {
    position: relative; width: 100%; height: 100%;
    display: flex; align-items: flex-end; justify-content: center;
    padding: 0 12px 6px; box-sizing: border-box;
    background: linear-gradient(180deg, rgba(11,15,23,0) 0%, rgba(11,15,23,0.72) 100%);
    border-radius: 16px;
  }
  .pet-row { display: flex; align-items: flex-end; gap: 18px; width: 100%; justify-content: space-evenly; }
  .pet {
    position: relative; display: flex; flex-direction: column; align-items: center;
    cursor: pointer; transition: transform 160ms ease;
    animation: cat-bob 2.6s ease-in-out infinite;
  }
  .pet:hover { transform: translateY(-6px) scale(1.06); }
  .pet.working { animation: cat-hop 0.9s ease-in-out infinite; }
  .pet.asking { animation: cat-hop 0.55s ease-in-out infinite; }
  @keyframes cat-bob { 0%,100% { transform: translateY(0); } 50% { transform: translateY(-3px); } }
  @keyframes cat-hop { 0%,100% { transform: translateY(0); } 50% { transform: translateY(-8px); } }
  .bubble {
    font-size: 11px; font-weight: 600; padding: 3px 8px; border-radius: 999px;
    background: rgba(15, 23, 36, 0.92); border: 1px solid rgba(45, 212, 191, 0.45);
    margin-bottom: 4px; white-space: nowrap; max-width: 150px; overflow: hidden; text-overflow: ellipsis;
    box-shadow: 0 4px 12px rgba(0,0,0,0.4);
  }
  .pet.asking .bubble { border-color: #f59e0b; color: #fde68a; }
  .avatar {
    width: 58px; height: 58px; border-radius: 16px;
    display: flex; align-items: center; justify-content: center;
    background: rgba(17, 25, 39, 0.9); border: 2px solid var(--pet-color, #2dd4bf);
    box-shadow: 0 6px 18px rgba(0,0,0,0.45);
    position: relative; overflow: hidden;
  }
  .avatar img { width: 52px; height: 52px; object-fit: contain; pointer-events: none; }
  .name { font-size: 11px; font-weight: 700; margin-top: 3px; text-shadow: 0 1px 4px #000; }
  .empty { font-size: 12px; opacity: 0.78; padding: 14px; text-align: center; }
</style>
</head>
<body>
<div class="stage"><div id="row" class="pet-row"></div></div>
<script>
const row = document.getElementById("row");
async function refresh() {
  try {
    const r = await fetch("/rpc/v1/pets");
    if (!r.ok) return;
    const data = await r.json();
    const pets = data.pets || [];
    const showBubbles = data.prefs?.show_status_bubbles !== false;
    row.textContent = "";
    if (!pets.length) {
      const empty = document.createElement("div");
      empty.className = "empty";
      empty.textContent = "No desktop pets selected. Enable bots in Settings -> Appearance & App.";
      row.appendChild(empty);
      return;
    }
    for (const p of pets) {
      const el = document.createElement("div");
      el.className = "pet " + (p.mood || "idle");
      el.style.setProperty("--pet-color", p.color || "#2dd4bf");
      el.title = p.name + " — " + (p.status_text || "Click to chat");
      el.onclick = () => fetch("/rpc/v1/pets/open/" + encodeURIComponent(p.bot_id), { method: "POST" });
      if (showBubbles && (p.mood === "asking" || p.mood === "working")) {
        const b = document.createElement("div");
        b.className = "bubble";
        b.textContent = p.mood === "asking" ? "Needs approval!" : "Working...";
        el.appendChild(b);
      }
      const av = document.createElement("div");
      av.className = "avatar";
      const img = document.createElement("img");
      img.src = p.mark === "dog" ? "/assets/marks/dog/marklife_head_base_64.png" : "/assets/marks/marklife_head_base_64.png";
      img.alt = p.name;
      av.appendChild(img);
      const nm = document.createElement("div");
      nm.className = "name";
      nm.textContent = p.name;
      el.append(av, nm);
      row.appendChild(el);
    }
  } catch {}
}
refresh();
const es = new EventSource("/stream/v1/events");
for (const ev of ["pets.changed", "turn.started", "turn.finished", "ask.opened", "ask.closed"]) {
  es.addEventListener(ev, refresh);
}
</script>
</body>
</html>
"##;
