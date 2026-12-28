//! The memory vault: a folder of linked Markdown notes the bots keep on this computer.
//!
//! ```text
//! Home.md        what the folder is (written once; the person may edit it)
//! AGENTS.md      how the bots keep their notes (written once)
//! Bots/          one note for each bot ("Scout.md"), its own
//! Departments/   one note for each team ("Art.md"), shared only by that team's bots
//! Projects/      one note for each project, shared by the bots that work on it
//! Journal/       one note for each bot and day ("2026-11-15 Scout.md"), its own
//! Codex          a link to the person's Codex vault, not a copy
//! ```
//!
//! The bots write the notes themselves; their instructions ([`prompt`]) tell them how. A bot's own
//! note and journal are private to it, and a team's note is private to that team: other bots don't
//! find, list or open them.

use std::path::{Path, PathBuf};

use crate::map::{Depth, clear_cache, map_section};

/// The name of the folder inside the vault that leads to the Codex.
pub const CODEX_LINK: &str = "Codex";
/// The folder inside the vault holding shared per-team notes (same path as Catbot V1).
pub const DEPARTMENTS_DIR: &str = "Departments";

/// The bot, as far as its notes need to know it.
#[derive(Debug, Clone, Default)]
pub struct NoteOwner {
    pub name: String,
    pub instructions: String,
}

/// Whether a note in the vault (its path, with `/`) belongs to another bot or another team.
pub fn belongs_to_another_for(path: &str, me: &str, my_teams: &[String]) -> bool {
    let stem = |rest: &str| rest.strip_suffix(".md").unwrap_or(rest).to_lowercase();
    let me = me.to_lowercase();
    if let Some(rest) = path.strip_prefix("Bots/") {
        return match rest.split_once('/') {
            Some((folder, _)) => folder.to_lowercase() != me,
            None => stem(rest) != me,
        };
    }
    if let Some(rest) = path.strip_prefix("Departments/") {
        let mine = |target: &str| my_teams.iter().any(|t| note_name(t).to_lowercase() == target);
        return match rest.split_once('/') {
            Some((folder, _)) => !mine(&folder.to_lowercase()),
            None => !mine(&stem(rest)),
        };
    }
    if let Some(rest) = path.strip_prefix("Journal/") {
        // "2026-11-15 Scout": the date, then whose day it was. Anything else there is shared.
        let name = stem(rest.rsplit('/').next().unwrap_or(rest));
        let dated = name.is_char_boundary(10) && name.len() > 11 && name[..10].chars().all(|c| c.is_ascii_digit() || c == '-');
        return dated && name[10..].trim() != me;
    }
    false
}

/// Whether a note in the vault (its path, with `/`) is another bot's or any team's own.
pub fn belongs_to_another(path: &str, me: &str) -> bool {
    belongs_to_another_for(path, me, &[])
}

/// The other bots' and other teams' notes that are there now, for the file tools to keep from this bot.
pub fn hidden_from(dir: &Path, me: &str, my_teams: &[String]) -> Vec<PathBuf> {
    ["Bots", DEPARTMENTS_DIR, "Journal"]
        .iter()
        .flat_map(|sub| walkdir::WalkDir::new(dir.join(sub)).follow_links(false).into_iter().flatten())
        .filter(|e| !e.file_type().is_dir())
        .map(|e| e.into_path())
        .filter(|p| p.strip_prefix(dir).is_ok_and(|rel| belongs_to_another_for(&rel.to_string_lossy().replace('\\', "/"), me, my_teams)))
        .collect()
}

/// Makes the vault's folders and starting notes, and its link to the Codex if there is one.
/// Anything already there is left alone, so the person's edits survive.
pub fn prepare(dir: &Path, codex: Option<&Path>) -> std::io::Result<()> {
    for sub in ["Bots", DEPARTMENTS_DIR, "Projects", "Journal"] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    let linked = match codex {
        Some(codex) => link_codex(dir, codex),
        None => dir.join(CODEX_LINK).exists(),
    };
    write_new(&dir.join("Home.md"), &home_note(linked))?;
    write_new(&dir.join("AGENTS.md"), AGENTS)?;
    Ok(())
}

/// Windows NTFS reparse tags that Catbot may safely manage as directory links (`M5`).
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// True ONLY for NTFS directory junction (`MOUNT_POINT`) or symbolic link (`SYMLINK`) reparse tags,
/// excluding cloud placeholders (e.g. OneDrive) or other non-link reparse points (`M5`).
pub fn is_managed_windows_reparse_tag(tag: u32) -> bool {
    matches!(tag, IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK)
}

#[cfg(windows)]
fn windows_reparse_tag(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }
    #[repr(C)]
    struct Win32FindDataW {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        n_file_size_high: u32,
        n_file_size_low: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        c_file_name: [u16; 260],
        c_alternate_file_name: [u16; 14],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FindFirstFileW(lp_file_name: *const u16, lp_find_file_data: *mut Win32FindDataW) -> isize;
        fn FindClose(h_find_file: isize) -> i32;
    }

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut data = std::mem::MaybeUninit::<Win32FindDataW>::zeroed();
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), data.as_mut_ptr()) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let data = unsafe {
        FindClose(handle);
        data.assume_init()
    };
    ((data.dw_file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0).then_some(data.dw_reserved0)
}

