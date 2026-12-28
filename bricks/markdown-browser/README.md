# markdown-browser

Read-only Markdown vault browser (`markdown.browse/v1`): folder trees, note rendering data (frontmatter properties, resolved `[[wikilinks]]`, vault-internal images, and backlinks), and safe picture serving.

- **Contract:** `markdown.browse/v1`
- **Tables:** none (reads directly from disk on every request so newly written bot notes appear immediately)
- **Public API:**
  - `safe_path(root, path) -> Option<PathBuf>` — single security boundary enforcing `REQ-MDB-019` (used by every call)
  - `tree(root) -> Result<Vec<Entry>, BrowseError>`
  - `note(root, path) -> Result<Note, BrowseError>`
  - `resolve(root, from, target) -> Option<String>`
  - `file(root, path) -> Result<(Vec<u8>, &'static str), BrowseError>`
- **How to remove it:** remove `markdown-browser` from `crates/catbot-server` and disable `/rpc/v1/notes/*`. Chat and memory search continue without it.
