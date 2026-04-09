//! Nested Git repository in the user [`Config::workspace_dir`](crate::config::Config).
//!
//! The ZeroClaw **source** repository should not track `~/.zeroclaw/`. The agent workspace
//! directory (default `~/.zeroclaw/workspace`) gets its own optional `git` repo so shell/git
//! tools can make reversible edits without touching the upstream ZeroClaw checkout.

use std::path::Path;
use std::process::Command;

const DEFAULT_WORKSPACE_GITIGNORE: &str = r#"# ZeroClaw user workspace (not the ZeroClaw source tree)
.env
.env.*
*.log
node_modules/
target/
.DS_Store
Thumbs.db
"#;

/// If `workspace_dir` has no `.git`, run `git init` and seed a minimal `.gitignore`.
///
/// No-op when `git` is missing or `git init` fails (e.g. read-only FS). Existing `.git` is never overwritten.
pub fn ensure_nested_git_for_workspace(workspace_dir: &Path) {
    if workspace_dir.as_os_str().is_empty() {
        return;
    }
    let git_dir = workspace_dir.join(".git");
    if git_dir.exists() {
        return;
    }

    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(workspace_dir)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    if !ok {
        tracing::debug!(
            path = %workspace_dir.display(),
            "workspace git init skipped (git not available or failed)"
        );
        return;
    }

    let gitignore = workspace_dir.join(".gitignore");
    if gitignore.exists() {
        return;
    }
    if let Err(e) = std::fs::write(&gitignore, DEFAULT_WORKSPACE_GITIGNORE) {
        tracing::warn!(
            error = %e,
            path = %gitignore.display(),
            "failed to write default workspace .gitignore"
        );
    }
}
