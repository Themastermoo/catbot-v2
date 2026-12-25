//! Where Claude Code is, and whether it is signed in.

use std::path::PathBuf;

use engine_kit::Homes;

/// The program and any leading arguments. On Windows, npm's `claude.cmd` can't safely carry
/// Catbot's arguments, so Node runs its script directly.
pub fn locate(homes: &Homes) -> Option<Vec<PathBuf>> {
    if let Some(named) = homes.named_program(crate::ENGINE_ID) {
        return named.map(|p| vec![p]);
    }
    if cfg!(windows) {
        let native = homes.user.join(".local").join("bin").join("claude.exe");
        let found = homes.find_program("claude").filter(|p| p.extension().is_some_and(|x| x == "exe")).or(native.is_file().then_some(native));
        if let Some(exe) = found {
            return Some(vec![exe]);
        }
        let script = PathBuf::from(homes.var("APPDATA")?).join("npm/node_modules/@anthropic-ai/claude-code/cli.js");
        return Some(vec![homes.find_program("node")?, script]).filter(|both| both[1].is_file());
    }
    homes.find_program("claude").map(|p| vec![p])
}

fn credentials(homes: &Homes) -> bool {
    homes.claude().join(".credentials.json").metadata().is_ok_and(|m| m.len() > 0)
}

/// Whether it has a subscription sign-in of its own. A Mac keeps it in the keychain, where Catbot
/// doesn't look: false there.
pub fn subscription(homes: &Homes) -> bool {
    homes.var("CLAUDE_CODE_OAUTH_TOKEN").is_some() || (!cfg!(target_os = "macos") && credentials(homes))
}

/// Whether it is signed in. None when Catbot can't tell (a Mac's keychain).
pub fn signed_in(homes: &Homes) -> Option<bool> {
    if subscription(homes) || homes.var("ANTHROPIC_API_KEY").is_some() {
        return Some(true);
    }
    (!cfg!(target_os = "macos")).then_some(false)
}
