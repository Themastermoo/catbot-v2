# comfy-client

**Job:** ComfyUI on this computer, for every bot until the person chooses some. Bots see it once there is a ComfyUI to start, or an address that the person gave. Runs saved workflows with changed words and seeds, or ones a bot built. Starts ComfyUI when it's needed and stops it when idle.

- **Provides:** `comfy.run/v1` (`Comfy::draw` draws one picture), and `bot.tools/v1` through `ComfyTools`: `comfy_status`, `comfy_models`, `comfy_nodes`, `comfy_workflows`, `comfy_run`, `comfy_result`, `comfy_cancel`.
- **Needs:** `sql.pool/v1`, `gpu.lease/v1`, `approval.ask/v1`, `comfy.graph/v1`, and a `KeepFile` that puts what was made on the Asset Bus.
- **Asks:** running a workflow (the card shows every node and value) and stopping a job. Looking asks nothing.
- **The graphics card:** a run on this computer waits for a lease of `vram_mb` on `gpu_id` (the largest card when empty), and gives it back when the job ends. Catbot's own ComfyUI also frees its models then.
- **Starting it:** `python main.py` in the chosen folder, listening on 127.0.0.1 only. A ComfyUI that somebody else started is used and never stopped.
- **Long jobs:** a call waits five minutes. After that the job goes on, and `comfy_result` picks it up. Jobs are remembered until Catbot restarts.
- **Tables:** `comfy_settings` (block `comfy`).
- **Remove it:** take its lines out of `assembly.rs`, `tool_wiring.rs` and `routes/tools.rs`.
