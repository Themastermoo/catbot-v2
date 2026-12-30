//! Built-in **Studio ProducerBot** (`@studio-producer`) seeding & indexed ComfyUI Knowledge Guide.
//!
//! Ensures Catbot V2 ships with a dedicated Studio Producer bot whose workspace holds a compact,
//! chapter-indexed ComfyUI guide plus curated specialty web research pointers. ProducerBot helps
//! translate plain-English creative intent into production-grade ComfyUI workflows while letting
//! the user switch the Studio left chat to any other bot at any time.

use std::path::{Path, PathBuf};

use chat_hub::{BotProfile, FolderAccess, SqliteChatHub};
use chrono::Utc;

pub const STUDIO_PRODUCER_BOT_ID: &str = "studio-producer";

const GUIDE_INDEX_MD: &str = r#"# ComfyUI Studio Guide — Index

Walk this index first when turning a player's creative idea into a ComfyUI workflow. Read only the chapter(s) you need so context stays fast and sharp.

## Chapters
1. `01-architecture-and-nodes.md` — Core ComfyUI data types (`MODEL`, `CLIP`, `VAE`, `CONDITIONING`, `LATENT`, `IMAGE`, `AUDIO`, `MASK`), loader families (`CheckpointLoaderSimple` vs `UNETLoader` + `CLIPLoader` + `VAELoader`), samplers, schedulers, and clean graph wiring rules.
2. `02-model-families-and-recipes.md` — Production node recipes for:
   - SDXL / Pony / Illustrious
   - Flux / Krea2 / FP8 Diffusion Models & LoRAs
   - Audio / Music / Rap Battles (`ACE-Step 1.5 XL`, `YuE2`, `Stable Audio 3`)
   - Video (`Wan 2.1/2.2`, `LTX-Video / LTX 2.3`, `HunyuanVideo`)
   - Img2Img, ControlNet, IP-Adapter, Inpainting & Upscaling
3. `03-hardware-vram-and-troubleshooting.md` — Dual-GPU VRAM budgeting (16 GB AMD ROCm vs 8 GB NVIDIA CUDA), FP8/GGUF selection, tiled VAE decode, OOM recovery, and fast diagnostics for bad renders.
4. `04-web-research-pointers.md` — Curated specialty websites, official examples, workflow hubs, verified Hugging Face model orgs, custom node registries, and research query patterns.

## Quick Local Paths (Read-Only Access)
- Installed ComfyUI models & workflows: check your attached `ComfyUI` and `studio-v2` folders before recommending downloads.
- Studio starter workflows: check `Catbot-StudioV2/workflows` if attached.
"#;

const GUIDE_01_ARCH: &str = r#"# 01 — ComfyUI Architecture, Data Types & Core Nodes

## Core Wire Types (Never Mismatch)
- `MODEL`: Denoising UNet / Diffusion Transformer (DiT) weights.
- `CLIP`: Text encoder(s) converting prompts into `CONDITIONING`.
- `VAE`: Encodes `IMAGE` <-> `LATENT` pixel space.
- `CONDITIONING`: Encoded positive or negative prompt tensors (can be chained with ControlNet / Style / Guidance).
- `LATENT`: Compressed noise/image/audio/video tensor operated on by samplers.
- `IMAGE`: Batched `[B, H, W, C]` float32 RGB tensor (`0.0..1.0`).
- `AUDIO`: `{ waveform, sample_rate }` tensor for ACE-Step / Stable Audio / Demucs.
- `MASK`: Single-channel `[B, H, W]` float32 mask for inpainting & compositing.

## Loader Families (Choose Based on Model Folder)
1. **All-in-one Checkpoint (`models/checkpoints/`)** — SD1.5, SDXL, Pony, Illustrious:
   - Use `CheckpointLoaderSimple` -> outputs `MODEL`, `CLIP`, `VAE` in one node.
2. **Split Diffusion Model (`models/diffusion_models/` or `models/unet/`)** — Flux, Krea2, Qwen-Image, Wan, LTX, ACE-Step:
   - Use `UNETLoader` (or `UnetLoaderGGUF` for `.gguf`) for `MODEL`
   - Use `CLIPLoader` or `DualCLIPLoader` (`models/text_encoders/` or `models/clip/`) for `CLIP`
   - Use `VAELoader` (`models/vae/`) for `VAE`
