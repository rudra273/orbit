//! `orbit hook claude-code`: capture a Claude Code session as it happens.
//!
//! Claude Code runs a hook command with a JSON object on standard input that names the session's
//! transcript file (`transcript_path`). Registered on the `Stop` event, this imports that one
//! transcript after every turn; importing is idempotent, so only new turns are stored. A hook must
//! never get in the agent's way: failures are reported on standard error and the exit code is 0.

use crate::client::Client;
use orbit_import::{Options, claude_code};
use serde::Deserialize;
use std::io::Read;

#[derive(Deserialize)]
struct HookInput {
    transcript_path: String,
}

pub async fn claude_code(client: &Client) {
    if let Err(error) = run(client).await {
        eprintln!("orbit hook: {error:#}");
    }
}

async fn run(client: &Client) -> anyhow::Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let hook: HookInput = serde_json::from_str(&input)?;
    let text = std::fs::read_to_string(&hook.transcript_path)?;
    if let Some(import) = claude_code::parse(&text, &Options::default()).import {
        client.send(&import.source, &import.events).await?;
    }
    Ok(())
}
