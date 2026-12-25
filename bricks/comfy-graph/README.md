# comfy-graph

**Job:** ComfyUI workflows as data. Checks a graph before it runs, turns a saved workflow into the form ComfyUI runs, and changes values in it. No network and no storage.

- **Provides:** `comfy.graph/v1`: `validate_graph`, and `convert` (`to_run_form`, `settable`, `set_values`).
- **Tables:** none.
- **Remove it:** remove `comfy-client` first.