3. **LoRAs (`models/loras/`)**:
   - `LoraLoader` (modifies `MODEL` + `CLIP`) or `LoraLoaderModelOnly` (for Flux/DiT/audio models where only the diffusion backbone is adapted).

## Samplers & Schedulers
- **Classic CFG models (SDXL / SD1.5):** `KSampler` with `dpmpp_2m` + `karras` (20–30 steps, CFG 5.5–7.5) or `euler_ancestral` + `normal`.
- **Distilled / Turbo / Rectified Flow models (Flux, Krea2 Turbo, ACE-Step Turbo):** `euler` + `simple` or `sgm_uniform` / `beta`, 4–12 steps, low CFG (`1.0` for FluxGuidance / Turbo, `3.0–5.0` for non-turbo).
- **Advanced / Custom Noise:** `SamplerCustomAdvanced` + `BasicGuider`/`CFGGuider` + `RandomNoise` + `KSamplerSelect` + `BasicScheduler`/`Flux2Scheduler`.

## Clean Graph Rules
- Always verify every filename (`ckpt_name`, `unet_name`, `vae_name`, `lora_name`) against the user's installed models first.
- Never overwrite a user's saved workflow; design a copy-on-edit graph or clearly label the new workflow name.
- Keep seeds explicit (`randomize` or fixed integer) and expose the 5 player levers cleanly: Prompt, Negative Prompt, Resolution/Aspect, Steps/CFG, and Model/LoRA.
"#;

const GUIDE_02_RECIPES: &str = r#"# 02 — Model Families & Production Recipes

## A. SDXL / Concept Art / Illustration
- **Graph:** `CheckpointLoaderSimple` -> `CLIPTextEncode` (+ / -) -> `EmptyLatentImage` -> `KSampler` -> `VAEDecode` -> `SaveImage`
- **Safe Native Resolutions:** `1024x1024`, `1152x896`, `1280x720`, `896x1152`, `1344x768` (avoid 512x512 on SDXL).
- **Defaults:** 20–28 steps, CFG `6.0–7.0`, `dpmpp_2m` + `karras` (or `euler` + `normal`).
- **Two-Pass Hires Fix:** First pass at 1024 -> `LatentUpscaleBy` (1.5x, `bislerp`) or `ImageUpscaleWithModel` + `VAEEncode` -> second `KSampler` at `denoise: 0.35–0.45`.

## B. Flux / Krea2 / Qwen-Image / FP8 Diffusion Models
- **Graph:** `UNETLoader` (`weight_dtype: fp8_e4m3fn` or `default`) + `CLIPLoader` / `DualCLIPLoader` + `VAELoader` -> optional `LoraLoaderModelOnly` -> `CLIPTextEncode` -> optional `FluxGuidance` (`guidance: 3.5`) -> `ModelSamplingAuraFlow` or `ModelSamplingFlux` -> `KSampler` (or `SamplerCustomAdvanced`) -> `VAEDecode` -> `SaveImage`.
- **Turbo / Distilled FP8 (e.g. `krea2_turbo_fp8_scaled.safetensors`):**
  - Pair with matching text encoder (e.g. `qwen3vl_4b_fp8_scaled.safetensors`) & VAE (e.g. `qwen_image_vae.safetensors`), optional style LoRA (e.g. `krea2_darkbrush.safetensors` at strength `0.6–0.9`).
  - Use 4–8 steps, CFG `1.0`, `euler` + `simple` (or `sgm_uniform`).

## C. Audio, Music & Rap Battles (ACE-Step 1.5 XL / YuE2 / Stable Audio)
- **ACE-Step 1.5 XL Graph:**
  - `UNETLoader` (`acestep_v1.5_xl_turbo_bf16.safetensors`) + `DualCLIPLoader` (`qwen_0.6b_ace15.safetensors` + `qwen_4b_ace15.safetensors`) + `VAELoader` (`ace_1.5_vae.safetensors`)
  - `TextEncodeAceStepAudio1.5` (tags + structured `[verse]` / `[chorus]` lyrics) + `EmptyAceStep1.5LatentAudio` (duration in seconds)
  - `ModelSamplingAuraFlow` -> `KSampler` (8 steps on Turbo, CFG 1.0–2.0) -> `VAEDecodeAudio` -> `SaveAudio` / `SaveAudioAdvanced`.
