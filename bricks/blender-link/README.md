# blender-link

**Job:** the Blender that is open on this computer, for the bots the person chooses, through Catbot's own add-on.

- **Provides:** `blender.link/v1`, and `bot.tools/v1` through `BlenderTools`: `blender_scene`, `blender_object`, `blender_look`, `blender_change`, `blender_python`, `blender_render`, `blender_save`.
- **Needs:** `sql.pool/v1`, `keys.store/v1` (`blender/bridge`), `approval.ask/v1`, and a `KeepPicture` that puts a picture on the Asset Bus.
- **Asks:** changing, Python (the whole script), rendering and saving. Looking asks nothing.
- **The add-on:** `addon/catbot_bridge.py`, put into Blender's settings folders with its port and key (mode 0600). The person turns it on once in Blender. It listens on 127.0.0.1 only. Where another Catbot already put it, its key is shared and both go on working.
- **Tables:** `blender_settings` (block `blender`). Renders and exports go to `<home>/blender/`.
- **Remove it:** uninstall the add-on first (`DELETE /rpc/v1/blender/install`), then take its lines out of `assembly.rs`, `tool_wiring.rs` and `routes/tools.rs`.