/// Validates a path before passing it to the Windows `mklink /J` junction fallback (`M5`).
/// Refuses empty paths, relative paths, `..`, and any cmd-special or control characters.
pub fn validate_windows_junction_path(path: &Path) -> Result<(), String> {
    let raw = path.to_str().ok_or_else(|| "path is not valid UTF-8".to_string())?;
    if raw.trim().is_empty() {
        return Err("path is empty".into());
    }
    let is_abs = path.is_absolute()
        || (raw.len() >= 3
            && raw.as_bytes()[0].is_ascii_alphabetic()
            && raw.as_bytes()[1] == b':'
            && matches!(raw.as_bytes()[2], b'\\' | b'/'));
    if !is_abs {
        return Err(format!("junction path must be absolute: '{raw}'"));
    }
    if raw.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(format!("junction path cannot contain '..': '{raw}'"));
    }
    const FORBIDDEN: &[char] = &['&', '|', '<', '>', '^', '%', '!', '"', '\'', '`', ';', '(', ')', '\n', '\r', '\0'];
    if let Some(bad) = raw.chars().find(|c| FORBIDDEN.contains(c) || c.is_control()) {
        return Err(format!("junction path contains disallowed character '{bad}'"));
    }
    Ok(())
}

/// Returns whether `link` is a symlink or managed NTFS junction (`MOUNT_POINT`/`SYMLINK` reparse
/// tag) that Catbot may consider replacing or removing without touching a real user directory (`M4`, `M5`).
pub fn is_managed_codex_link(link: &Path) -> bool {
    let Ok(meta) = link.symlink_metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        meta.file_type().is_symlink()
    }
    #[cfg(windows)]
    {
        if meta.file_type().is_symlink() {
            return true;
        }
        // Inspect the exact NTFS reparse tag via FindFirstFileW (`dwReserved0`) so cloud
        // placeholders (OneDrive) and AppExecLinks are never treated as removable junctions (`M5`).
        windows_reparse_tag(link).is_some_and(is_managed_windows_reparse_tag)
    }
    #[cfg(not(any(unix, windows)))]
    {
        meta.file_type().is_symlink()
    }
}

fn link_target_matches_known(link: &Path, known_targets: &[&Path]) -> bool {
    let raw = std::fs::read_link(link).ok();
    let canon = link.canonicalize().ok();
    known_targets.iter().any(|k| {
        if raw.as_deref() == Some(*k) {
            return true;
        }
        if let (Some(got), Ok(want)) = (canon.as_ref(), k.canonicalize())
            && got == &want
        {
            return true;
        }
        false
    })
}

fn staging_link_path(dir: &Path, prefix: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dir.join(format!(".{prefix}-{}-{n}", std::process::id()))
}

fn remove_link_entry(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::remove_file(path)
    }
    #[cfg(windows)]
    {
        std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path))
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::fs::remove_file(path)
    }
}

fn create_link_entry(codex: &Path, dest: &Path) -> Result<(), String> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(codex, dest).map_err(|e| format!("could not link Codex: {e}"))?;
    #[cfg(windows)]
    link_codex_windows(codex, dest)?;
    #[cfg(not(any(unix, windows)))]
    return Err("linking Codex is not supported on this platform".into());
    Ok(())
}

/// Links `dir/Codex` to the Codex vault. True if the link is there (made now or before).
fn link_codex(dir: &Path, codex: &Path) -> bool {
    link_codex_checked(dir, codex).is_ok()
}

fn link_codex_checked(dir: &Path, codex: &Path) -> Result<(), String> {
    let link = dir.join(CODEX_LINK);
    if link.symlink_metadata().is_ok() {
        let want = codex.canonicalize().map_err(|e| format!("Codex folder unreadable: {e}"))?;
        let got = link.canonicalize().map_err(|e| format!("Existing Codex link unreadable: {e}"))?;
        if got == want {
            return Ok(());
        }
        return Err(format!(
            "existing Codex entry at {} points to {}, not {}",
            link.display(),
            got.display(),
            want.display()
        ));
    }
    if !codex.is_dir() {
        return Err(format!("Codex folder does not exist: {}", codex.display()));
    }
    let want = codex.canonicalize().map_err(|e| format!("Codex folder unreadable: {e}"))?;
    let staged = staging_link_path(dir, "codex-link-staging");
    create_link_entry(codex, &staged)?;
    let got = staged.canonicalize().map_err(|e| {
        let _ = remove_link_entry(&staged);
        format!("Codex link unreadable after staging: {e}")
    })?;
    if got != want {
        let _ = remove_link_entry(&staged);
        return Err("Codex link did not resolve to the intended folder".into());
    }
    if let Err(err) = std::fs::rename(&staged, &link) {
        let _ = remove_link_entry(&staged);
        return Err(format!("could not place staged Codex link: {err}"));
    }
    Ok(())
}

/// On Windows, try a directory symlink first; if Developer Mode / privilege is absent,
/// fall back to an NTFS directory junction (`cmd.exe /D /C mklink /J`) only after rejecting any
/// cmd-special characters in either path (`M5`).
#[cfg(windows)]
fn link_codex_windows(codex: &Path, link: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if std::os::windows::fs::symlink_dir(codex, link).is_ok() {
        return Ok(());
    }
    validate_windows_junction_path(link)?;
    validate_windows_junction_path(codex)?;
    let status = std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link)
        .arg(codex)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("mklink /J failed to launch: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("mklink /J exited with {status}"))
    }
}

/// Updates `dir/Codex` when the Codex changes or is turned off (`REQ-CXS-042`, `M4`, `M5`).
///
/// Stages the new link under a temporary name in `dir`, verifies its resolved target, then
/// atomically swaps it into place so a failed replacement never destroys the original link.
pub fn relink_codex(dir: &Path, codex: Option<&Path>) -> Result<bool, String> {
    relink_codex_with_owner(dir, codex, None)
}

