//! `orbit grant`: create, list and revoke grants through the owner's REST interface.

use crate::{GrantCommand, client::Client};
use serde_json::{Value, json};

/// The grant profiles, as `orbit-auth` names them.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Profile {
    CodingAgent,
    ReadOnly,
    Full,
}

impl Profile {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Profile::CodingAgent => "coding_agent",
            Profile::ReadOnly => "read_only",
            Profile::Full => "full",
        }
    }
}

pub async fn run(client: &Client, action: GrantCommand) -> anyhow::Result<()> {
    match action {
        GrantCommand::Create {
            client_id,
            profile,
            projects,
            no_general,
            ceiling,
            days,
        } => {
            let body = json!({
                "client_id": client_id,
                "profile": profile.as_str(),
                "projects": if projects.is_empty() { Value::Null } else { json!(projects) },
                "include_general": !no_general,
                "ceiling": ceiling,
                "expires_in_days": days,
            });
            let created = client.call("/v1/grants", &body).await?;
            println!("grant    {}", created["grant"]["id"].as_str().unwrap_or_default());
            println!("resource {}", created["resource"].as_str().unwrap_or_default());
            println!("token    {}", created["token"].as_str().unwrap_or_default());
            eprintln!("The token is shown once. Configure the client with: Authorization: Bearer <token>");
        }
        GrantCommand::List => {
            let grants = client.request(reqwest::Method::GET, "/v1/grants", None).await?;
            for g in grants.as_array().into_iter().flatten() {
                let projects = match &g["projects"] {
                    Value::Array(p) => p.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(","),
                    _ => "all".into(),
                };
                println!(
                    "{}  {:<8} {:<24} {:<13} projects={} general={} ceiling={} expires={}",
                    g["id"].as_str().unwrap_or_default(),
                    if g["active"].as_bool() == Some(true) {
                        "active"
                    } else {
                        "inactive"
                    },
                    g["client_id"].as_str().unwrap_or_default(),
                    g["profile"].as_str().unwrap_or_default(),
                    projects,
                    g["include_general"],
                    g["ceiling"].as_str().unwrap_or_default(),
                    g["expires_at"].as_str().unwrap_or_default(),
                );
            }
        }
        GrantCommand::Revoke { id } => {
            let r = client
                .request(reqwest::Method::DELETE, &format!("/v1/grants/{id}"), None)
                .await?;
            println!(
                "{}",
                if r["revoked"] == true {
                    "revoked"
                } else {
                    "already inactive"
                }
            );
        }
    }
    Ok(())
}
