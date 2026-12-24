//! Confined Workspace Tools and Git Checkpoints (`tools.exec/v1`, `tools.checkpoint/v1`).
//!
//! Enforces strict root path confinement (blocking `..` and symlink/dangling-symlink escapes),
//! zero-nag reads for files explicitly attached to the active thread, fail-closed approval checks
//! with shell-wrapper unwrapping, and exact pre/post-turn git checkpoints with Undo.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use approval_port::{
    ApprovalDecision, ApprovalPort, ApprovalRequest, ApprovalScope, fence_untrusted,
    unwrap_shell_command,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const EXEC_CONTRACT: &str = "tools.exec/v1";
pub const CHECKPOINT_CONTRACT: &str = "tools.checkpoint/v1";

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("path '{0}' escapes workspace root")]
    PathEscape(String),
    #[error("action denied by approval gate: {0}")]
    Denied(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("git checkpoint error: {0}")]
    Git(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointRef {
    pub commit_hash: String,
    pub label: String,
}

/// Resolves `rel_or_abs` strictly inside `root`, blocking `..` and symlink escapes (even dangling ones).
pub fn confine_path(root: &Path, candidate: &Path) -> Result<PathBuf, WorkspaceError> {
    let canonical_root = std::fs::canonicalize(root)?;
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        canonical_root.join(candidate)
    };

    // Walk up until we find an existing ancestor to canonicalize, checking symlinks along the way.
    let mut existing = joined.as_path();
    let mut tail_parts: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        // Also check symlink_metadata to catch dangling symlinks!
        if std::fs::symlink_metadata(existing).is_ok() {
            return Err(WorkspaceError::PathEscape(joined.display().to_string()));
        }
        let Some(name) = existing.file_name() else {
            return Err(WorkspaceError::PathEscape(joined.display().to_string()));
        };
        tail_parts.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return Err(WorkspaceError::PathEscape(joined.display().to_string()));
        };
        existing = parent;
    }

    let mut resolved = std::fs::canonicalize(existing)?;
    for part in tail_parts.into_iter().rev() {
        let p = Path::new(&part);
        if !p
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(WorkspaceError::PathEscape(joined.display().to_string()));
        }
        resolved.push(part);
    }

    if !resolved.starts_with(&canonical_root) {
        return Err(WorkspaceError::PathEscape(joined.display().to_string()));
    }
    Ok(resolved)
}

/// Confined file, shell, and checkpoint executor for one bot workspace.
pub struct WorkspaceTools {
    root: PathBuf,
    bot_id: String,
    approval: Arc<dyn ApprovalPort>,
    /// Files explicitly attached by the user to the active thread (zero-nag read allowed).
    thread_attachments: HashSet<PathBuf>,
}

impl WorkspaceTools {
    pub fn new(
        root: PathBuf,
        bot_id: String,
        approval: Arc<dyn ApprovalPort>,
    ) -> Result<Self, WorkspaceError> {
        std::fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            bot_id,
            approval,
            thread_attachments: HashSet::new(),
        })
    }

    pub fn register_thread_attachment(&mut self, path: &Path) -> Result<(), WorkspaceError> {
        let confined = confine_path(&self.root, path)?;
        self.thread_attachments.insert(confined);
        Ok(())
    }

    /// Reads a file. Attached thread files read with zero prompts (and fenced); other files check approval.
    pub fn read_file(
        &self,
        path: &Path,
        scope: ApprovalScope,
        fenced_untrusted: bool,
    ) -> Result<String, WorkspaceError> {
        let resolved = confine_path(&self.root, path)?;
        let is_attached = self.thread_attachments.contains(&resolved);

        if !is_attached {
            self.require_approval(
                "fs.read",
                format!("Read {}", resolved.display()),
                resolved.display().to_string(),
                scope,
            )?;
        }

        let content = std::fs::read_to_string(&resolved)?;
        if fenced_untrusted || is_attached {
            Ok(fence_untrusted(
                &format!("file:{}", resolved.display()),
                &content,
            ))
        } else {
            Ok(content)
        }
    }

    /// Writes a file strictly inside `root` after approval.
    pub fn write_file(
        &self,
        path: &Path,
        content: &str,
        scope: ApprovalScope,
    ) -> Result<PathBuf, WorkspaceError> {
        let resolved = confine_path(&self.root, path)?;
        self.require_approval(
            "fs.write",
            format!("Write {}", resolved.display()),
            format!("{} bytes -> {}", content.len(), resolved.display()),
            scope,
        )?;
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&resolved, content)?;
        Ok(resolved)
    }

    /// Executes a command inside `root`, unwrapping transparent shell wrappers before approval checks.
    pub fn run_command(
        &self,
        argv: &[&str],
        scope: ApprovalScope,
    ) -> Result<ShellResult, WorkspaceError> {
        let real_argv = unwrap_shell_command(argv);
        let Some((program, args)) = real_argv.split_first() else {
            return Err(WorkspaceError::Denied("empty command".into()));
        };

        self.require_approval(
            &format!("shell.exec:{program}"),
            format!("Run `{}`", real_argv.join(" ")),
            argv.join(" "),
            scope,
        )?;

        let out = Command::new(program)
            .args(args)
            .current_dir(&self.root)
            .output()?;

        Ok(ShellResult {
            exit_code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        })
    }

    /// Initializes a local git checkpoint repo inside `root` if absent, and commits a snapshot.
    pub fn create_checkpoint(&self, label: &str) -> Result<CheckpointRef, WorkspaceError> {
        self.ensure_git_repo()?;
        git_run(&self.root, &["add", "-A"])?;
        // Allow empty commit so pre/post turn checkpoints are always paired cleanly.
        git_run(
            &self.root,
            &[
                "-c",
                "user.name=Catbot Checkpoint",
                "-c",
                "user.email=checkpoint@catbot.local",
                "commit",
                "--allow-empty",
                "-m",
                label,
            ],
        )?;
        let hash = git_stdout(&self.root, &["rev-parse", "HEAD"])?;
        Ok(CheckpointRef {
            commit_hash: hash.trim().to_string(),
            label: label.to_string(),
        })
    }

    /// Restores exact workspace bytes to a prior checkpoint commit.
    pub fn restore_checkpoint(&self, commit_hash: &str) -> Result<(), WorkspaceError> {
        git_run(&self.root, &["reset", "--hard", commit_hash])?;
        git_run(&self.root, &["clean", "-fd"])?;
        Ok(())
    }

    fn ensure_git_repo(&self) -> Result<(), WorkspaceError> {
        if !self.root.join(".git").exists() {
            git_run(&self.root, &["init", "-q"])?;
        }
        Ok(())
    }

    fn require_approval(
        &self,
        action_kind: &str,
        summary: String,
        detail: String,
        proposed_scope: ApprovalScope,
    ) -> Result<(), WorkspaceError> {
        let req = ApprovalRequest {
            request_id: Uuid::new_v4(),
            bot_id: self.bot_id.clone(),
            action_kind: action_kind.to_string(),
            summary,
            detail,
            proposed_scope,
        };
        match self.approval.decide(&req) {
            Ok(ApprovalDecision::Allow(_)) => Ok(()),
            Ok(ApprovalDecision::Deny { reason }) => {
                Err(WorkspaceError::Denied(reason.unwrap_or_else(|| "denied".into())))
            }
            Err(e) => Err(WorkspaceError::Denied(e.to_string())),
        }
    }
}