/// Ownership-tracked variant of [`relink_codex`] (`M4(a)`, `M4(b)`).
///
/// When `known_managed_targets` is `Some(targets)`, Catbot replaces or removes an existing
/// `dir/Codex` symlink/junction ONLY if its current target matches one of `targets` (the Codex
/// path Catbot last registered in the ledger or created this run). Otherwise the user's link is
/// left untouched and an error is returned.
pub fn relink_codex_with_owner(
    dir: &Path,
    codex: Option<&Path>,
    known_managed_targets: Option<&[&Path]>,
) -> Result<bool, String> {
    let link = dir.join(CODEX_LINK);
    let existing = link.symlink_metadata().is_ok();

    if existing {
        if !is_managed_codex_link(&link) {
            clear_cache();
            return match codex {
                Some(target) => {
                    let want = target.canonicalize().map_err(|e| format!("Codex folder unreadable: {e}"))?;
                    let got = link.canonicalize().map_err(|e| format!("Existing Codex folder unreadable: {e}"))?;
                    if got == want {
                        Ok(true)
                    } else {
                        Err(format!(
                            "memory vault already has a real folder at {}; refusing to replace it",
                            link.display()
                        ))
                    }
                }
                None => Ok(false),
            };
        }

        // If the existing link already points at the requested target, nothing to change.
        if let Some(target) = codex
            && let (Ok(want), Ok(got)) = (target.canonicalize(), link.canonicalize())
            && got == want
        {
            clear_cache();
            return Ok(true);
        }

        // Tracked ownership check (`M4(b)`): refuse to modify a user-created Codex link pointing
        // to an unrelated path Catbot never registered.
        if let Some(known) = known_managed_targets
            && !link_target_matches_known(&link, known)
        {
            return Err(format!(
                "memory vault Codex link at {} points to a user-managed target; refusing to modify it",
                link.display()
            ));
        }
    }

    match codex {
        None => {
            if existing {
                remove_link_entry(&link).map_err(|e| format!("could not remove old Codex link: {e}"))?;
            }
            clear_cache();
            Ok(false)
        }
        Some(target) => {
            if !target.is_dir() {
                return Err(format!("Codex folder does not exist: {}", target.display()));
            }
            let want = target.canonicalize().map_err(|e| format!("Codex folder unreadable: {e}"))?;
            // Stage the replacement under a temporary name in `dir` and verify BEFORE touching `link` (`M4(a)`).
            let staged = staging_link_path(dir, "codex-link-staging");
            create_link_entry(target, &staged)?;
            let got = staged.canonicalize().map_err(|e| {
                let _ = remove_link_entry(&staged);
                format!("staged Codex link unreadable: {e}")
            })?;
            if got != want {
                let _ = remove_link_entry(&staged);
                return Err("staged Codex link did not resolve to the intended folder".into());
            }

            #[cfg(unix)]
            {
                if let Err(err) = std::fs::rename(&staged, &link) {
                    let _ = remove_link_entry(&staged);
                    return Err(format!("could not atomically replace Codex link: {err}"));
                }
            }
            #[cfg(not(unix))]
            {
                if existing {
                    let backup = staging_link_path(dir, "codex-link-old");
                    if let Err(err) = std::fs::rename(&link, &backup) {
                        let _ = remove_link_entry(&staged);
                        return Err(format!("could not move old Codex link aside: {err}"));
                    }
                    if let Err(err) = std::fs::rename(&staged, &link) {
                        let _ = remove_link_entry(&staged);
                        let restore_err = std::fs::rename(&backup, &link).err();
                        return Err(match restore_err {
                            Some(re) => format!("could not install Codex link ({err}) and rollback failed ({re})"),
                            None => format!("could not install Codex link: {err}"),
                        });
                    }
                    let _ = remove_link_entry(&backup);
                } else if let Err(err) = std::fs::rename(&staged, &link) {
                    let _ = remove_link_entry(&staged);
                    return Err(format!("could not install Codex link: {err}"));
                }
            }

            clear_cache();
            Ok(true)
        }
    }
}

/// Whether the vault leads into the Codex.
pub fn has_codex(dir: &Path) -> bool {
    dir.join(CODEX_LINK).is_dir()
}

fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    std::fs::write(path, text)
}

/// A bot's name as a note name: no characters that file names or `[[links]]` can't hold.
pub fn note_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if "/\\:*?\"<>|[]#^".contains(c) || c.is_control() { '-' } else { c })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim().to_string();
    if cleaned.is_empty() { "Bot".into() } else { cleaned }
}

/// The bot's own note, relative to the vault.
pub fn bot_note(bot: &NoteOwner) -> String {
    format!("Bots/{}.md", note_name(&bot.name))
}

/// A team's shared note, relative to the vault (`Departments/<team>.md`, same path as Catbot V1).
pub fn team_note(team_name: &str) -> String {
    format!("{DEPARTMENTS_DIR}/{}.md", note_name(team_name))
}