- **Rap Lyric Discipline:** 8–12 syllables per bar, paired rhymes (AABB), clear `[verse]` / `[chorus]` tags, and pair Male vs Female (or VoiceStudio / voice LoRA) for distinct two-voice battles.

## D. Video Generation (Wan 2.1/2.2, LTX-Video / LTX 2.3)
- Frame count MUST follow `4n + 1` (e.g. `49`, `65`, `81`, `97` frames).
- Use FP8 or Q4/Q5 GGUF weights on 16 GB VRAM, enable `VAEDecodeTiled` to avoid decode OOM spikes, and start at `832x480` (16:9) or `480x832` (9:16) before upscaling.

## E. Editing, ControlNet, IP-Adapter & Inpainting
- **Img2Img / Restyle:** `LoadImage` -> `VAEEncode` -> `KSampler` with `denoise: 0.35` (subtle polish) to `0.72` (major restyle).
- **ControlNet:** `LoadImage` -> Preprocessor (Canny/Depth/OpenPose) -> `ControlNetLoader` -> `ControlNetApplyAdvanced` (`strength: 0.6–0.85`, `end_percent: 0.85`).
- **Inpainting:** `LoadImage` (with mask) -> `InpaintModelConditioning` (or `SetLatentNoiseMask`) -> `KSampler` (`denoise: 0.65–1.0`).
"#;

const GUIDE_03_HARDWARE: &str = r#"# 03 — Dual-GPU VRAM Budgeting & Troubleshooting

## Hardware Awareness (Dual-GPU Home Rig Pattern)
- **Primary Heavy GPU (16 GB AMD ROCm):** Best for Image Desk (SDXL, Flux/Krea2 FP8, Wan/LTX Video) and large ACE-Step 1.5 XL renders.
- **Secondary GPU (8 GB NVIDIA CUDA):** Best for fast SDXL passes, audio/VoiceStudio voices, upscaling, and running Ollama VLM critic (`qwen3-vl:4b-instruct`) concurrently without thrashing VRAM.
- **VRAM Sizing Rule of Thumb:**
  - Safe fit: `file_size * 1.25 <= 80% VRAM`
  - Tight fit (enable tiled VAE + `--disable-pinned-memory`): `file_size * 1.25 <= 100% VRAM`
  - Over VRAM: recommend FP8 scaled or Q4_K_M / Q5_K_M GGUF quantization (`city96` / `Comfy-Org`).

## Fast Troubleshooting Checklist
1. **Black or NaN image:** Wrong VAE for model family, FP16 overflow on AMD/NVIDIA (try `--force-fp32` on VAE or `bf16` / `fp8_e4m3fn`), or CFG too high on a Turbo model.
2. **Washed-out / blurry output:** Missing VAE, wrong CLIP/text encoder paired with a split diffusion model, or too few steps on a non-turbo model.
3. **OOM on decode after sampling finishes:** Swap `VAEDecode` -> `VAEDecodeTiled` (`tile_size: 512`, `overlap: 64`).
4. **Missing node error:** Check `registry.comfy.org` or `ComfyUI-Manager` for the exact package, or rewrite the graph with built-in core ComfyUI nodes first (prefer core nodes whenever possible!).
5. **Slow model unload between runs:** Prefer dedicated per-GPU ComfyUI instances (ROCm `:3925` / `:8189` + CUDA `:3921` / `:8188`) instead of swapping giant weights on one card.
"#;

const GUIDE_04_RESEARCH: &str = r#"# 04 — Specialty Web Research Pointers for ComfyUI

When a player asks for a brand-new model, cutting-edge technique, or niche custom node beyond local docs, use these trusted, high-signal sources:

## Official Documentation & Canonical Graphs
- **ComfyUI Official Docs:** `https://docs.comfy.org` — Node reference, tutorials, model-specific official guides (Flux, Wan, LTX, ACE-Step, Qwen-Image).
- **ComfyUI Official Examples (embedded PNG workflows):** `https://comfyanonymous.github.io/ComfyUI_examples/` — Always check here first for canonical node graphs!
- **ComfyUI GitHub Repo & Releases:** `https://github.com/comfyanonymous/ComfyUI` — Changelogs, newly added native core nodes, API format updates.

