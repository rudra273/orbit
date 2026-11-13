//! Safety boundary for disposable benchmark databases.

use anyhow::bail;
use sqlx::{ConnectOptions, Executor, postgres::PgConnectOptions};
use std::str::FromStr;

pub fn options(url: &str) -> anyhow::Result<PgConnectOptions> {
    let options = PgConnectOptions::from_str(url)?;
    let name = options.get_database().unwrap_or_default();
    if !name.starts_with("orbitbench") || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("benchmark database name must start with orbitbench and contain only letters, digits or underscores");
    }
    Ok(options)
}

/// Drops and recreates the benchmark database. Refuses any database not named `orbitbench…`, so a
/// mistyped URL can never wipe a real brain.
pub async fn fresh_database(url: &str) -> anyhow::Result<sqlx::PgPool> {
    let options = options(url)?;
    let name = options.get_database().unwrap_or_default().to_string();
    let mut admin = options.clone().database("postgres").connect().await?;
    admin
        .execute(format!("drop database if exists {name} with (force)").as_str())
        .await?;
    admin.execute(format!("create database {name}").as_str()).await?;
    Ok(sqlx::PgPool::connect_with(options).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_owner_database_and_unsafe_names() {
        for name in ["orbit", "postgres", "orbitbench-bad", "orbitbench%3Bdrop"] {
            assert!(options(&format!("postgres://localhost/{name}")).is_err());
        }
        assert!(options("postgres://localhost/orbitbench_trial").is_ok());
    }
}