/// Seeds a team's shared note if it does not exist yet; existing notes (including V1 ones) are left untouched.
pub fn ensure_team_note(dir: &Path, team_name: &str, instructions: &str) -> std::io::Result<String> {
    let rel = team_note(team_name);
    let path = dir.join(&rel);
    if path.exists() {
        return Ok(rel);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let created = chrono::Local::now().format("%Y-%m-%d");
    let safe_name = team_name.replace('"', "'");
    let charter = if instructions.trim().is_empty() {
        "Shared team notes, decisions, and handoffs.".to_string()
    } else {
        instructions.trim().to_string()
    };
    let text = format!(
        "---\ntype: department\ndepartment: \"{safe_name}\"\ncreated: {created}\ntags: [catbot, department]\n---\n\n\
         # {team_name}\n\n\
         Shared note for the {team_name} team. Only this team's bots can read or add to it. Back to [[Home]].\n\n\
         ## Charter\n\n{charter}\n\n\
         ## Working on\n\n\
         ## Decisions\n\n\
         ## Notes\n"
    );
    std::fs::write(path, text)?;
    clear_cache();
    Ok(rel)
}

/// Moves a team's shared note when the team is renamed, updating its title and frontmatter.
/// If the target already exists or the old note doesn't exist, nothing is overwritten.
/// Strict UTF-8 and hardened-reader errors abort without modifying or deleting the source (`Round-6 Item 1`).
pub fn rename_team_note(dir: &Path, old_name: &str, new_name: &str) -> std::io::Result<()> {
    use std::io::Write;
    let old_rel = team_note(old_name);
    let from = dir.join(&old_rel);
    let to = dir.join(team_note(new_name));
    if from == to || from.symlink_metadata().is_err() || to.symlink_metadata().is_ok() {
        return Ok(());
    }
    let pinned = crate::BankRootIdentity::capture(dir)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
    let access = crate::MemoryAccess {
        bot_id: String::new(),
        note_name: String::new(),
        teams: Vec::new(),
        team_notes: vec![old_name.to_string()],
        denied_banks: Vec::new(),
    };
    let bytes = crate::read_bounded_regular_file_under_for(
        &pinned,
        &pinned.canonical_path.join(&old_rel),
        crate::MOST_NOTE_BYTES,
        Some((&access, crate::VAULT_BANK)),
    )
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
    let text = String::from_utf8(bytes).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("team note is not valid UTF-8: {e}"),
        )
    })?;
    let text = text
        .replacen(&format!("department: \"{}\"", old_name.replace('"', "'")), &format!("department: \"{}\"", new_name.replace('"', "'")), 1)
        .replacen(&format!("\n# {}\n", old_name), &format!("\n# {}\n", new_name), 1);
    let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(&to)?;
    dst.write_all(text.as_bytes())?;
    drop(dst);
    std::fs::remove_file(&from)?;
    clear_cache();
    Ok(())
}

/// Seeds the bot's own note if it has none yet.
pub fn ensure_bot_note(dir: &Path, bot: &NoteOwner) -> std::io::Result<()> {
    let path = dir.join(bot_note(bot));
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let created = chrono::Local::now().format("%Y-%m-%d");
    let instructions = if bot.instructions.trim().is_empty() {
        "No standing instructions yet.".to_string()
    } else {
        bot.instructions.trim().to_string()
    };
    let text = format!(
        "---\ntype: bot\nbot: \"{name}\"\ncreated: {created}\ntags: [catbot, bot]\n---\n\n# {name}\n\n\
         One of Catbot's bots. Back to [[Home]].\n\n\
         ## Who I am\n\n{instructions}\n\n\
         ## Working on\n\n\
         ## What I've learned\n\n\
         ## Journal\n",
        name = bot.name.replace('"', "'"),
    );
    std::fs::write(path, text)
}

/// Keeps the bot's note with the bot when it's renamed: moves the file and updates its name
/// inside. Links to the old name in other notes stay as they were.
/// Strict UTF-8 and hardened-reader errors abort without modifying or deleting the source (`Round-6 Item 1`).
pub fn rename_bot(dir: &Path, old: &NoteOwner, new: &NoteOwner) -> std::io::Result<()> {
    use std::io::Write;
    let old_rel = bot_note(old);
    let from = dir.join(&old_rel);
    let to = dir.join(bot_note(new));
    if from == to || from.symlink_metadata().is_err() || to.symlink_metadata().is_ok() {
        return Ok(());
    }
    let pinned = crate::BankRootIdentity::capture(dir)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
    let access = crate::MemoryAccess {
        bot_id: String::new(),
        note_name: note_name(&old.name),
        teams: Vec::new(),
        team_notes: Vec::new(),
        denied_banks: Vec::new(),
    };
    let bytes = crate::read_bounded_regular_file_under_for(
        &pinned,
        &pinned.canonical_path.join(&old_rel),
        crate::MOST_NOTE_BYTES,
        Some((&access, crate::VAULT_BANK)),
    )
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
    let text = String::from_utf8(bytes).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("bot note is not valid UTF-8: {e}"),
        )
    })?;
    let text = text
        .replacen(&format!("bot: \"{}\"", old.name.replace('"', "'")), &format!("bot: \"{}\"", new.name.replace('"', "'")), 1)
        .replacen(&format!("\n# {}\n", old.name), &format!("\n# {}\n", new.name), 1);
    let mut dst = std::fs::OpenOptions::new().write(true).create_new(true).open(&to)?;
    dst.write_all(text.as_bytes())?;
    drop(dst);
    std::fs::remove_file(&from)
}

