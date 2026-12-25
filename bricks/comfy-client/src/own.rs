//! Starts ComfyUI when it's needed and stops it when idle.
//!
//! ComfyUI shares the graphics cards with the local models, so one left running keeps their
//! memory. Catbot stops the ComfyUI it started once nothing has used it for a while and its
//! queue is empty. One that somebody else started is used as it is and never stopped.
//!
//! It is started as its own README says, `python main.py`, with the folder's own Python,
//! listening on this computer only.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

/// How long ComfyUI may take to start: it reads every model folder and loads every custom node.
const START: Duration = Duration::from_secs(180);

/// Whether a folder holds ComfyUI: its `main.py` and its `comfy` folder.
pub fn is_install(folder: &Path) -> bool {
    folder.join("main.py").is_file() && folder.join("comfy").is_dir()
}

/// The Python a folder runs with: its own environment's, else the computer's.
fn python(folder: &Path) -> Option<PathBuf> {
    let inside: &[&str] = if cfg!(windows) { &[".venv/Scripts/python.exe", "venv/Scripts/python.exe", "../python_embeded/python.exe"] } else { &[".venv/bin/python", "venv/bin/python"] };
    let on_path = || {
        let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        ["python3", "python"].iter().flat_map(|n| dirs.iter().map(move |d| d.join(n))).find(|p| p.is_file())
    };
    inside.iter().map(|p| folder.join(p)).find(|p| p.is_file()).or_else(on_path)
}

fn folders_in(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|p| p.is_dir()).collect();
    found.sort();
    found
}

/// The ComfyUI installs in these folders and one level below: folders whose name starts
/// "comfyui" in any case (ComfyUI, ComfyUI-AMD, comfyui_portable…). Hidden folders aren't opened.
pub fn look(roots: &[PathBuf]) -> Vec<PathBuf> {
    let named = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("comfyui"));
    let hidden = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
    let mut found = Vec::new();
    for root in roots {
        let top = folders_in(root);
        let below: Vec<PathBuf> = top.iter().filter(|p| !hidden(p) && !named(p)).flat_map(|p| folders_in(p)).collect();
        for folder in top.into_iter().chain(below) {
            if named(&folder) && is_install(&folder) && !found.contains(&folder) {
                found.push(folder);
            }
        }
    }
    found
}

/// The port of an address on this computer (`http://127.0.0.1:8188`): Catbot starts ComfyUI
/// only here.
pub fn local_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://")?;
    let (host, port) = rest.trim_end_matches('/').rsplit_once(':')?;
    matches!(host, "127.0.0.1" | "localhost").then(|| port.parse().ok()).flatten()
}

/// The ComfyUI Catbot started.
struct Running {
    child: tokio::process::Child,
    folder: PathBuf,
    url: String,
}

pub(crate) struct Own {
    /// Where to look for ComfyUI folders.
    roots: Vec<PathBuf>,
    idle: Duration,
    http: reqwest::Client,
    running: tokio::sync::Mutex<Option<Running>>,
    problem: Mutex<Option<String>>,
    used: Mutex<Instant>,
    found: Mutex<Option<(Instant, Vec<PathBuf>)>>,
}

impl Own {
    pub fn new(roots: Vec<PathBuf>, idle: Duration, http: reqwest::Client) -> Self {
        Self { roots, idle, http, running: Default::default(), problem: Default::default(), used: Mutex::new(Instant::now()), found: Default::default() }
    }

