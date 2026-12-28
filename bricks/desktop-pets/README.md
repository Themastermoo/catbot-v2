# desktop-pets (`desktop.pets/v1`)

Persists which bots appear as walking desktop pets and the desktop pet overlay preferences.

## Contract
- `desktop.pets/v1`

## Tables
- `desktop_pets_entries`: ordered bot IDs enabled as desktop pets
- `desktop_pets_prefs`: key/value preferences (`show_when_closed`, `show_status_bubbles`, `tutorial_seen`)

## Removal
Remove `desktop-pets` from `crates/catbot-server/Cargo.toml`, `assembly.rs`, and `routes/pets.rs`. All other Catbot features continue unchanged.