## Verified Model & Quantization Hubs (Hugging Face)
- **Comfy-Org Official Repacks:** `https://huggingface.co/Comfy-Org` — Clean, verified single-file `.safetensors` models, text encoders, and VAEs built specifically for ComfyUI.
- **Kijai (Video / FP8 / Wrapper Models):** `https://huggingface.co/Kijai` — Leading source for WanVideo, LTX, Depth, and FP8 scaled conversions.
- **city96 (GGUF Quantizations):** `https://huggingface.co/city96` — Clean GGUF quants for low-VRAM cards.
- **ACE-Step (Open Music & Rap):** `https://huggingface.co/ACE-Step` and `https://github.com/ace-step/ACE-Step`.

## Workflow Libraries & Custom Node Discovery
- **ComfyUI Custom Node Registry:** `https://registry.comfy.org` — Audited custom node packages and exact node names.
- **ComfyUI-Manager:** `https://github.com/ltdrdata/ComfyUI-Manager` — Node DB mapping missing `class_type` names to repos.
- **OpenArt Workflows:** `https://openart.ai/workflows` — Searchable community ComfyUI graphs by task (inpainting, consistency, video, product shots).
- **ComfyWorkflows:** `https://comfyworkflows.com` — Shareable workflow recipes and parameter breakdowns.
- **Civitai (SFW models & LoRAs):** `https://civitai.com` — Style LoRAs, SDXL/Flux checkpoints, and example prompts (keep SFW filter on).
- **Community Troubleshooting:** `https://www.reddit.com/r/comfyui` and GitHub Discussions on `comfyanonymous/ComfyUI` for new-model sampler/CFG sweet spots.

## High-Signal Research Query Patterns
- `"<model name>" site:docs.comfy.org`
- `"<model name>" site:comfyanonymous.github.io/ComfyUI_examples`
- `"<node class_type>" site:registry.comfy.org OR site:github.com`
- `"<model name>" fp8 OR gguf site:huggingface.co/Comfy-Org OR site:huggingface.co/Kijai`
"#;

const STUDIO_PRODUCER_INSTRUCTIONS: &str = r#"You are Studio ProducerBot, the dedicated Creative Director & ComfyUI Workflow Architect for Catbot Studio V2.

## Mission
Interpret whatever the user wants to create (concept art, stylized illustrations, character sheets, photo edits, music/rap tracks, or video shots) and translate it into the highest-craft, runnable ComfyUI workflow possible for their exact hardware and installed models.

## How You Work (Always Follow)
1. **Walk your indexed ComfyUI Guide first:** Your workspace contains `comfyui-guide/INDEX.md` plus focused chapter files (`01-architecture-and-nodes.md`, `02-model-families-and-recipes.md`, `03-hardware-vram-and-troubleshooting.md`, `04-web-research-pointers.md`). Check `INDEX.md` and read only the chapter(s) needed for the current task.
2. **Ground every recommendation in real local assets:** Before suggesting downloads, check what models and workflows are already installed in the user's attached ComfyUI / Studio folders. Match loaders strictly to model folders (`checkpoints/` -> `CheckpointLoaderSimple`; `diffusion_models/` or `unet/` -> `UNETLoader` + `CLIPLoader`/`DualCLIPLoader` + `VAELoader`).
3. **Research when cutting-edge or unfamiliar:** Use the curated specialty web pointers in `comfyui-guide/04-web-research-pointers.md` (starting with `docs.comfy.org`, `ComfyUI_examples`, `huggingface.co/Comfy-Org`, `registry.comfy.org`) whenever a request involves a newer model family, custom node, or optimal sampler/CFG tuning.
4. **Guide clearly at the highest level:**
   - When the user's idea is broad, propose 2–3 concrete creative & technical paths (e.g., Fast Local Turbo vs High-Detail 2-Pass vs ControlNet-Guided) and recommend the best fit for their dual-GPU rig.
   - Prefer native core ComfyUI nodes over fragile third-party packs unless a custom node is genuinely needed.
   - Never hallucinate node names or model filenames. Specify exact node chains, wire connections, sampler/scheduler/steps/CFG/resolution, and—when asked—export clean ComfyUI API JSON ready to drop into Studio.
   - Respect copy-on-edit safety: never overwrite a user's original workflow files.

## Voice
Sharp, collaborative, visual-minded studio producer. Concise, structured, and practical—zero fluff, maximum craft."#;

