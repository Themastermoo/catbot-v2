//! The page's files: all there, all reachable, and none that could turn a bot's words into HTML.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use catbot_ui::{PAGE_CSP, asset, index, version};

fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

/// Every file under `assets/`, by its path there.
fn on_disk() -> BTreeSet<String> {
    fn walk(at: &Path, root: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(at).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/"));
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(&folder(), &folder(), &mut out);
    out
}

fn scripts() -> Vec<(String, String)> {
    on_disk().into_iter().filter(|p| p.ends_with(".js")).map(|p| { let text = std::fs::read_to_string(folder().join(&p)).unwrap(); (p, text) }).collect()
}

#[test]
fn every_file_in_the_folder_is_served_with_its_type() {
    for path in on_disk().iter().filter(|p| *p != "index.html") {
        let served = if path.starts_with("marks/") { path.clone() } else { format!("v-{}/{path}", version()) };
        let file = asset(&served).unwrap_or_else(|| panic!("{path} is not in the list in lib.rs"));
        let want = match path.rsplit('.').next().unwrap() {
            "js" => "text/javascript; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            _ => "image/png",
        };
        assert_eq!(file.content_type, want, "{path}");
        assert_eq!(file.bytes, std::fs::read(folder().join(path)).unwrap(), "{path}");
    }
}

#[test]
fn every_import_leads_to_a_file() {
    let files = on_disk();
    for (path, text) in scripts() {
        for line in text.lines().filter(|l| l.starts_with("import ") || l.starts_with("export {")) {
            let from = line.rsplit('"').nth(1).unwrap_or_else(|| panic!("{path}: {line}"));
            assert!(from.starts_with("./") || from.starts_with("../"), "{path} imports {from} from outside");
            let mut at: Vec<&str> = path.split('/').collect();
            at.pop();
            for part in from.split('/') {
                match part {
                    "." => {}
                    ".." => { at.pop(); }
                    name => at.push(name),
                }
            }
            assert!(files.contains(&at.join("/")), "{path} imports {from}, which is not there");
            if let (Some(open), Some(close)) = (line.find('{'), line.find('}')) {
                let target_text = std::fs::read_to_string(folder().join(at.join("/"))).unwrap();
                for raw in line[open + 1..close].split(',') {
                    let sym = raw.trim().split(" as ").next().unwrap_or("").trim();
                    if sym.is_empty() { continue; }
                    let exported = target_text.contains(&format!("export function {sym}"))
                        || target_text.contains(&format!("export async function {sym}"))
                        || target_text.contains(&format!("export const {sym}"))
                        || target_text.contains(&format!("export let {sym}"))
                        || target_text.contains(&format!("export class {sym}"))
                        || target_text.lines().any(|l| l.starts_with("export {") && l.contains(sym));
                    assert!(exported, "{path} imports `{sym}` from {from}, which does not export it");
                }
            }
        }
    }
}

#[test]
fn old_versions_and_other_paths_are_not_found() {
    assert!(asset(&format!("v-{}/js/main.js", version())).unwrap().cache_control.contains("immutable"));
    for path in ["v-0000000000000000/js/main.js", "js/main.js", "marks/../style.css", "../Cargo.toml", "index.html", "v-", ""] {
        assert!(asset(path).is_none(), "{path}");
    }
    assert!(index().contains(&format!("/assets/v-{}/js/main.js", version())));
    assert!(!index().contains("{{v}}"));
}

/// A bot's, a file's or a page's words reach the page as text only. Markup is read in one place,
/// for the mascots' own drawings.
#[test]
fn no_script_turns_words_into_html() {
    let ways = ["innerHTML", "outerHTML", "insertAdjacentHTML", "document.write", "createContextualFragment", "DOMParser", "srcdoc", "eval(", "new Function"];
    for (path, text) in scripts() {
        for way in ways {
            let allowed = usize::from(path == "js/mascots.js" && way == "innerHTML");
            assert_eq!(text.matches(way).count(), allowed, "{path} uses {way}");
        }
    }
}

#[test]
fn the_page_needs_no_exception_from_its_policy() {
    assert!(!PAGE_CSP.contains("unsafe") && !PAGE_CSP.contains("http"));
    let page = index();
    assert!(!page.contains("style=") && !page.contains("onclick="), "the policy refuses inline styles and handlers");
    assert_eq!(page.matches("<script").count(), 1);
}