/// What a bot is told about the vault, for its standing instructions: where it is, the start of
/// the bot's own note (so it needn't read it before answering), how to keep the notes, and a map
/// as deep as `depth`.
pub fn prompt(dir: &Path, bot: &NoteOwner, team_name: Option<&str>, codex: bool, depth: Depth) -> String {
    let today = chrono::Local::now().format("%Y-%m-%d");
    let me = note_name(&bot.name);
    let my_teams: Vec<String> = team_name.filter(|t| !t.trim().is_empty()).map(|t| t.to_string()).into_iter().collect();
    let team_line = my_teams
        .first()
        .map(|t| format!("- {}, your team's shared note (only your team can see it): read before team work and add rather than overwriting.\n", team_note(t)))
        .unwrap_or_default();
    let mut text = format!(
        "\n\nYour memory vault is {path}: Markdown notes that Catbot's bots keep on this computer, linked to one another \
         with [[wikilinks]]. The person reads them in Obsidian. The notes in Bots and Journal \
         under your name are yours alone; Departments notes belong only to their team; Projects are shared. You needn't read anything there before answering: the \
         start of your own note is below and the map says what's where, so open a note only when the work needs it. \
         Keep these up to date as you work:\n\
         - Bots/{me}.md, about you: who you are, what you're working on, what you've learned. Put what matters most at \
         its top, and rewrite it so it stays current rather than growing forever.\n\
         {team_line}\
         - Projects/<project name>.md, one note per project you work on, shared with the other bots: what it is, where \
         it lives, decisions, current state. Read it before working on a project; add to it, don't overwrite what other \
         bots wrote.\n\
         - Journal/{today} {me}.md, today's journal: a few lines per working session (what was asked, what you did, \
         what's left), linking the projects and notes involved.\n\
         Before you write or change a note for the first time in a conversation, read the vault's AGENTS.md. Link each \
         note to the others it relates to. Save what will matter later, not every detail, and say briefly what you \
         saved. Never put passwords, keys or other secrets in these notes.",
        path = dir.display(),
    );
    if codex {
        text.push_str(
            "\nThe vault's Codex folder is the person's Codex itself, not a copy. When a project or subject has a Codex \
             note, link to it from your notes, like [[Codex/20 Projects/Catbot|Catbot in the Codex]], rather than \
             copying what it says.",
        );
    }
    match brief(dir, bot) {
        Some(start) => text.push_str(&format!("\n\nThe start of your note, Bots/{me}.md:\n{start}")),
        None => text.push_str(&format!("\n\nYou have no note yet: start Bots/{me}.md when you have something worth keeping.")),
    }
    text.push_str(&map_section("your memory vault", dir, depth, Some(&me), &my_teams));
    text
}

/// How much of the bot's own note its instructions carry.
const BRIEF: usize = 500;

/// The start of the bot's own note: its text after the frontmatter and title, up to `BRIEF`
/// characters (ending at a line or a word), and where the rest is.
/// Reads strictly through the shared hardened reader (no-follow, nlink == 1, bot ACL, Round-5 Item B).
pub fn brief(dir: &Path, bot: &NoteOwner) -> Option<String> {
    let pinned = crate::BankRootIdentity::capture(dir).ok()?;
    let rel = bot_note(bot);
    let access = crate::MemoryAccess {
        bot_id: String::new(),
        note_name: note_name(&bot.name),
        teams: Vec::new(),
        team_notes: Vec::new(),
        denied_banks: Vec::new(),
    };
    let bytes = crate::read_bounded_regular_file_under_for(
        &pinned,
        &pinned.canonical_path.join(&rel),
        crate::MOST_NOTE_BYTES,
        Some((&access, crate::VAULT_BANK)),
    )
    .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut body = text.as_ref();
    if let Some(rest) = body.strip_prefix("---\n").or_else(|| body.strip_prefix("---\r\n")) {
        body = rest.split_once("\n---").map(|(_, after)| after.split_once('\n').map_or("", |(_, b)| b)).unwrap_or(rest);
    }
    let body = body.trim_start();
    let body = match body.strip_prefix("# ") {
        Some(titled) => titled.split_once('\n').map_or("", |(_, b)| b).trim_start(),
        None => body,
    };
    let body = body.trim_end();
    if body.is_empty() {
        return None;
    }
    if body.chars().count() <= BRIEF {
        return Some(body.to_string());
    }
    let short: String = body.chars().take(BRIEF).collect();
    let at = short.rfind('\n').filter(|&at| at > BRIEF / 2).or_else(|| short.rfind(' ')).unwrap_or(short.len());
    Some(format!("{}\n… (the rest is in the note)", short[..at].trim_end()))
}

fn home_note(codex: bool) -> String {
    let codex = if codex {
        "- **Codex/** — your Codex vault, linked in (not a copy). Notes here point into it, like [[Codex/00 Home|the Codex home]].\n"
    } else {
        ""
    };
    format!(
        "---\ntype: home\ntags: [catbot]\n---\n\n# Catbot memory\n\n\
         The notes Catbot's bots keep on this computer: what each bot is, the projects they work on, and a journal of \
         their working sessions. The bots write them as they work; you can read and edit them too (in Obsidian, open \
         this folder as a vault).\n\n\
         - **Bots/** — one note per bot, named after it.\n\
         - **Departments/** — one note per team, shared only by that team's bots.\n\
         - **Projects/** — one note per project, shared by every bot that works on it.\n\
         - **Journal/** — one note per bot per day, like `2026-11-15 Scout`.\n\
         {codex}\n\
         How the bots keep these notes: [[AGENTS]].\n"
    )
}

