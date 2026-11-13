//! Working memory: checkpoints that record where work stands, for the next agent or session.
//!
//! The note's words are stored as evidence at integrity `agent`; decisions listed in it are the
//! agent's account and never become the user's position on their own.

use crate::{Memory, MemoryError, ProjectHints};
use chrono::{DateTime, Utc};
use orbit_core::AuthorRole;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
pub struct CheckpointRequest {
    /// Where the work stands, in a few sentences.
    pub summary: String,
    #[serde(default)]
    pub next_steps: Vec<String>,
    /// What was decided in this session, as the agent understood it.
    #[serde(default)]
    pub decisions: Vec<String>,
    /// Files, branches, pull requests or other artefacts touched.
    #[serde(default)]
    pub artefacts: Vec<String>,
    /// The project: name, git remote, root commit or folder.
    #[serde(default)]
    pub project: Option<ProjectHints>,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct Checkpoint {
    pub id: String,
    pub project: Option<String>,
    pub client: String,
    pub at: DateTime<Utc>,
    pub summary: String,
    pub next_steps: Vec<String>,
    pub decisions: Vec<String>,
    pub artefacts: Vec<String>,
}

impl Memory {
    pub async fn checkpoint(&self, request: &CheckpointRequest) -> Result<Checkpoint, MemoryError> {
        if request.summary.trim().is_empty() {
            return Err(MemoryError::Invalid("a checkpoint needs a summary".into()));
        }
        let client = request.client.clone().unwrap_or_else(|| "mcp-client".into());
        let mut project = match &request.project {
            Some(h) => self.resolve_project(h).await?,
            None => None,
        };
        if project.is_none() && request.project.is_some() && !self.access.is_owner() {
            return Err(MemoryError::Invalid("no such project in this client's grant".into()));
        }
        let target = self.write_target(project.as_ref().map(|(id, _)| *id), &[]).await?;
        if project.is_none()
            && let Some(id) = target
        {
            project = Some((id, self.project_name(id).await?));
        }
        let list = |title: &str, items: &[String]| {
            if items.is_empty() {
                String::new()
            } else {
                format!(
                    "\n{title}:\n{}",
                    items.iter().map(|i| format!("- {i}")).collect::<Vec<_>>().join("\n")
                )
            }
        };
        let text = format!(
            "Checkpoint{}: {}{}{}{}",
            project.as_ref().map(|(_, n)| format!(" for {n}")).unwrap_or_default(),
            request.summary.trim(),
            list("Next steps", &request.next_steps),
            list("Decisions (as the agent understood them)", &request.decisions),
            list("Artefacts", &request.artefacts),
        );
        let key = format!("checkpoint:{client}:{}", Utc::now().timestamp_micros());
        let (evidence, _) = self
            .write_evidence(
                &client,
                AuthorRole::Assistant,
                orbit_core::Integrity::Agent,
                &text,
                &key,
                target,
            )
            .await?;

        let mut tx = self.begin().await?;
        let (id, at): (Uuid, DateTime<Utc>) = sqlx::query_as(
            "insert into checkpoint (tenant_id, project_id, client, summary, next_steps, decisions, artefacts, evidence_id)
             values ($1, $2, $3, $4, $5, $6, $7, $8) returning checkpoint_id, created_at",
        )
        .bind(self.tenant_id)
        .bind(project.as_ref().map(|(id, _)| *id))
        .bind(&client)
        .bind(request.summary.trim())
        .bind(serde_json::json!(request.next_steps))
        .bind(serde_json::json!(request.decisions))
        .bind(serde_json::json!(request.artefacts))
        .bind(evidence)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Checkpoint {
            id: format!("ck_{}", id.simple()),
            project: project.map(|(_, n)| n),
            client,
            at,
            summary: request.summary.trim().into(),
            next_steps: request.next_steps.clone(),
            decisions: request.decisions.clone(),
            artefacts: request.artefacts.clone(),
        })
    }

    /// The latest checkpoints for a project, newest first; erased notes are left out.
    pub async fn checkpoints(&self, project: Uuid, limit: i64) -> Result<Vec<Checkpoint>, MemoryError> {
        let mut tx = self.read().await?;
        type Row = (
            Uuid,
            String,
            DateTime<Utc>,
            String,
            serde_json::Value,
            serde_json::Value,
            serde_json::Value,
            String,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "select c.checkpoint_id, c.client, c.created_at, c.summary, c.next_steps, c.decisions, c.artefacts, e.canonical_name
             from checkpoint c join entity e on e.tenant_id = c.tenant_id and e.entity_id = c.project_id
             join evidence v on v.tenant_id = c.tenant_id and v.evidence_id = c.evidence_id
             where c.tenant_id = $1 and c.project_id = $2 and v.erased_at is null
             order by c.created_at desc limit $3",
        )
        .bind(self.tenant_id)
        .bind(project)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let strings = |v: serde_json::Value| serde_json::from_value::<Vec<String>>(v).unwrap_or_default();
        Ok(rows
            .into_iter()
            .map(
                |(id, client, at, summary, next, decisions, artefacts, project)| Checkpoint {
                    id: format!("ck_{}", id.simple()),
                    project: Some(project),
                    client,
                    at,
                    summary,
                    next_steps: strings(next),
                    decisions: strings(decisions),
                    artefacts: strings(artefacts),
                },
            )
            .collect())
    }
}
