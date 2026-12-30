//! Embeds the multi-resolution Catbot V2 `.ico` into `CatbotV2.exe` on Windows builds.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/catbot-v2.ico");
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let ico = manifest_dir.join("assets/icon/catbot-v2.ico");
    if !ico.is_file() {
        return;
    }

    let rc_path = out_dir.join("catbot-v2-icon.rc");
    let res_obj = out_dir.join("catbot-v2-icon.o");
    let ico_escaped = ico.to_string_lossy().replace('\\', "/");
    let rc_content = format!("1 ICON \"{ico_escaped}\"\n");
    if std::fs::write(&rc_path, rc_content).is_err() {
        return;
    }

    // Prefer GNU cross-windres on Linux hosts, fall back to native windres on Windows hosts.
    let windres = ["x86_64-w64-mingw32-windres", "windres"]
        .into_iter()
        .find(|bin| Command::new(bin).arg("--version").output().is_ok());

    if let Some(bin) = windres {
        let status = Command::new(bin)
            .args(["-O", "coff", "-i"])
            .arg(&rc_path)
            .arg("-o")
            .arg(&res_obj)
            .status();
        if status.is_ok_and(|s| s.success()) {
            println!("cargo:rustc-link-arg-bin=catbot-v2={}", res_obj.display());
        }
    }
}
