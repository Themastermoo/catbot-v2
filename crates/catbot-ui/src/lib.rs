//! Catbot V2's page (`ui-shell`, `artifact-stage`): plain ES modules, styles and pictures, built
//! into the app. No build step, nothing from the internet.
//!
//! - [`index`]: the page. Its files are under `/assets/v-<version>/`, and the version is made from
//!   the files themselves, so an updated app never runs an old one's scripts.
//! - [`asset`]: one file by its path, with its type and how long it may be kept.
//! - [`PAGE_CSP`]: what the page may load. Scripts and styles come from these files only, so words
//!   that slipped into the page as HTML would still do nothing.

use std::sync::OnceLock;

/// The Stage's frames are `/pages/{slug}` at the same address, each closed by its own sandbox.
pub const PAGE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; media-src 'self' data: blob:; connect-src 'self'; frame-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";

const INDEX: &str = include_str!("../assets/index.html");

macro_rules! files {
    ($($path:literal),* $(,)?) => { &[$(($path, include_bytes!(concat!("../assets/", $path)) as &[u8])),*] };
}

/// Scripts and styles. A test holds this list against the folder.
const FILES: &[(&str, &[u8])] = files![
    "style.css", "parts.css", "mascots.css", "mobile.css",
    "js/api.js", "js/asks.js", "js/assets_view.js", "js/board.js", "js/board_model.js", "js/bot_store.js", "js/bots.js",
    "js/chief.js", "js/cloud_drives.js", "js/dialogs.js", "js/dock.js", "js/docking.js", "js/dom.js", "js/events.js", "js/firefox.js", "js/gpus.js", "js/inbox.js",
    "js/main.js", "js/mascot_life.js", "js/mascots.js", "js/mobile.js", "js/modules.js", "js/pairing.js", "js/pdfs.js", "js/projects.js", "js/stage.js", "js/store.js", "js/studio_mode.js",
    "js/team_menus.js", "js/theme.js", "js/tooltips.js", "js/tour.js", "js/turns.js", "js/voice.js", "js/words.js",
    "js/chat/attach.js", "js/chat/bot_chat.js", "js/chat/changes.js", "js/chat/composer.js", "js/chat/context.js",
    "js/chat/drafts.js", "js/chat/later.js", "js/chat/live_voice.js", "js/chat/markdown.js", "js/chat/messages.js", "js/chat/mic.js",
    "js/chat/step_words.js", "js/chat/steps.js", "js/chat/suggest.js", "js/chat/team_chat.js", "js/chat/threads.js",
    "js/panels/apps.js", "js/panels/bursts.js", "js/panels/bot_settings.js", "js/panels/chief_settings.js", "js/panels/connections.js",
    "js/panels/email.js", "js/panels/engines.js", "js/panels/expansions.js", "js/panels/handoffs.js", "js/panels/local_models.js", "js/panels/looks.js", "js/panels/notes.js",
    "js/panels/model_menu.js", "js/panels/parts.js", "js/panels/recovery.js", "js/panels/sandbox.js", "js/panels/schedules.js", "js/panels/skills.js", "js/panels/system.js",
    "js/panels/tasks.js", "js/panels/teammap.js", "js/panels/triggers.js", "js/panels/usage.js", "js/panels/window.js",
];

/// The rendered robot cat and robot dog: base, mask and gloss strips at 64 and 256 pixels.
const MARKS: &[(&str, &[u8])] = files![
    "marks/marklife_head_base_64.png", "marks/marklife_head_mask_64.png", "marks/marklife_head_gloss_64.png",
    "marks/marklife_head_base_256.png", "marks/marklife_head_mask_256.png", "marks/marklife_head_gloss_256.png",
    "marks/marklife_full_base_64.png", "marks/marklife_full_mask_64.png", "marks/marklife_full_gloss_64.png",
    "marks/marklife_full_base_256.png", "marks/marklife_full_mask_256.png", "marks/marklife_full_gloss_256.png",
    "marks/dog/marklife_head_base_64.png", "marks/dog/marklife_head_mask_64.png", "marks/dog/marklife_head_gloss_64.png",
    "marks/dog/marklife_head_base_256.png", "marks/dog/marklife_head_mask_256.png", "marks/dog/marklife_head_gloss_256.png",
    "marks/dog/marklife_full_base_64.png", "marks/dog/marklife_full_mask_64.png", "marks/dog/marklife_full_gloss_64.png",
    "marks/dog/marklife_full_base_256.png", "marks/dog/marklife_full_mask_256.png", "marks/dog/marklife_full_gloss_256.png",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub bytes: &'static [u8],
    pub content_type: &'static str,
    pub cache_control: &'static str,
}

/// Changes when any script, style or the page itself changes.
pub fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        // FNV-1a: short, and the same on every computer. It names files; it protects nothing.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let all = FILES.iter().flat_map(|(path, bytes)| [path.as_bytes(), bytes]).chain([INDEX.as_bytes()]);
        for byte in all.flat_map(|part| part.iter().chain(&[0])) {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    })
}

/// The page, pointing at this version's files.
pub fn index() -> &'static str {
    static PAGE: OnceLock<String> = OnceLock::new();
    PAGE.get_or_init(|| INDEX.replace("{{v}}", version()))
}

fn find(list: &'static [(&str, &[u8])], path: &str) -> Option<&'static [u8]> {
    list.iter().find(|(p, _)| *p == path).map(|(_, bytes)| *bytes)
}

/// The file at `/assets/<path>`: `v-<version>/js/main.js`, `marks/...png` or `version.json`.
/// Another version's path is not found: files of two versions must not meet in one page.
pub fn asset(path: &str) -> Option<Asset> {
    if path == "version.json" {
        static SAID: OnceLock<String> = OnceLock::new();
        let said = SAID.get_or_init(|| format!("{{\"version\":\"{}\"}}", version()));
        return Some(Asset { bytes: said.as_bytes(), content_type: "application/json", cache_control: "no-store" });
    }
    if let Some(bytes) = find(MARKS, path) {
        return Some(Asset { bytes, content_type: "image/png", cache_control: "public, max-age=86400" });
    }
    let file = path.strip_prefix("v-")?.strip_prefix(version())?.strip_prefix('/')?;
    let content_type = if file.ends_with(".js") { "text/javascript; charset=utf-8" } else { "text/css; charset=utf-8" };
    find(FILES, file).map(|bytes| Asset { bytes, content_type, cache_control: "public, max-age=31536000, immutable" })
}

/// Contract identifier matching `stage-port`.
pub fn stage_contract() -> &'static str {
    stage_port::STAGE_CONTRACT
}
