//! `orbit export agents-md`: write a project's living brief as an AGENTS.md file.
//!
//! The project is found from this repository's git remote and root commit, or from `--project`.
//! The file is a view of Orbit's memory with a generated-file header and belief ids in comments;
//! Orbit stays the record ([09 §7](../../../docs/architecture/09-project-memory.md)).

use crate::client::Client;
use std::{path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

pub async fn agents_md(client: &Client, project: Option<String>, out: &Path) -> anyhow::Result<()> {
    let hints = serde_json::json!({
        "name": project,
        "git_remote": git(&["remote", "get-url", "origin"]),
        "root_commit": git(&["rev-list", "--max-parents=0", "HEAD"]).and_then(|s| s.lines().next().map(String::from)),
        "folder": std::env::current_dir().ok().map(|d| d.display().to_string()),
    });
    let result = client
        .call("/v1/project", &serde_json::json!({ "action": "brief", "hints": hints }))
        .await?;
    let Some(markdown) = result["agents_md"].as_str() else {
        anyhow::bail!(
            "Orbit has no project for this repository; bind one with --project <name> after `orbit project bind`"
        );
    };
    std::fs::write(out, markdown)?;
    println!(
        "wrote {} for {}",
        out.display(),
        result["project"].as_str().unwrap_or_default()
    );
    Ok(())
}

/// Binds this repository's git remote, root commit and folder to a named project.
pub async fn bind(client: &Client, name: &str) -> anyhow::Result<()> {
    let hints = serde_json::json!({
        "name": name,
        "git_remote": git(&["remote", "get-url", "origin"]),
        "root_commit": git(&["rev-list", "--max-parents=0", "HEAD"]).and_then(|s| s.lines().next().map(String::from)),
        "folder": std::env::current_dir().ok().map(|d| d.display().to_string()),
    });
    let result = client
        .call("/v1/project", &serde_json::json!({ "action": "bind", "hints": hints }))
        .await?;
    println!(
        "bound this repository to {}",
        result["project"].as_str().unwrap_or(name)
    );
    Ok(())
}
