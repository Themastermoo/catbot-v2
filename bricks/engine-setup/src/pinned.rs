//! The programs Catbot downloads itself, because their makers have no installer to run: one version
//! of each, with the SHA-256 of every file.

/// A program Catbot downloads and keeps in its own folder (`<catbot home>/agents/<id>/<version>`).
#[derive(Debug, Clone, Copy)]
pub struct Download {
    pub version: &'static str,
    /// Roughly the room it takes, for the Install button.
    pub size: &'static str,
    pub assets: &'static [Asset],
}

/// One platform's file: where from, its SHA-256, and the program in it.
#[derive(Debug, Clone, Copy)]
pub struct Asset {
    /// As the ACP registry names them: `linux-x86_64`, `windows-aarch64`, `darwin-aarch64`…
    pub platform: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    /// The program, inside the archive (or the file itself when it isn't one).
    pub cmd: &'static str,
    pub pack: Pack,
}

/// How a download is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    /// It is the program itself.
    Plain,
    Zip,
    TarGz,
}

/// Google's Antigravity CLI, as the ACP registry lists it (antigravity-acp/agent.json, read
/// 2026-12-24).
static ANTIGRAVITY_DOWNLOAD: Download = Download {
    version: "1.6.2",
    size: "about 130 MB",
    assets: &[
        Asset { platform: "linux-x86_64", url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.2-5702762789470208/linux-x64/cli_linux_x64.tar.gz", sha256: "5d27b2b25f8a142815bf412d9a0bbde5e0cba4839f04616e6032f142b190736a", cmd: "antigravity", pack: Pack::TarGz },
        Asset { platform: "linux-aarch64", url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.2-5702762789470208/linux-arm/cli_linux_arm64.tar.gz", sha256: "857296f25ea145a2f435690a67bb9b5ffabcf1d6d9841be3d03a3a0cd0b25a69", cmd: "antigravity", pack: Pack::TarGz },
        Asset { platform: "windows-x86_64", url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.2-5702762789470208/windows-x64/cli_windows_x64.exe", sha256: "3f01a04dff7563f0d88090016de55a3efcbc30fce91b129b0e74565474eb1054", cmd: "antigravity.exe", pack: Pack::Plain },
        Asset { platform: "windows-aarch64", url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.2-5702762789470208/windows-arm/cli_windows_arm64.exe", sha256: "ca742caff430143c711c7d8742351ec5a40683a6160f6b9649d47fb36ccc8e3e", cmd: "antigravity.exe", pack: Pack::Plain },
        Asset { platform: "darwin-aarch64", url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.2-5702762789470208/darwin-arm/cli_mac_arm64.tar.gz", sha256: "4efcdc73c64d8b4021f0eab2b448da902fad8d7398c632fc32de66964e82e59a", cmd: "antigravity", pack: Pack::TarGz },
        Asset { platform: "darwin-x86_64", url: "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.2-5702762789470208/darwin-x64/cli_mac_x64.tar.gz", sha256: "a721cb3281d1e503a5e176f2ad6747f163e4a9c89b2293fcc5b2105f1967c2e3", cmd: "antigravity", pack: Pack::TarGz },
    ],
};

/// Meta's Muse Code, as the ACP registry lists it (muse-code/agent.json, read 2026-11-18).
static MUSE_DOWNLOAD: Download = Download {
    version: "1.4.14",
    size: "about 420 MB",
    assets: &[
        Asset { platform: "linux-x86_64", url: "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.14-R7309.1&file=muse-x86-linux", sha256: "0809aac7cb58d18f5022b6d05e02aa1974683c0ec430e5f04d25b60ed17de2da", cmd: "muse", pack: Pack::Plain },
        Asset { platform: "linux-aarch64", url: "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.14-R7309.1&file=muse-aarch64-linux", sha256: "3dc39b8fa26f9963cc2038f2966c0932ed5a39f0f9efb39cc0266a261cbbcf76", cmd: "muse", pack: Pack::Plain },
        Asset { platform: "windows-x86_64", url: "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.14-R7309.1&file=muse-x86-windows.exe", sha256: "20d18c426cc26e9e4b3cc07008ec07ec97e12e466a2be8cd2797b2e0e2018382", cmd: "muse.exe", pack: Pack::Plain },
        Asset { platform: "windows-aarch64", url: "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.14-R7309.1&file=muse-aarch64-windows.exe", sha256: "64cef76cb210de993d31478ee582ef4639bbb212df8912b74f45d40431e66e82", cmd: "muse.exe", pack: Pack::Plain },
        Asset { platform: "darwin-aarch64", url: "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.14-R7309.1&file=muse-aarch64-macos", sha256: "1c96114408acbeade9a8fb79e3b4425e5b64d50425938568aef01bdc04ce2e03", cmd: "muse", pack: Pack::Plain },
        Asset { platform: "darwin-x86_64", url: "https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version=1.4.14-R7309.1&file=muse-x86-macos", sha256: "6da5a12d3298afba45afec929fc385b516084ed28e9504ae29354dbcdfc4089d", cmd: "muse", pack: Pack::Plain },
    ],
};

/// The download for an AI, if Catbot has one for it.
pub fn pinned(engine_id: &str) -> Option<&'static Download> {
    match engine_id {
        "antigravity" => Some(&ANTIGRAVITY_DOWNLOAD),
        "muse-code" => Some(&MUSE_DOWNLOAD),
        _ => None,
    }
}

/// This computer, as the ACP registry names platforms.
pub fn platform() -> String {
    let os = if std::env::consts::OS == "macos" { "darwin" } else { std::env::consts::OS };
    format!("{os}-{}", std::env::consts::ARCH)
}

impl Download {
    /// This computer's file.
    pub fn asset(&self) -> Option<&'static Asset> {
        let platform = platform();
        self.assets.iter().find(|a| a.platform == platform)
    }
}
