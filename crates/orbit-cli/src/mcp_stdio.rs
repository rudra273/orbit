//! Forward MCP messages from a local stdio client to Orbit's stateless HTTP endpoint.

use anyhow::{Context, ensure};
use reqwest::{Client, header};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, Write},
    time::Duration,
};

pub async fn run(origin: &str) -> anyhow::Result<()> {
    let endpoint = crate::setup::endpoint(origin)?;
    let token = env::var("ORBIT_MCP_TOKEN").context("ORBIT_MCP_TOKEN is not configured")?;
    ensure!(token.starts_with("orb_st_"), "expected an Orbit MCP static token");
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()?;
    let mut version: Option<String> = None;
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let request: Value = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(_) => {
                send(
                    &mut output,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
                )?;
                continue;
            }
        };
        let mut http = client
            .post(&endpoint)
            .bearer_auth(&token)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .json(&request);
        if let Some(version) = &version {
            http = http.header("MCP-Protocol-Version", version);
        }

        let result = async {
            let response = http.send().await?.error_for_status()?;
            if response.status() == reqwest::StatusCode::ACCEPTED
                || response.status() == reqwest::StatusCode::NO_CONTENT
            {
                return Ok::<_, reqwest::Error>(None);
            }
            response.json::<Value>().await.map(Some)
        }
        .await;
        match result {
            Ok(Some(response)) => {
                if request["method"] == "initialize" {
                    version = response["result"]["protocolVersion"].as_str().map(str::to_owned);
                }
                send(&mut output, &response)?;
            }
            Ok(None) => {}
            Err(error) => {
                let message = match error.status() {
                    Some(status) => format!("Orbit MCP returned {status}"),
                    None => "Orbit MCP could not be reached or returned an invalid response".into(),
                };
                if let Some(id) = request.get("id") {
                    send(
                        &mut output,
                        &json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32000,"message":message}}),
                    )?;
                } else {
                    eprintln!("{message}");
                }
            }
        }
    }
    Ok(())
}

fn send(out: &mut impl Write, value: &Value) -> anyhow::Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
