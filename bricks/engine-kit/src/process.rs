//! Running an AI's program: started without a window, stopped with the turn, its errors read.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::AsyncReadExt;
use tokio::process::{ChildStderr, Command};
use tokio::sync::watch;

use crate::Homes;

/// A program with its three pipes, the installers' folders on its PATH, killed when dropped.
pub fn command(program: &Path, homes: &Homes) -> Command {
    let mut command = Command::new(program);
    command.env("PATH", homes.tool_path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

/// Runs `work` until it ends or the turn is cancelled (None). A cancel drops the work, and with
/// it the program.
pub async fn until_cancelled<T>(cancel: &watch::Receiver<bool>, work: impl Future<Output = T>) -> Option<T> {
    let mut cancel = cancel.clone();
    let stopped = async move {
        if cancel.wait_for(|stop| *stop).await.is_err() {
            // Nobody can cancel any more; that isn't a cancel.
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        biased;
        _ = stopped => None,
        done = work => Some(done),
    }
}

/// Stops the task when dropped.
pub struct AbortOnDrop<T>(pub tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reads a program's error output to its end, keeping only the last `max_bytes`.
pub async fn read_stderr_tail(mut stderr: ChildStderr, max_bytes: usize) -> String {
    let mut tail: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = stderr.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&chunk[..n]);
        if tail.len() > max_bytes {
            tail.drain(..tail.len() - max_bytes);
        }
    }
    String::from_utf8_lossy(&tail).trim().to_string()
}

/// Cuts text for showing, on a character's edge.
pub fn truncate_output(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let cut = (0..=max).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
    format!("{} … [{} more bytes]", &text[..cut], text.len() - cut)
}

/// A folder only this user can open, removed when dropped.
#[derive(Debug)]
pub struct PrivateDir(PathBuf);

impl PrivateDir {
    pub fn new() -> std::io::Result<Self> {
        // Short random name keeps Unix socket paths (`<dir>/approve.sock`) well below macOS's
        // 104-byte `sun_path` limit even under `/var/folders/.../T/`.
        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..16];
        let name = format!("cb-{suffix}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut base = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|d| d.is_dir())
                .unwrap_or_else(std::env::temp_dir);
            if base.as_os_str().len() > 64 {
                let fallback = PathBuf::from("/tmp");
                if fallback.is_dir() {
                    base = fallback;
                }
            }
            let dir = base.join(name);
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
            Ok(Self(dir))
        }
        #[cfg(not(unix))]
        {
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes a new file only this user can read, from its first byte.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn private_dir_socket_path_fits_macos_sun_path_limit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = PrivateDir::new().unwrap();
        let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let sock = dir.path().join("approve.sock");
        assert!(
            sock.as_os_str().len() < 104,
            "socket path too long for macOS sun_path: {} ({} bytes)",
            sock.display(),
            sock.as_os_str().len()
        );
    }
}