    /// Every folder Catbot may start: those the person added, then those it found (looked for
    /// again after a minute).
    pub fn installs(&self, added: &[String]) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = added.iter().map(PathBuf::from).filter(|p| is_install(p)).collect();
        let mut kept = self.found.lock().unwrap();
        let list = match kept.as_ref() {
            Some((at, list)) if at.elapsed() < Duration::from_secs(60) => list.clone(),
            _ => {
                let list = look(&self.roots);
                *kept = Some((Instant::now(), list.clone()));
                list
            }
        };
        all.extend(list.into_iter().filter(|f| !added.iter().any(|a| Path::new(a) == f)));
        all
    }

    /// The folder Catbot starts: the one picked, while it's still there, else the first.
    pub fn chosen(&self, added: &[String], picked: &str) -> Option<PathBuf> {
        let all = self.installs(added);
        all.iter().find(|p| p.as_os_str() == picked).cloned().or_else(|| all.into_iter().next())
    }

    /// Why Catbot couldn't start ComfyUI the last time it tried.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap().clone()
    }

    pub fn used(&self) {
        *self.used.lock().unwrap() = Instant::now();
    }

    /// The folder of the ComfyUI Catbot started, while it runs.
    pub async fn running(&self) -> Option<PathBuf> {
        let mut guard = self.running.lock().await;
        let own = guard.as_mut()?;
        matches!(own.child.try_wait(), Ok(None)).then(|| own.folder.clone())
    }

    pub async fn stop(&self) {
        if let Some(mut old) = self.running.lock().await.take() {
            let _ = old.child.kill().await;
        }
    }

    async fn answers(&self, url: &str) -> bool {
        self.http.get(format!("{url}/system_stats")).timeout(Duration::from_secs(3)).send().await.is_ok_and(|r| r.status().is_success())
    }

    /// Whether anything runs or waits in ComfyUI's queue. None: it didn't say.
    async fn working(&self, url: &str) -> Option<bool> {
        let answer = self.http.get(format!("{url}/queue")).timeout(Duration::from_secs(5)).send().await.ok()?;
        let queue: Value = answer.json().await.ok()?;
        let any = |key: &str| queue[key].as_array().is_some_and(|q| !q.is_empty());
        Some(any("queue_running") || any("queue_pending"))
    }

    /// ComfyUI answering at `url`, started from `folder` if it isn't. One that answers already is
    /// used as it is, whoever started it.
    pub async fn ensure(self: &Arc<Self>, url: &str, folder: Option<PathBuf>) -> Result<(), String> {
        self.used();
        if self.answers(url).await {
            return Ok(());
        }
        let mut guard = self.running.lock().await;
        // Another call may have started it while this one waited its turn.
        if self.answers(url).await {
            return Ok(());
        }
        // Catbot's own, and not answering: it ended, or it's stuck.
        if let Some(mut old) = guard.take() {
            let _ = old.child.kill().await;
        }
        let started = self.start(url, folder).await;
        *self.problem.lock().unwrap() = started.as_ref().err().cloned();
        let (child, folder) = started?;
        *guard = Some(Running { child, folder, url: url.into() });
        drop(guard);
        self.used();
        tokio::spawn(Arc::clone(self).stop_when_idle());
        Ok(())
    }

    async fn start(&self, url: &str, folder: Option<PathBuf>) -> Result<(tokio::process::Child, PathBuf), String> {
        let port = local_port(url).ok_or_else(|| format!("ComfyUI isn't answering at {url}. Catbot starts ComfyUI only on this computer (an address like http://127.0.0.1:8188)."))?;
        let folder = folder.ok_or_else(|| format!("ComfyUI isn't answering at {url}, and Catbot found no ComfyUI folder to start. Add its folder in Settings, ComfyUI, or start ComfyUI yourself."))?;
        let python = python(&folder).ok_or_else(|| format!("Catbot found no Python to start ComfyUI with: {} has no .venv or venv, and python3 isn't installed.", folder.display()))?;
        let mut command = tokio::process::Command::new(&python);
        command
            .args(["main.py", "--listen", "127.0.0.1", "--port", &port.to_string()])
            .current_dir(&folder)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        // SAFETY: prctl only asks Linux to stop this ComfyUI when Catbot ends, even if it crashes.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|e| format!("Catbot couldn't start ComfyUI ({} main.py in {}): {e}", python.display(), folder.display()))?;
        // The last few lines it says are kept, for when it doesn't start.
        let said: Arc<Mutex<VecDeque<String>>> = Arc::default();
        if let Some(stderr) = child.stderr.take() {
            let said = Arc::clone(&said);
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut lines = tokio::io::BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let line: String = line.chars().take(300).collect();
                    let mut said = said.lock().unwrap();
                    if said.len() == 6 {
                        said.pop_front();
                    }
                    said.push_back(line);
                }
            });
        }
        let last_said = || said.lock().unwrap().iter().cloned().collect::<Vec<_>>().join(" / ");
        let since = Instant::now();
        while since.elapsed() < START {
            if let Ok(Some(status)) = child.try_wait() {
                // Its last lines may still be on their way.
                tokio::time::sleep(Duration::from_millis(200)).await;
                return Err(format!("ComfyUI stopped as it started ({status}), from {}. It said: {}", folder.display(), last_said()));
            }
            if self.answers(url).await {
                return Ok((child, folder));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let _ = child.kill().await;
        Err(format!("ComfyUI didn't answer at {url} within {} minutes of starting, so Catbot stopped it. It said: {}", START.as_secs() / 60, last_said()))
    }

    /// Stops Catbot's ComfyUI once nothing has used it for a while and its queue is empty. Ends
    /// when that ComfyUI is gone, however it went.
    async fn stop_when_idle(self: Arc<Self>) {
        loop {
            tokio::time::sleep((self.idle / 4).clamp(Duration::from_millis(100), Duration::from_secs(30))).await;
            let mut guard = self.running.lock().await;
            let Some(own) = guard.as_mut() else { return };
            if !matches!(own.child.try_wait(), Ok(None)) {
                guard.take();
                return;
            }
            let unused = self.used.lock().unwrap().elapsed();
            if unused < self.idle {
                continue;
            }
            // A job still running or waiting counts as use: a long video isn't cut off.
            if self.working(&own.url).await == Some(true) {
                self.used();
                continue;
            }
            if let Some(mut old) = guard.take() {
                let _ = old.child.kill().await;
            }
            return;
        }
    }
}
