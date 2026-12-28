# Catbot V2

A **Local-Model-First**, modular Rust team-of-bots platform built on the **Foundation + Modular Rust Bricks** architecture.

## Architecture

Catbot V2 separates a thin host **Foundation** from independent, versioned **Rust + SQL Bricks**, and connects out-of-process **Studio Expansions** over a loopback (`127.0.0.1`) license firewall.

| Layer | Path | Purpose |
|---|---|---|
| **Foundation** | `foundation/catbot-foundation` | Startup, brick registry (dependency & cycle checks), typed event bus, and graceful shutdown. Zero feature business logic. |
| **Shared Bricks (`Apache-2.0`)** | `bricks/sql-ledger` | WAL SQLite pool and per-block `(block_id, revision)` transactional migration ledger. |
| | `bricks/infer-port` | `infer.turn/v1` traits for local and cloud inference, VLM calls, grammar constraints, and token budgets. |
| | `bricks/gpu-lease` | `gpu.lease/v1` dual-GPU VRAM scheduler, lease claims, and preemption coordination. |
| | `bricks/team-port` | `team.envelope/v1` and `team.blackboard/v1` typed cross-bot delegation and shared plans. |
| | `bricks/approval-port` | `approval.check/v1` turn-scoped and budgeted-run approvals plus untrusted-input fencing. |
| | `bricks/asset-bus` | `asset.exchange/v1` SHA-256 verified cross-studio artifact catalog (`.png`, `.wav`, `.glb`, `.blend`, `.step`, `.stl`, workflows). |
| | `bricks/comfy-graph` | `comfy.graph/v1` deterministic ComfyUI graph validator and copy-on-edit helper. |
| | `bricks/catbot-connector-sdk` | `expansion.v2` out-of-process expansion manifest (`expansion.toml`), loopback headers, and tool contracts. |
| | `bricks/project-port` | `project.workspace/v1` and `project.tasks/v1` native Save/Open Projects, checkbox multi-bot/team ownership, in-project tasks, and user-standard Markdown doc profiles. |
| | `bricks/stage-port` | `stage.embed/v1` and `ui.layout/v1` active right-hand Artifact/Simulator/Game Stage, sandbox guards, and swappable/resizable 3-panel workspace layout. |
| **Core Bricks (`Apache-2.0`)** | `bricks/local-infer` | Managed `llama-server`/Ollama/LM Studio adapters, dual-GPU VRAM leasing, deterministic KV-cache cuts, grammar tool calls, and local utility tier. |
| | `bricks/project-hub` | Persistent SQLite `project` block: Save/Open Projects, `.catbot-project.toml` + user-standard Markdown docs, checkbox ownership, and tasks. |
| | `bricks/approval-gate` | Persistent SQLite `approval` block: fail-closed rules, turn-scoped and budgeted-run grants, and trigger-protected append-only audit log. |
| | `bricks/memory-index` | Pure-Rust Markdown indexer + SQLite FTS5 `memory` block with private-bot and shared-team bank ACLs and compact folder maps. |
| | `bricks/workspace-tools` | Path-confined file ops, zero-nag thread attachment reads, `bot.tools/v1` file and command tools, and checkpoints with undo in Catbot's own store (never the folder's own git). |
| | `bricks/agent-team` | Persistent SQLite `team` block: typed envelopes, scoped blackboard, versioned room plans, concurrent hand-offs, steering, `/btw`, and unified Inbox. |
| | `bricks/skills-runner` | Persistent SQLite `skills` block: resumable Script Skill Burgers, `wrap-api` HTTP-to-MCP generator, and Skill Finder with batched approval. |
| | `bricks/connector-host` | Persistent SQLite `connector` block: `expansion.v2` registry, hashed loopback tokens & instant revocation, GPU lease brokering, and SHA-256 verified cross-studio Asset Bus catalog. |
| | `bricks/voice-port` | `voice.stream/v1` contract for Silero VAD, Whisper STT, Kokoro/Piper TTS, and "Show and Tell" voice+pointer utterances. |
| | `bricks/voice-engine` | Persistent SQLite `voice` block (`voice.engine/v1`): low-latency UTF-8 safe clause chunking, instant barge-in `AtomicBool` cancellation, Kokoro/Piper TTS & Whisper STT adapters, V1 voice-dir probing, pure-Rust WAV fallback, and Show-and-Tell capture. |
| | `bricks/computer-drive` | Local Skydive (`drive.session/v1`, `drive.perceive/v1`, `drive.actuate/v1`): OS-thread `AtomicBool` kill switch, `[safety].blocked_apps` blacklist, fractional DPI scaling, dirty-region frame diff, Live/Virtual target ports, and pixel-free audit SQL block. |
| | `bricks/drive-targets` | Real `DriveTargetPort` backends (`drive.targets/v1`): argv-safe `DockerVirtualDesktopTarget`, read-only `KdeWaylandLiveTarget` (`kscreen-doctor` / `qdbus6` / `spectacle`), and `DriveFrameBuffer` dirty-frame previews. |
| | `bricks/remote-door` | Paired-device Tailscale Funnel auth (`remote.door/v1`): 10-minute single-use pairing codes, SHA-256 device keys, instant revocation, and idempotent `operation_id` dedup. |
| | `bricks/approval-desk` | Open questions to the person; wakes the turn that waits (`approval.ask/v1`). |
| | `bricks/tool-shelf` | Every brick's tools as one list, on demand for short memories, and through an MCP door for account programs. |
| | `bricks/context-fit` | Fits a chat request into a model's memory (a calculation). |
| | `bricks/chat-hub` | Persistent SQLite `chat` block (`chat.hub/v1`): bot profiles, chat threads/messages, the turn runner with its queue (`turn.run/v1`), and read-only Catbot V1 bot importer. |
| | `bricks/automation-hub` | Persistent SQLite `automation` block (`automation.hub/v1`, `team.channels/v1`): Team Chat channels with bounded anti-loop Burst Mode fan-out, cooldown-protected event triggers, and transactional scheduled jobs. |
| | `bricks/app-connectors` | Persistent SQLite `apps` block (`apps.mcp/v1`, `apps.pages/v1`, `apps.email/v1`): MCP server registry with JSON-RPC `tools/list` + `tools/call`, sandboxed Published Pages at `/pages/{slug}`, and approval-gated Email drafts/outbox (env-var secrets only). |
| | `bricks/engine-hub` | V1-parity AI Engine Catalog (`engine.hub/v1`): all **31 engines** grouped under **Signed in with an account** (Claude Code, Codex, ChatGPT plan, Antigravity, Grok CLI, Copilot, Cursor, OpenCode, Qwen, Kimi, Droid, Cline, Kiro, Hermes, DeepSeek Harness, Muse Code, Pi, OMP, Command Code), **API keys** (Anthropic, OpenAI, Gemini, Grok, Groq, Mistral, Cerebras, DeepSeek, OpenRouter, MiniMax), and **On this computer** (Ollama, LM Studio), with `0600` Home-PC secret store, one-button CLI login, ordered fallback chains, strict local privacy, and instant cancellation. |
| | `bricks/engine-port`, `engine-kit` | `engine.turn/v1`: one AI runs one turn, and the parts the drivers share. |
| | `bricks/engine-api`, `engine-claude`, `engine-codex`, `engine-acp`, `engine-pi` | The drivers: chat APIs and local models, Claude Code, Codex and the ChatGPT plan, ACP agents, Pi. |
| | `bricks/engine-bridge`, `engine-setup`, `engine-usage` | The approvals helper for account programs, installing and signing in, and what each bot used. |
| | `bricks/os-bridge` | Direct native **Kubuntu** (KDE D-Bus, desktop notifications, Wayland/Klipper clipboard, `systemd --user`, `xdg-open`, processes, hardware telemetry) and **Windows** (WinRT Toast, Clipboard, Windows Services, `Start-Process`, PowerShell) OS connectors plus approval-gated `bash`/`powershell` script runner (`os.bridge/v1`). |
| **Binaries & UI** | `crates/catbot-ui` | Zero-CDN interactive UI shell: Stardock Fences glass cards (`Teams & Bots` with all 8 V1 Teams and animated 9-mark/12-color mascots, `~/Projects` card, standalone Dual-GPU Deck, pinned bottom dock), tactile drag-resizers + layout presets, **AI & OS** 31-engine/keys/sign-in modal, Thread Switcher, Stop/Undo, and sandboxed Artifact & Simulator Stage. |
| | `crates/catbot-server` | Loopback Home Door (`127.0.0.1:8798`) protected by global `home_door::guard` (`REQ-107`: loopback `Host` + exact same-port `Origin` on all reads, writes, SSE, and 404s) + optional paired-device Remote Door (`127.0.0.1:8789` behind Tailscale Funnel), serving `catbot-ui`, `/rpc/v1/*`, `/pages/{slug}`, `/api/from-expansion/*`, and `/stream/v1/events` SSE. |
| | `crates/catbot-cli` | CLI (`catbot doctor`, `catbot bricks`, `catbot gpus`, `catbot discover-models`, `catbot import-v1 [--with-history]`, `catbot pair-code`, `catbot devices`, `catbot project`, `catbot drive-probe`, `catbot serve [--remote-listen]`). |
| | `crates/catbot-app` | Standalone native desktop app (`catbot-v2`, `tao` + `wry` GTK/WebKitGTK) that boots the embedded `catbot-server` in-process (default `127.0.0.1:8798`, ephemeral fallback, graceful shutdown on window close), auto-starts sibling `Catbot-StudioV2` on `127.0.0.1:8799` when built, and installs double-click Desktop & KDE menu shortcuts via `scripts/install-app.sh`. |

## Build and Test

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo run -p catbot-cli -- doctor
cargo run -p catbot-cli -- bricks
cargo run -p catbot-cli -- gpus
cargo run -p catbot-cli -- discover-models
cargo run -p catbot-cli -- import-v1 --with-history
cargo run -p catbot-cli -- pair-code
cargo run -p catbot-cli -- serve --listen 127.0.0.1:8798  # Studio uses 8799. Leave V1 remote on 8789.
./scripts/install-app.sh   # Build release catbot-v2 + Studio V2 and install Desktop & menu shortcuts
```

## Specifications

Living specifications (Simplified Technical English, ASD-STE100) live in `VaultCodex/20 Projects/Catbot/`:

- `Catbot V2 Assessment.md`
- `Catbot V2 Execution Plan.md`
- `Catbot V2 Core Spec.md`
- `Catbot V2 Teamwork and Computer Driving Spec.md`
- `Catbot V2 Connectors and Studio V2 Spec.md`

## Licensing

Catbot V2 Core and all bricks in this workspace are licensed under **Apache-2.0** (`LICENSE`). No `GPL` or `AGPL` crate is permitted in this workspace's dependency graph; Studios (such as Catbot Studio V2 under `AGPL-3.0`) run out of process over `127.0.0.1`.
