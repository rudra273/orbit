//! `orbit`: the command-line client. Imports history into a running Orbit server, captures
//! agent sessions live through hooks, and manages which clients may read the brain.

mod artifact;
mod client;
mod export;
mod grant;
mod hook;
mod import;
mod mcp_stdio;
mod setup;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "orbit", about = "Orbit command-line client")]
struct Cli {
    /// Orbit server URL.
    #[arg(long, env = "ORBIT_URL", default_value = "http://127.0.0.1:8787", global = true)]
    url: String,
    /// Bearer token for the server.
    #[arg(long, env = "ORBIT_TOKEN", hide_env_values = true, global = true)]
    token: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Connect local AI clients to Orbit's MCP server.
    Setup(setup::Options),
    /// Bridge a local client's MCP stdio transport to Orbit's HTTP endpoint.
    #[command(hide = true)]
    McpStdio,
    /// Import an agent's session history.
    Import {
        #[command(subcommand)]
        from: Source,
        /// Parse and report, without sending anything.
        #[arg(long, global = true)]
        dry_run: bool,
        /// Tool output above this size is skipped, never truncated.
        #[arg(long, default_value_t = 16 * 1024, global = true)]
        max_tool_output_bytes: usize,
    },
    /// Projects: bind this repository to a project.
    Project {
        #[command(subcommand)]
        action: ProjectCommand,
    },
    /// Write what Orbit knows in another format.
    Export {
        #[command(subcommand)]
        what: ExportCommand,
    },
    /// Run as an agent hook: reads the hook's JSON on stdin and stores the session's new turns.
    Hook {
        #[command(subcommand)]
        agent: HookAgent,
    },
    /// Grants: which MCP clients may read and write which memory.
    Grant {
        #[command(subcommand)]
        action: GrantCommand,
    },
}

#[derive(Subcommand, Clone)]
pub enum GrantCommand {
    /// Grant a client access and print a static token for it (shown once). For MCP clients
    /// that cannot do OAuth; OAuth clients get theirs on the consent page.
    Create {
        /// A stable name for the client, such as local-llama.
        client_id: String,
        /// coding-agent, read-only or full.
        #[arg(long, value_enum, default_value_t = grant::Profile::CodingAgent)]
        profile: grant::Profile,
        /// A project it may see; repeat for more. Without any, every project.
        #[arg(long = "project")]
        projects: Vec<String>,
        /// Leave out memory that belongs to no project.
        #[arg(long)]
        no_general: bool,
        /// The highest sensitivity it may see: public, work, personal or sensitive.
        #[arg(long)]
        ceiling: Option<String>,
        #[arg(long, default_value_t = 90)]
        days: i64,
    },
    /// Every grant, with whether it is active.
    List,
    /// Revoke a grant (gr_…) and every token issued under it.
    Revoke { id: String },
}

#[derive(Subcommand, Clone)]
pub enum ProjectCommand {
    /// Tie this repository's git remote, root commit and folder to the named project.
    Bind { name: String },
}

#[derive(Subcommand, Clone)]
pub enum ExportCommand {
    /// The project's living brief as an AGENTS.md file.
    AgentsMd {
        /// The project, when this repository is not bound to one.
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value = "AGENTS.md")]
        out: PathBuf,
    },
}

#[derive(Subcommand, Clone)]
pub enum HookAgent {
    /// Claude Code; register on the Stop event (see the README).
    ClaudeCode,
}

#[derive(Subcommand, Clone)]
pub enum Source {
    /// Claude Code sessions (default: ~/.claude/projects).
    ClaudeCode {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Codex sessions (default: ~/.codex/sessions).
    Codex {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// A project instruction file such as AGENTS.md or CLAUDE.md, as the user's own artefact.
    AgentsMd {
        #[arg(default_value = "AGENTS.md")]
        path: PathBuf,
    },
    /// Any other file in a repository you control (Cargo.toml, package.json, a lockfile, a
    /// config): what it shows is stored as observed, not as something you said.
    Artifact {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Setup(options) => setup::run(&cli.url, cli.token, options).await,
        Command::McpStdio => mcp_stdio::run(&cli.url).await,
        Command::Import {
            from,
            dry_run,
            max_tool_output_bytes,
        } => {
            let options = orbit_import::Options { max_tool_output_bytes };
            let client = if dry_run {
                None
            } else {
                let token = cli.token.ok_or_else(|| anyhow::anyhow!("ORBIT_TOKEN is not set"))?;
                Some(client::Client::new(cli.url, token))
            };
            match &from {
                Source::AgentsMd { path } => {
                    let client = client.ok_or_else(|| anyhow::anyhow!("--dry-run is not supported for files"))?;
                    return artifact::agents_md(&client, path).await;
                }
                Source::Artifact { paths } => {
                    let client = client.ok_or_else(|| anyhow::anyhow!("--dry-run is not supported for files"))?;
                    for path in paths {
                        artifact::artifact(&client, path).await?;
                    }
                    return Ok(());
                }
                _ => {}
            }
            import::run(&from, &options, client.as_ref()).await
        }
        Command::Project { action } => {
            let client = authed(cli.url, cli.token)?;
            match action {
                ProjectCommand::Bind { name } => export::bind(&client, &name).await,
            }
        }
        Command::Export { what } => {
            let client = authed(cli.url, cli.token)?;
            match what {
                ExportCommand::AgentsMd { project, out } => export::agents_md(&client, project, &out).await,
            }
        }
        Command::Grant { action } => {
            let client = authed(cli.url, cli.token)?;
            grant::run(&client, action).await
        }
        Command::Hook { agent } => {
            let Some(token) = cli.token else {
                eprintln!("orbit hook: ORBIT_TOKEN is not set");
                return Ok(());
            };
            let client = client::Client::new(cli.url, token);
            match agent {
                HookAgent::ClaudeCode => hook::claude_code(&client).await,
            }
            Ok(())
        }
    }
}

fn authed(url: String, token: Option<String>) -> anyhow::Result<client::Client> {
    let token = token.ok_or_else(|| anyhow::anyhow!("ORBIT_TOKEN is not set"))?;
    Ok(client::Client::new(url, token))
}
