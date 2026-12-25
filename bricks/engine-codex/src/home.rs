//! Catbot's own Codex home, and the person's sign-in linked into it.

use std::path::{Path, PathBuf};

use engine_kit::Homes;

/// Where the bots' chats are kept.
pub fn bots(homes: &Homes) -> PathBuf {
    homes.catbot.join("codex")
}

/// The plan's chats are kept apart: that home never holds a sign-in.
pub fn plan(homes: &Homes) -> PathBuf {
    homes.catbot.join("codex-plan")
}

/// Whether the person's Codex is signed in.
pub fn signed_in(homes: &Homes) -> bool {
    homes.codex().join("auth.json").is_file()
}

/// Links the person's sign-in into Catbot's Codex home, so a login that Codex refreshes is the
/// same one for both. False when there is none.
pub fn link_sign_in(homes: &Homes) -> std::io::Result<bool> {
    let (home, theirs) = (bots(homes), homes.codex().join("auth.json"));
    std::fs::create_dir_all(&home)?;
    let ours = home.join("auth.json");
    let present = std::fs::symlink_metadata(&ours).ok();
    if theirs.is_file() && linked(&ours, &theirs) {
        return Ok(true);
    }
    if present.is_some() {
        std::fs::remove_file(&ours)?;
    }
    if !theirs.is_file() {
        return Ok(false);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&theirs, &ours)?;
    // A hard link needs no Developer Mode, and Codex writes into the file in place.
    #[cfg(not(unix))]
    std::fs::hard_link(&theirs, &ours)?;
    Ok(true)
}

fn linked(ours: &Path, theirs: &Path) -> bool {
    std::fs::read_link(ours).is_ok_and(|to| to == theirs)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn one_sign_in_is_shared_and_a_sign_out_too() {
        let dir = tempfile::tempdir().unwrap();
        let homes = Homes::at(dir.path().join("catbot"), dir.path());
        assert!(!link_sign_in(&homes).unwrap());
        std::fs::create_dir_all(homes.codex()).unwrap();
        std::fs::write(homes.codex().join("auth.json"), "one").unwrap();
        assert!(link_sign_in(&homes).unwrap() && link_sign_in(&homes).unwrap());
        // Codex refreshes it through the link.
        std::fs::write(bots(&homes).join("auth.json"), "two").unwrap();
        assert_eq!(std::fs::read_to_string(homes.codex().join("auth.json")).unwrap(), "two");
        std::fs::remove_file(homes.codex().join("auth.json")).unwrap();
        assert!(!link_sign_in(&homes).unwrap());
        assert!(std::fs::symlink_metadata(bots(&homes).join("auth.json")).is_err());
    }
}
