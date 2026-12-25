# picture-maker

**Job:** draws a picture with the AI the person picks, and keeps it.

- **Provides:** `pictures.draw/v1`: `Pictures` holds the drawers and the pictures made. `bot.tools/v1` through `PictureTools`: `picture_make`.
- **Drawers:** anything that implements `Drawer`. Here: `ApiDrawer` (OpenAI and xAI, with a key the host looks up) and `SvgDrawer` (an AI writes SVG, rendered here; it needs an `AskOnce`). The host adds ComfyUI's.
- **Needs:** `sql.pool/v1`, `approval.ask/v1`, and a `KeepPicture` that puts the picture on the Asset Bus.
- **Asks:** a bot's picture always asks, with the whole description. When "who draws" is `ask`, the card offers the drawers.
- **`/image` in the chat:** the page calls `POST /rpc/v1/pictures`. The answer comes at once; `picture.changed` says when it is done.
- **Tables:** `pictures_settings`, `pictures_made` (block `pictures`).
- **Remove it:** take its lines out of `assembly.rs`, `tool_wiring.rs` and `routes/tools.rs`. The pictures stay on the Asset Bus.
