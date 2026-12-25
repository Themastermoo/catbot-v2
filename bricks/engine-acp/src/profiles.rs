//! How each agent program is started: its arguments, its sign-in methods and its environment.

use std::path::PathBuf;

use engine_kit::Homes;
use engine_port::ApprovalMode;

pub struct Profile {
    pub id: &'static str,
    /// The arguments for an approval level and a model ("" for its own).
    args: fn(&Homes, ApprovalMode, &str) -> Vec<String>,
    /// ACP sign-in methods to ask for at the start of each turn, when it offers them.
    pub(crate) auth: &'static [&'static str],
    /// The ACP method that signs it in through its own page.
    pub page_sign_in: Option<&'static str>,
}

impl Profile {
    pub fn args(&self, homes: &Homes, mode: ApprovalMode, model: &str) -> Vec<String> {
        (self.args)(homes, mode, model)
    }

    /// What it needs in its environment.
    pub fn env(&self, homes: &Homes) -> std::io::Result<Vec<(&'static str, String)>> {
        match self.id {
            "antigravity" => antigravity_env(homes),
            // Its ACP mode is still marked experimental.
            "muse-code" => Ok(vec![("MUSE_EXPERIMENTAL_ACP", "on".into())]),
            _ => Ok(Vec::new()),
        }
    }
}

pub fn profile(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

const fn plain(id: &'static str, args: fn(&Homes, ApprovalMode, &str) -> Vec<String>) -> Profile {
    Profile { id, args, auth: &[], page_sign_in: None }
}

static PROFILES: &[Profile] = &[
    Profile { auth: &["cached_token", "grok.com"], ..plain("grok-cli", grok) },
    plain("copilot", |_, _, _| words(&["--acp", "--stdio"])),
    plain("cursor", cursor),
    plain("opencode", acp_word),
    plain("qwen", qwen),
    plain("kimi", |_, _, model| [model_flag("-m", model), words(&["acp"])].concat()),
    plain("droid", |_, _, _| words(&["exec", "-o", "acp"])),
    plain("cline", |_, _, _| words(&["--acp", "--auto-approve", "false"])),
    Profile { auth: &["aws-builder-id", "aws-iam-identity-center", "kiro-login"], ..plain("kiro", |_, _, _| words(&["acp", "--agent-engine=v3", "--auth-method=cli"])) },
    plain("hermes", acp_word),
    plain("deepseek-harness", |_, _, _| words(&["--profile", "acp"])),
    // A third-party screen for the unmodified program: it only ever talks to the program itself.
    plain("antigravity", |homes, _, _| [antigravity_acp(homes), words(&["--process-per-session"])].concat()),
    Profile { page_sign_in: Some("muse-login"), ..plain("muse-code", acp_word) },
    Profile { auth: &["agent"], ..plain("omp", acp_word) },
    plain("command-code", acp_word),
];

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(|w| w.to_string()).collect()
}

fn acp_word(_: &Homes, _: ApprovalMode, _: &str) -> Vec<String> {
    words(&["acp"])
}

fn model_flag(flag: &str, model: &str) -> Vec<String> {
    if model.is_empty() { Vec::new() } else { words(&[flag, model]) }
}

fn grok(_: &Homes, mode: ApprovalMode, model: &str) -> Vec<String> {
    // It has no plan mode over ACP; Catbot refuses the changes itself.
    let level = if mode == ApprovalMode::Plan { "default" } else { mode.as_str() };
    [words(&["--permission-mode", level, "agent"]), model_flag("-m", model), words(&["stdio"])].concat()
}

fn cursor(_: &Homes, mode: ApprovalMode, model: &str) -> Vec<String> {
    let level = match mode {
        ApprovalMode::BypassPermissions => words(&["--force"]),
        ApprovalMode::Auto => words(&["--auto-review"]),
        _ => Vec::new(),
    };
    [level, model_flag("--model", model), words(&["acp"])].concat()
}

fn qwen(_: &Homes, mode: ApprovalMode, _: &str) -> Vec<String> {
    let level = match mode {
        ApprovalMode::BypassPermissions => words(&["--yolo"]),
        ApprovalMode::Auto => words(&["--approval-mode", "auto"]),
        ApprovalMode::AcceptEdits => words(&["--approval-mode", "auto-edit"]),
        _ => Vec::new(),
    };
    [words(&["--acp"]), level].concat()
}

/// Catbot's own Google profile for Antigravity, so the person's `~/.gemini` stays theirs.
fn antigravity_profile(homes: &Homes) -> PathBuf {
    homes.agent("antigravity").join("profile")
}

/// `acp` on that profile: what its turns and its sign-in both start with.
pub fn antigravity_acp(homes: &Homes) -> Vec<String> {
    [words(&["acp", "--gemini-dir"]), vec![antigravity_profile(homes).to_string_lossy().into_owned()], words(&["--app-data-dir", "antigravity-acp"])].concat()
}

fn antigravity_env(homes: &Homes) -> std::io::Result<Vec<(&'static str, String)>> {
    let profile = antigravity_profile(homes);
    let acp = profile.join("antigravity-acp");
    std::fs::create_dir_all(&acp)?;
    let settings = acp.join("settings.json");
    if !settings.is_file() {
        std::fs::write(&settings, "{\"auth\":{\"type\":\"oauth-personal\"}}\n")?;
    }
    #[cfg(unix)]
    std::fs::set_permissions(&profile, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(vec![
        ("GEMINI_HOME", profile.to_string_lossy().into_owned()),
        // Its sign-in stays in that profile. The system's keyring would be shared with the
        // person's own Antigravity, and replace its sign-in.
        ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1".into()),
        // Catbot keeps the version whose checksum it knows.
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "true".into()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_program_starts_its_own_way() {
        let homes = Homes::at("/c", "/u");
        let args = |id, mode, model| profile(id).unwrap().args(&homes, mode, model).join(" ");
        assert_eq!(args("grok-cli", ApprovalMode::Plan, "grok-4.7"), "--permission-mode default agent -m grok-4.7 stdio");
        assert_eq!(args("cursor", ApprovalMode::BypassPermissions, ""), "--force acp");
        assert_eq!(args("antigravity", ApprovalMode::Default, "x"), "acp --gemini-dir /c/agents/antigravity/profile --app-data-dir antigravity-acp --process-per-session");
    }
}