const AGENTS: &str = "---\ntype: meta\ntags: [catbot]\n---\n\n# How the bots keep this vault\n\n\
Every note starts with a little frontmatter (`type`, plus `bot` or `project` as fits, `tags`) and a `# Title`.\n\n\
- **Your note** (`Bots/<your name>.md`): who you are, what you're working on, what you've learned. Keep it short and \
current; rewrite sections instead of piling on.\n\
- **Team note** (`Departments/<team>.md`): shared only with your team's bots. Read before team work; add to it rather \
than overwrite what a teammate wrote.\n\
- **Project notes** (`Projects/<project>.md`): shared. Read before you work on a project; add to it rather than \
overwrite what another bot wrote, and date what you add. Say where the project lives (folders, repos).\n\
- **Journal** (`Journal/YYYY-MM-DD <your name>.md`): a few lines per working session — what was asked, what you did, \
what's left — with links to the notes involved.\n\
- **Links:** link related notes with `[[wikilinks]]` (`[[Projects/Garden]]`, `[[Bots/Scout]]`). If the vault has a \
`Codex` folder, it is the person's Codex itself: link into it (`[[Codex/20 Projects/Catbot|Catbot]]`) rather than copying \
it.\n\
- **Never** store passwords, keys, tokens or other secrets here.\n\
- Save what will matter in a later conversation; skip the moment-to-moment.\n";

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(name: &str) -> NoteOwner {
        NoteOwner { name: name.into(), instructions: "Find things.".into() }
    }

    #[test]
    fn other_bots_notes_are_private_and_projects_are_not() {
        for (path, other) in [
            ("Bots/Scout.md", false), ("Bots/Mia.md", true), ("Bots/Mia/old.md", true), ("Journal/2026-12-24 Scout.md", false),
            ("Journal/2026-12-24 Mia.md", true), ("Journal/2026-12-24 Mia Scout.md", true), ("Projects/Garden.md", false),
            ("Home.md", false), ("Journal/About.md", false),
        ] {
            assert_eq!(belongs_to_another(path, "Scout"), other, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_vault_is_made_once_and_a_bots_note_moves_with_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (vault, codex) = (tmp.path().join("memory"), tmp.path().join("codex"));
        std::fs::create_dir_all(&codex).unwrap();
        prepare(&vault, Some(&codex)).unwrap();
        std::fs::write(vault.join("Home.md"), "mine now").unwrap();
        prepare(&vault, Some(&codex)).unwrap();
        assert_eq!(std::fs::read_to_string(vault.join("Home.md")).unwrap(), "mine now");
        assert!(has_codex(&vault));

        ensure_bot_note(&vault, &owner("Scout")).unwrap();
        ensure_bot_note(&vault, &owner("Mia")).unwrap();
        assert_eq!(hidden_from(&vault, "Scout", &[]), [vault.join("Bots/Mia.md")]);
        rename_bot(&vault, &owner("Scout"), &owner("Ranger")).unwrap();
        assert!(std::fs::read_to_string(vault.join("Bots/Ranger.md")).unwrap().contains("# Ranger"));
        let told = prompt(&vault, &owner("Ranger"), None, false, Depth::Notes);
        assert!(told.contains("Find things.") && told.contains("- Ranger.md") && !told.contains("Mia"), "{told}");
        assert!(!told.contains("[[Codex/"), "a bot without the Codex isn't pointed at it");
    }

    #[test]
    fn team_notes_are_isolated_per_team_and_follow_renames() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        prepare(&vault, None).unwrap();

        let art_rel = ensure_team_note(&vault, "Art Team", "Make bold concepts.").unwrap();
        assert_eq!(art_rel, "Departments/Art Team.md");
        ensure_team_note(&vault, "Ops", "Keep servers green.").unwrap();

        // Existing V1 / user edits survive ensure_team_note.
        std::fs::write(vault.join(&art_rel), "---\ntype: department\ndepartment: \"Art Team\"\n---\n\n# Art Team\n\nCustom V1 note.\n").unwrap();
        ensure_team_note(&vault, "Art Team", "Ignored overwrite").unwrap();
        assert!(std::fs::read_to_string(vault.join(&art_rel)).unwrap().contains("Custom V1 note."));

        // Visibility rules: Art sees Art, not Ops; Ops sees Ops, not Art; unassigned sees neither.
        assert!(!belongs_to_another_for("Departments/Art Team.md", "Palette", &["Art Team".into()]));
        assert!(belongs_to_another_for("Departments/Ops.md", "Palette", &["Art Team".into()]));
        assert!(belongs_to_another_for("Departments/Art Team.md", "Scout", &[]));
        assert!(belongs_to_another_for("Departments/Ops/draft.md", "Palette", &["Art Team".into()]));

        // File tools hide other teams' notes.
        let hidden_art = hidden_from(&vault, "Palette", &["Art Team".into()]);
        assert_eq!(hidden_art, [vault.join("Departments/Ops.md")]);
        let hidden_solo = hidden_from(&vault, "Scout", &[]);
        assert_eq!(hidden_solo.len(), 2);

        // Prompt & vault map include own team note and exclude other teams.
        let art_prompt = prompt(&vault, &owner("Palette"), Some("Art Team"), false, Depth::Notes);
        assert!(art_prompt.contains("Departments/Art Team.md"), "{art_prompt}");
        assert!(art_prompt.contains("- Art Team.md"), "{art_prompt}");
        assert!(!art_prompt.contains("Ops.md"), "{art_prompt}");

        let solo_prompt = prompt(&vault, &owner("Scout"), None, false, Depth::Notes);
        assert!(!solo_prompt.contains("Art Team.md") && !solo_prompt.contains("Ops.md"), "{solo_prompt}");

        // Rename moves the file and updates its title/frontmatter.
        rename_team_note(&vault, "Art Team", "Design Studio").unwrap();
        assert!(!vault.join("Departments/Art Team.md").exists());
        let renamed = std::fs::read_to_string(vault.join("Departments/Design Studio.md")).unwrap();
        assert!(renamed.contains("department: \"Design Studio\"") && renamed.contains("# Design Studio") && renamed.contains("Custom V1 note."));
    }

    /// M4 regression: relink removes managed links when off and refuses to overwrite a real Codex directory.
    #[cfg(unix)]
    #[test]
    fn m4_relink_refuses_real_codex_dir_and_removes_link_when_off() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        let codex_a = tmp.path().join("codex_a");
        let codex_b = tmp.path().join("codex_b");
        std::fs::create_dir_all(&codex_a).unwrap();
        std::fs::create_dir_all(&codex_b).unwrap();
        prepare(&vault, Some(&codex_a)).unwrap();
        assert!(is_managed_codex_link(&vault.join(CODEX_LINK)));

        // Switch from A -> B succeeds and updates the link target.
        assert!(relink_codex(&vault, Some(&codex_b)).unwrap());
        assert_eq!(vault.join(CODEX_LINK).canonicalize().unwrap(), codex_b.canonicalize().unwrap());

        // Turn off -> removes managed symlink cleanly.
        assert!(!relink_codex(&vault, None).unwrap());
        assert!(vault.join(CODEX_LINK).symlink_metadata().is_err());

        // Real directory named Codex is NOT managed, never deleted on None, and refuses switch to codex_a.
        std::fs::create_dir_all(vault.join(CODEX_LINK)).unwrap();
        std::fs::write(vault.join(CODEX_LINK).join("Keep.md"), "user data").unwrap();
        assert!(!is_managed_codex_link(&vault.join(CODEX_LINK)));
        assert!(!relink_codex(&vault, None).unwrap());
        assert!(vault.join(CODEX_LINK).join("Keep.md").is_file());
        assert!(relink_codex(&vault, Some(&codex_a)).is_err());
        assert!(vault.join(CODEX_LINK).join("Keep.md").is_file());
    }

    /// M5 regression: Windows junction path filter rejects cmd metacharacters (platform-correct)
    /// and reparse tag check only accepts symlink/junction (wired into `is_managed_codex_link`).
    #[test]
    fn m5_windows_junction_path_filter_and_reparse_tag_rules() {
        assert!(validate_windows_junction_path(Path::new("C:\\Users\\Alice\\AppData\\Local\\CatbotV2\\VaultCodex")).is_ok());
        #[cfg(not(windows))]
        assert!(validate_windows_junction_path(Path::new("/tmp/codex")).is_ok());
        #[cfg(windows)]
        assert!(validate_windows_junction_path(Path::new("/tmp/codex")).is_err());
        for bad in [
            "",
            "relative/path",
            "C:\\Users\\A&calc\\VaultCodex",
            "C:\\Users\\A%TEMP%\\VaultCodex",
            "C:\\Users\\A^B\\VaultCodex",
            "C:\\Users\\A|B\\VaultCodex",
            "C:\\Users\\A>B\\VaultCodex",
            "C:\\Users\\A!B\\VaultCodex",
            "C:\\Users\\A\"B\\VaultCodex",
            "C:\\Users\\Alice\\..\\Bob",
        ] {
            assert!(validate_windows_junction_path(Path::new(bad)).is_err(), "should reject {bad}");
        }
        assert!(is_managed_windows_reparse_tag(IO_REPARSE_TAG_MOUNT_POINT));
        assert!(is_managed_windows_reparse_tag(IO_REPARSE_TAG_SYMLINK));
        assert!(!is_managed_windows_reparse_tag(0x9000_001A)); // OneDrive cloud placeholder
        assert!(!is_managed_windows_reparse_tag(0x8000_001B)); // AppExecLink
    }

    /// M4(a) Round-2 regression: a failed relink must leave the original working Codex symlink intact.
    #[cfg(unix)]
    #[test]
    fn m4_r2_failed_relink_preserves_existing_working_link() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        let codex_a = tmp.path().join("codex_a");
        let missing = tmp.path().join("does_not_exist");
        std::fs::create_dir_all(&codex_a).unwrap();
        prepare(&vault, Some(&codex_a)).unwrap();
        assert_eq!(vault.join(CODEX_LINK).canonicalize().unwrap(), codex_a.canonicalize().unwrap());

        assert!(relink_codex(&vault, Some(&missing)).is_err());
        assert!(
            vault.join(CODEX_LINK).symlink_metadata().is_ok(),
            "failed relink must NOT remove the original working Codex link"
        );
        assert_eq!(
            vault.join(CODEX_LINK).canonicalize().unwrap(),
            codex_a.canonicalize().unwrap(),
            "original working Codex link must still point at codex_a"
        );
    }

    /// Round-5 Item B regression: symlinked or hard-linked notes/folders must NEVER leak another
    /// bot's private content into `vault::brief` / `vault::prompt` or `map::map`.
    #[cfg(unix)]
    #[test]
    fn r5_b_symlink_and_hardlink_cannot_leak_other_bot_note_into_brief_or_map() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots/Alpha")).unwrap();
        std::fs::create_dir_all(vault.join("Bots/Beta")).unwrap();
        std::fs::write(
            vault.join("Bots/Beta.md"),
            "---\nsummary: beta_summary_secret_r5\n---\n\n# Beta\n\nbeta_brief_secret_r5\n",
        )
        .unwrap();
        std::fs::write(
            vault.join("Bots/Beta/private.md"),
            "---\nsummary: beta_folder_summary_r5\n---\n\n# Beta Private\n\nbeta_folder_secret_r5\n",
        )
        .unwrap();

        // Symlink Alpha's own brief note `Bots/Alpha.md` -> `Bots/Beta.md`.
        std::os::unix::fs::symlink(vault.join("Bots/Beta.md"), vault.join("Bots/Alpha.md")).unwrap();
        // Symlink a subfolder inside Alpha's folder -> `Bots/Beta` and hard-link a private note into Alpha's folder.
        std::os::unix::fs::symlink(vault.join("Bots/Beta"), vault.join("Bots/Alpha/sub")).unwrap();
        std::fs::hard_link(vault.join("Bots/Beta/private.md"), vault.join("Bots/Alpha/linked.md")).unwrap();

        let alpha = NoteOwner {
            name: "Alpha".into(),
            instructions: String::new(),
        };
        let b = brief(&vault, &alpha);
        assert!(
            b.as_deref().is_none_or(|s| !s.contains("beta_brief_secret_r5")),
            "brief() must not follow symlink to Beta's private note: {b:?}"
        );

        clear_cache();
        let p = prompt(&vault, &alpha, None, false, Depth::Notes);
        assert!(
            !p.contains("beta_brief_secret_r5"),
            "prompt() must not leak Beta's brief content via symlink: {p}"
        );
        assert!(
            !p.contains("beta_summary_secret_r5"),
            "map in prompt() must not leak Beta's summary via symlink: {p}"
        );
        assert!(
            !p.contains("beta_folder_summary_r5"),
            "map in prompt() must not leak Beta's folder summary via symlink or hard link: {p}"
        );
    }

    /// Round-6 Item 1a regression: renaming a bot or team note containing invalid UTF-8 must NOT
    /// write lossy replacement characters or delete the original.
    #[test]
    fn r6_1a_rename_invalid_utf8_note_fails_and_preserves_original_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots")).unwrap();
        std::fs::create_dir_all(vault.join("Departments")).unwrap();

        let raw_bytes: &[u8] = b"---\ntype: bot\n---\n# OldBot\nraw:\xff\xfe\xfd\n";
        let bot_from = vault.join("Bots/OldBot.md");
        let bot_to = vault.join("Bots/NewBot.md");
        std::fs::write(&bot_from, raw_bytes).unwrap();
        let old = NoteOwner { name: "OldBot".into(), instructions: String::new() };
        let new = NoteOwner { name: "NewBot".into(), instructions: String::new() };
        let res = rename_bot(&vault, &old, &new);
        assert!(res.is_err(), "rename_bot on invalid UTF-8 must fail instead of writing lossy bytes");
        assert_eq!(std::fs::read(&bot_from).unwrap(), raw_bytes, "original bot note bytes must stay intact");
        assert!(!bot_to.exists(), "lossy destination bot note must not be created");

        let team_bytes: &[u8] = b"---\ntype: department\n---\n# OldTeam\nraw:\xff\xfe\xfd\n";
        let team_from = vault.join("Departments/OldTeam.md");
        let team_to = vault.join("Departments/NewTeam.md");
        std::fs::write(&team_from, team_bytes).unwrap();
        let res_team = rename_team_note(&vault, "OldTeam", "NewTeam");
        assert!(res_team.is_err(), "rename_team_note on invalid UTF-8 must fail instead of writing lossy bytes");
        assert_eq!(std::fs::read(&team_from).unwrap(), team_bytes, "original team note bytes must stay intact");
        assert!(!team_to.exists(), "lossy destination team note must not be created");
    }

    /// Round-6 Item 1b regression: renaming a hard-linked or symlinked bot/team note refuses and
    /// loses zero data (leaves original and linked target intact, creates no empty/corrupt destination).
    #[cfg(unix)]
    #[test]
    fn r6_1b_rename_refused_symlink_or_hardlink_loses_no_data() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("memory");
        std::fs::create_dir_all(vault.join("Bots")).unwrap();
        std::fs::create_dir_all(vault.join("Departments")).unwrap();

        // Symlinked bot note.
        let target = vault.join("Bots/RealTarget.md");
        std::fs::write(&target, "# RealTarget\nkeep_me_symlink\n").unwrap();
        let sym_from = vault.join("Bots/SymBot.md");
        std::os::unix::fs::symlink(&target, &sym_from).unwrap();
        let old_sym = NoteOwner { name: "SymBot".into(), instructions: String::new() };
        let new_sym = NoteOwner { name: "SymBotRenamed".into(), instructions: String::new() };
        assert!(rename_bot(&vault, &old_sym, &new_sym).is_err());
        assert!(sym_from.symlink_metadata().is_ok(), "symlink source must not be deleted on failure");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "# RealTarget\nkeep_me_symlink\n");
        assert!(!vault.join("Bots/SymBotRenamed.md").exists());

        // Hard-linked team note.
        let hard_other = vault.join("Departments/LinkedCopy.md");
        std::fs::write(&hard_other, "# HardTeam\nkeep_me_hardlink\n").unwrap();
        let hard_from = vault.join("Departments/HardTeam.md");
        std::fs::hard_link(&hard_other, &hard_from).unwrap();
        assert!(rename_team_note(&vault, "HardTeam", "HardTeamRenamed").is_err());
        assert!(hard_from.is_file(), "hard-linked source must not be deleted on failure");
        assert_eq!(std::fs::read_to_string(&hard_from).unwrap(), "# HardTeam\nkeep_me_hardlink\n");
        assert!(!vault.join("Departments/HardTeamRenamed.md").exists());
    }
}