fn git_run(dir: &Path, args: &[&str]) -> Result<(), WorkspaceError> {
    let out = Command::new("git").args(args).current_dir(dir).output()?;
    if !out.status.success() {
        return Err(WorkspaceError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(())
}

fn git_stdout(dir: &Path, args: &[&str]) -> Result<String, WorkspaceError> {
    let out = Command::new("git").args(args).current_dir(dir).output()?;
    if !out.status.success() {
        return Err(WorkspaceError::Git(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use approval_port::ApprovalError;

    struct StaticApproval(bool);
    impl ApprovalPort for StaticApproval {
        fn decide(&self, req: &ApprovalRequest) -> Result<ApprovalDecision, ApprovalError> {
            if self.0 {
                Ok(ApprovalDecision::Allow(req.proposed_scope.clone()))
            } else {
                Ok(ApprovalDecision::Deny {
                    reason: Some("denied in test".into()),
                })
            }
        }
    }

    #[test]
    fn zero_nag_attached_reads_work_while_escape_and_unapproved_writes_fail() {
        let tmp = tempfile::tempdir().unwrap();
        let attach_file = tmp.path().join("attached.txt");
        std::fs::write(&attach_file, "user-attached notes").unwrap();

        let mut tools = WorkspaceTools::new(
            tmp.path().to_path_buf(),
            "bot-1".into(),
            Arc::new(StaticApproval(false)),
        )
        .unwrap();
        tools.register_thread_attachment(Path::new("attached.txt")).unwrap();

        // Attached file reads with zero prompt and returns fenced content.
        let txt = tools
            .read_file(Path::new("attached.txt"), ApprovalScope::Once, false)
            .unwrap();
        assert!(txt.contains("user-attached notes"));
        assert!(txt.contains("<untrusted_data"));

        // Path escape outside workspace is blocked.
        assert!(matches!(
            confine_path(tmp.path(), Path::new("../outside.txt")),
            Err(WorkspaceError::PathEscape(_))
        ));

        // Unapproved write fails closed.
        assert!(matches!(
            tools.write_file(Path::new("new.txt"), "hi", ApprovalScope::Once),
            Err(WorkspaceError::Denied(_))
        ));
    }

    #[test]
    fn git_checkpoint_restores_exact_pre_turn_bytes_on_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("code.rs");
        std::fs::write(&file, "fn main() { println!(\"v1\"); }\n").unwrap();

        let tools = WorkspaceTools::new(
            tmp.path().to_path_buf(),
            "codemonkey".into(),
            Arc::new(StaticApproval(true)),
        )
        .unwrap();

        let pre = tools.create_checkpoint("pre-turn").unwrap();
        tools
            .write_file(Path::new("code.rs"), "fn main() { panic!(); }\n", ApprovalScope::Once)
            .unwrap();
        tools
            .write_file(Path::new("extra.tmp"), "garbage", ApprovalScope::Once)
            .unwrap();

        tools.restore_checkpoint(&pre.commit_hash).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "fn main() { println!(\"v1\"); }\n"
        );
        assert!(!tmp.path().join("extra.tmp").exists());
    }
}
