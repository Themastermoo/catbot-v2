//! A turn's changes can be seen and taken back, and the person's own git and files stay theirs.

use std::fs;
use std::path::Path;
use std::process::Command;

use workspace_tools::checkpoints::Checkpoints;

/// The person's own git, in their own repository.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Person", "-c", "user.email=person@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Everything about a repository that a checkpoint could spoil. Only git's plumbing, which
/// changes nothing itself.
fn state(dir: &Path) -> (String, String, String, String, Vec<u8>, usize) {
    let objects = walk(&dir.join(".git/objects"));
    (
        git(dir, &["rev-parse", "HEAD"]),
        git(dir, &["symbolic-ref", "HEAD"]),
        git(dir, &["log", "--all", "--oneline"]),
        git(dir, &["ls-files", "--stage"]),
        fs::read(dir.join(".git/index")).unwrap(),
        objects,
    )
}

fn walk(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| if e.path().is_dir() { walk(&e.path()) } else { 1 })
        .sum()
}

#[test]
fn a_folder_with_its_own_repository_keeps_head_branch_index_and_log() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("project");
    fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "-q", "-b", "my-branch"]);
    fs::write(folder.join("main.rs"), "one\n").unwrap();
    git(&folder, &["add", "main.rs"]);
    git(&folder, &["commit", "-q", "-m", "mine"]);
    // Work in progress: one file staged, one not even added.
    fs::write(folder.join("staged.rs"), "staged\n").unwrap();
    git(&folder, &["add", "staged.rs"]);
    fs::write(folder.join("notes.txt"), "never added\n").unwrap();
    let theirs = state(&folder);

    let points = Checkpoints::new(&tmp.path().join("store"), &folder).unwrap();
    let before = points.snapshot("before").unwrap();
    fs::write(folder.join("main.rs"), "two\n").unwrap();
    fs::write(folder.join("made.rs"), "bot\n").unwrap();
    fs::remove_file(folder.join("staged.rs")).unwrap();
    let after = points.snapshot("after").unwrap();
    assert_eq!(state(&folder), theirs, "after the turn");

    let undone = points.undo(&before, &after).unwrap();
    assert_eq!(undone.files, ["made.rs", "main.rs", "staged.rs"]);
    assert!(undone.kept.is_empty());
    assert_eq!(state(&folder), theirs, "after the undo");
    assert_eq!(fs::read_to_string(folder.join("main.rs")).unwrap(), "one\n");
    assert_eq!(fs::read_to_string(folder.join("staged.rs")).unwrap(), "staged\n");
    assert!(!folder.join("made.rs").exists());
    assert_eq!(fs::read_to_string(folder.join("notes.txt")).unwrap(), "never added\n");
}

#[test]
fn a_folder_inside_a_repository_gets_no_repository_of_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let outer = tmp.path().join("outer");
    let folder = outer.join("part");
    fs::create_dir_all(&folder).unwrap();
    git(&outer, &["init", "-q"]);
    fs::write(folder.join("a.txt"), "a\n").unwrap();
    git(&outer, &["add", "."]);
    git(&outer, &["commit", "-q", "-m", "mine"]);
    let theirs = state(&outer);

    let points = Checkpoints::new(&tmp.path().join("store"), &folder).unwrap();
    let before = points.snapshot("before").unwrap();
    fs::write(folder.join("a.txt"), "b\n").unwrap();
    let after = points.snapshot("after").unwrap();
    points.undo(&before, &after).unwrap();

    assert!(!folder.join(".git").exists());
    assert_eq!(state(&outer), theirs);
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "a\n");
}