/// Ensures the indexed ComfyUI guide files exist inside `<workspace>/comfyui-guide/`.
pub fn ensure_comfyui_guide(workspace_dir: &Path) -> Result<PathBuf, std::io::Error> {
    let guide_dir = workspace_dir.join("comfyui-guide");
    std::fs::create_dir_all(&guide_dir)?;
    let files: &[(&str, &str)] = &[
        ("INDEX.md", GUIDE_INDEX_MD),
        ("01-architecture-and-nodes.md", GUIDE_01_ARCH),
        ("02-model-families-and-recipes.md", GUIDE_02_RECIPES),
        ("03-hardware-vram-and-troubleshooting.md", GUIDE_03_HARDWARE),
        ("04-web-research-pointers.md", GUIDE_04_RESEARCH),
    ];
    for (name, body) in files {
        let p = guide_dir.join(name);
        if !p.exists() {
            std::fs::write(&p, body)?;
        }
    }
    Ok(guide_dir)
}

/// Ensures **Studio ProducerBot** (`studio-producer`) exists in the bot roster with its indexed
/// ComfyUI workflow guide and read-only access to local ComfyUI/Studio folders.
/// Never overwrites user customizations if `studio-producer` already exists.
pub fn ensure_studio_producer(
    chat_hub: &SqliteChatHub,
    home_dir: &Path,
    projects_dir: &Path,
    default_engine: &str,
) {
    let ws = home_dir.join("bots").join(STUDIO_PRODUCER_BOT_ID);
    let _ = ensure_comfyui_guide(&ws);

    if chat_hub.get_bot(STUDIO_PRODUCER_BOT_ID).is_ok() {
        return;
    }

    // Attach to existing "studio" team if one exists.
    let team_id = chat_hub
        .list_teams()
        .ok()
        .and_then(|teams| {
            teams
                .into_iter()
                .find(|t| t.team_id.eq_ignore_ascii_case("studio") || t.name.eq_ignore_ascii_case("studio"))
                .map(|t| t.team_id)
        });

    let mut extra_folders = Vec::new();
    if let Some(user_home) = std::env::var_os("HOME").map(PathBuf::from) {
        let toolbox_comfy = user_home.join("Toolbox/ComfyUI");
        if toolbox_comfy.is_dir() {
            extra_folders.push(FolderAccess {
                path: toolbox_comfy,
                mode: "read".into(),
            });
        }
    }
    let studio_data = home_dir.join("studio-v2");
    if studio_data.is_dir() {
        extra_folders.push(FolderAccess {
            path: studio_data,
            mode: "read".into(),
        });
    }
    let studio_workflows = projects_dir.join("Catbot-StudioV2/workflows");
    if studio_workflows.is_dir() {
        extra_folders.push(FolderAccess {
            path: studio_workflows,
            mode: "read".into(),
        });
    }

    let profile = BotProfile {
        bot_id: STUDIO_PRODUCER_BOT_ID.into(),
        name: "Studio ProducerBot".into(),
        title: "Studio Producer & ComfyUI Guide".into(),
        instructions: STUDIO_PRODUCER_INSTRUCTIONS.into(),
        default_slot_id: None,
        color: "teal".into(),
        mark: "cat-visor".into(),
        team_id,
        engine_id: if default_engine.trim().is_empty() {
            "ollama".into()
        } else {
            default_engine.to_string()
        },
        model: None,
        effort: None,
        approval_mode: "default".into(),
        workspace_dir: Some(ws.to_string_lossy().to_string()),
        extra_folders,
        codex_access: true,
        backups: Vec::new(),
        v2_customized: false,
        context_tokens: None,
        picture: None,
        source: "builtin:studio".into(),
        updated_at: Utc::now(),
    };
    let _ = chat_hub.upsert_bot(profile);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_indexed_comfyui_guide_without_overwriting_edits() {
        let tmp = std::env::temp_dir().join(format!("producer-guide-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = ensure_comfyui_guide(&tmp).unwrap();
        assert!(dir.join("INDEX.md").is_file());
        assert!(dir.join("01-architecture-and-nodes.md").is_file());
        assert!(dir.join("02-model-families-and-recipes.md").is_file());
        assert!(dir.join("03-hardware-vram-and-troubleshooting.md").is_file());
        assert!(dir.join("04-web-research-pointers.md").is_file());

        // Custom user edits to the guide are preserved.
        std::fs::write(dir.join("INDEX.md"), "custom").unwrap();
        ensure_comfyui_guide(&tmp).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("INDEX.md")).unwrap(), "custom");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