#[test]
fn an_undo_leaves_files_that_changed_since_and_files_the_turn_did_not_touch() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("f");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(".gitignore"), "secret.env\n").unwrap();
    fs::write(folder.join("secret.env"), "key\n").unwrap();
    fs::write(folder.join("shared.txt"), "start\n").unwrap();
    fs::write(folder.join("gone.txt"), "start\n").unwrap();
    let points = Checkpoints::new(&tmp.path().join("store"), &folder).unwrap();

    let before = points.snapshot("before").unwrap();
    fs::write(folder.join("shared.txt"), "bot\n").unwrap();
    fs::write(folder.join("bot-new.txt"), "bot\n").unwrap();
    fs::write(folder.join("bot-only.txt"), "bot\n").unwrap();
    fs::remove_file(folder.join("gone.txt")).unwrap();
    let after = points.snapshot("after").unwrap();
    // Then the person works on.
    fs::write(folder.join("shared.txt"), "person\n").unwrap();
    fs::write(folder.join("bot-new.txt"), "person\n").unwrap();
    fs::write(folder.join("gone.txt"), "person\n").unwrap();
    fs::write(folder.join("person.txt"), "person\n").unwrap();

    let undone = points.undo(&before, &after).unwrap();
    assert_eq!(undone.files, ["bot-only.txt"]);
    assert_eq!(undone.kept, ["bot-new.txt", "gone.txt", "shared.txt"]);
    for name in ["shared.txt", "bot-new.txt", "gone.txt", "person.txt"] {
        assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), "person\n", "{name}");
    }
    assert_eq!(fs::read_to_string(folder.join("secret.env")).unwrap(), "key\n");

    // The undo can be taken back too.
    let again = points.snapshot("now").unwrap();
    points.undo(&undone.undo_point, &again).unwrap();
    assert_eq!(fs::read_to_string(folder.join("bot-only.txt")).unwrap(), "bot\n");
}

#[test]
fn changes_are_listed_and_bytes_come_back_exactly() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("f");
    fs::create_dir_all(&folder).unwrap();
    // The folder's own attributes would turn the line ends around.
    fs::write(folder.join(".gitattributes"), "* text=auto eol=crlf\n").unwrap();
    let mixed = b"a\r\nb\nc\r\n".as_slice();
    fs::write(folder.join("mixed.txt"), mixed).unwrap();
    fs::write(folder.join("[odd] *name.txt"), "x\n").unwrap();
    let points = Checkpoints::new(&tmp.path().join("store"), &folder).unwrap();
    let before = points.snapshot("before").unwrap();
    fs::write(folder.join("mixed.txt"), "new\n").unwrap();
    fs::remove_file(folder.join("[odd] *name.txt")).unwrap();
    let after = points.snapshot("after").unwrap();

    let list = points.changes(&before, &after).unwrap();
    let seen: Vec<_> = list.iter().map(|f| (f.path.as_str(), f.how.as_str(), f.added, f.removed)).collect();
    assert_eq!(seen, [("[odd] *name.txt", "deleted", Some(0), Some(1)), ("mixed.txt", "changed", Some(1), Some(3))]);
    assert!(points.patch(&before, &after).unwrap().contains("+new"));

    points.undo(&before, &after).unwrap();
    assert_eq!(fs::read(folder.join("mixed.txt")).unwrap(), mixed);
    assert!(folder.join("[odd] *name.txt").exists());
    assert!(points.undo("HEAD~1", &after).is_err(), "only full ids");
}

#[cfg(unix)]
#[test]
fn an_undo_never_writes_through_a_link_or_into_another_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("f");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(folder.join("sub/a.txt"), "a\n").unwrap();
    let inner = folder.join("inner");
    fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    fs::write(inner.join("x"), "1\n").unwrap();
    git(&inner, &["add", "."]);
    git(&inner, &["commit", "-q", "-m", "one"]);

    let points = Checkpoints::new(&tmp.path().join("store"), &folder).unwrap();
    let before = points.snapshot("before").unwrap();
    fs::remove_dir_all(folder.join("sub")).unwrap();
    git(&inner, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let theirs = state(&inner);
    let after = points.snapshot("after").unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("sub")).unwrap();

    let undone = points.undo(&before, &after).unwrap();
    assert_eq!(undone.kept, ["inner", "sub/a.txt"]);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert!(fs::symlink_metadata(folder.join("sub")).unwrap().file_type().is_symlink());
    assert_eq!(state(&inner), theirs);
}

#[test]
fn a_folder_that_holds_catbots_own_store_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(Checkpoints::new(&tmp.path().join("catbot/checkpoints"), tmp.path()).is_err());
}
