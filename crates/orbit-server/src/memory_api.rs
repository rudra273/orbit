//! Requests and results for the memory tools, shared by REST and MCP.

use chrono::{DateTime, Utc};
use orbit_memory::{
    BeliefItem, Brief, Checkpoint, ClaimProposal, ExtractionTask, Memory, MemoryError, ProjectHints, When,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExtractNextRequest {
    /// Your name, such as claude-code.
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtractNextResult {
    /// The next task, or none when every conversation is processed.
    pub task: Option<ExtractionTask>,
    /// Conversations waiting, including this one.
    pub pending: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExtractSubmitRequest {
    /// The task id from orbit_extract_next.
    pub task_id: String,
    /// The claims found; an empty list marks the turns processed with nothing to keep.
    pub claims: Vec<ClaimProposal>,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TimelineRequest {
    /// The person, project, service or technology, by name; "me" for the user.
    pub subject: String,
    /// Only this predicate, such as database; all when left out.
    #[serde(default)]
    pub predicate: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TimelineResult {
    pub subject: Option<String>,
    /// Every version, oldest first, with its lifecycle: current, superseded, refined, retracted.
    pub versions: Vec<BeliefItem>,
}

pub async fn next(memory: &Memory, request: &ExtractNextRequest) -> Result<ExtractNextResult, MemoryError> {
    let client = request.client.as_deref().unwrap_or("mcp-client");
    let task = memory.next_task(client).await?;
    let pending = task.as_ref().map_or(0, |t| t.remaining + 1);
    Ok(ExtractNextResult { task, pending })
}

pub async fn timeline(memory: &Memory, request: &TimelineRequest) -> Result<TimelineResult, MemoryError> {
    let name = request.subject.trim();
    let text = if matches!(name.to_lowercase().as_str(), "me" | "i" | "myself" | "the user") {
        "I"
    } else {
        name
    };
    let mentions = memory.mentioned(text).await?;
    let found = mentions
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .or(mentions.first());
    let Some(subject) = found else {
        return Ok(TimelineResult {
            subject: None,
            versions: Vec::new(),
        });
    };
    let predicates: Vec<String> = request.predicate.iter().cloned().collect();
    let versions = memory.beliefs(&[subject.entity_id], &predicates, When::All).await?;
    Ok(TimelineResult {
        subject: Some(subject.name.clone()),
        versions,
    })
}

/// Checkpoints shown with a project's context.
const HANDOFFS: i64 = 2;

/// At most this many beliefs per entity in a context brief.
const CONTEXT_PER_ENTITY: usize = 25;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ContextRequest {
    /// What you are about to help with, in one or two sentences. Name the project.
    pub task: String,
    /// Where you are working: the project's name, git remote, root commit or folder.
    #[serde(default)]
    pub project: Option<ProjectHints>,
    /// Only what changed since this time (RFC 3339), such as your last orbit_context call.
    #[serde(default)]
    pub since: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectContext {
    pub name: String,
    /// The living brief; every line cites the beliefs it rests on.
    pub brief: Brief,
    /// With `since`: the project's beliefs that changed after it.
    pub changes: Vec<BeliefItem>,
    /// Where work stood when an agent last checkpointed, newest first.
    pub handoff: Vec<Checkpoint>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct EntityBrief {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// What holds now, each with the user's words behind it.
    pub beliefs: Vec<BeliefItem>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ContextResult {
    /// The user's standing preferences and facts about themselves.
    pub about_user: Vec<BeliefItem>,
    /// The project being worked on, when the hints or the task identify one.
    pub project: Option<ProjectContext>,
    /// The other projects, people and things the task names.
    pub briefs: Vec<EntityBrief>,
    /// Conversations Orbit has not learned from yet; help with orbit_extract_next when you can.
    pub pending_extraction: i64,
    /// Disputes and weak corrections waiting for the user to settle.
    pub reviews_waiting: i64,
    pub guidance: String,
}

pub async fn context(memory: &Memory, request: &ContextRequest) -> Result<ContextResult, MemoryError> {
    let hints = request.project.clone().unwrap_or_default();
    let mut project = memory.resolve_project(&hints).await?;
    let mentions = memory.mentioned(&format!("{} I", request.task)).await?;
    if project.is_none() {
        project = mentions
            .iter()
            .find(|m| m.kind == "project")
            .map(|m| (m.entity_id, m.name.clone()));
    }
    let project = match project {
        Some((id, name)) => Some(ProjectContext {
            brief: memory.brief(id, &name).await?,
            handoff: memory.checkpoints(id, HANDOFFS).await?,
            changes: match request.since {
                Some(t) => memory.changes_since(id, t).await?,
                None => Vec::new(),
            },
            name,
        }),
        None => None,
    };
    let mut about_user = Vec::new();
    let mut briefs = Vec::new();
    for m in &mentions {
        if project.as_ref().is_some_and(|p| p.name == m.name) {
            continue;
        }
        let mut beliefs = memory.beliefs(&[m.entity_id], &[], When::Now).await?;
        beliefs.truncate(CONTEXT_PER_ENTITY);
        if m.kind == orbit_memory::entity::SELF_TYPE {
            about_user = beliefs;
        } else if !beliefs.is_empty() {
            briefs.push(EntityBrief {
                name: m.name.clone(),
                kind: m.kind.clone(),
                beliefs,
            });
        }
    }
    // The Echo Guard needs to know what was served.
    let mut served: Vec<String> = about_user
        .iter()
        .chain(briefs.iter().flat_map(|b| &b.beliefs))
        .map(|b| b.id.clone())
        .collect();
    if let Some(p) = &project {
        served.extend(
            p.brief
                .sections
                .iter()
                .flat_map(|s| &s.lines)
                .flat_map(|l| l.cites.iter().cloned()),
        );
    }
    memory.disclosed(&served).await?;
    let guidance = if briefs.is_empty() && project.is_none() {
        "Orbit holds no structured memory for what this task names yet. Use orbit_recall for related conversation."
    } else {
        "These beliefs are current; each lists the user's words behind it. Use orbit_recall for anything else, and \
         orbit_correct if the user says one is wrong."
    };
    Ok(ContextResult {
        about_user,
        project,
        briefs,
        pending_extraction: memory.pending().await?,
        reviews_waiting: memory.reviews_waiting().await?,
        guidance: guidance.into(),
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectRequest {
    /// resolve: which project the hints point at. bind: tie the hints to the named project.
    /// brief: the project's brief, also as AGENTS.md text.
    pub action: ProjectAction,
    pub hints: ProjectHints,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectAction {
    Resolve,
    Bind,
    Brief,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectResult {
    pub project: Option<String>,
    pub brief: Option<Brief>,
    /// The brief rendered as an AGENTS.md file.
    pub agents_md: Option<String>,
}

pub async fn project(memory: &Memory, request: &ProjectRequest) -> Result<ProjectResult, MemoryError> {
    let found = match request.action {
        ProjectAction::Bind => {
            let name = request
                .hints
                .name
                .clone()
                .ok_or_else(|| MemoryError::Invalid("bind needs hints.name".into()))?;
            Some((memory.bind_project(&name, &request.hints).await?, name))
        }
        _ => memory.resolve_project(&request.hints).await?,
    };
    let Some((id, name)) = found else {
        return Ok(ProjectResult {
            project: None,
            brief: None,
            agents_md: None,
        });
    };
    let brief = match request.action {
        ProjectAction::Brief => Some(memory.brief(id, &name).await?),
        _ => None,
    };
    let agents_md = brief.as_ref().map(Brief::to_markdown);
    Ok(ProjectResult {
        project: Some(name),
        brief,
        agents_md,
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConsolidateNextRequest {
    /// Your name, such as claude-code.
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ConsolidateNextResult {
    /// The next batch, or none when there is nothing to consolidate.
    pub task: Option<orbit_memory::ConsolidationTask>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConsolidateSubmitRequest {
    pub task_id: String,
    pub judgments: Vec<orbit_memory::Judgment>,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ConsolidateSubmitResult {
    pub outcomes: Vec<orbit_memory::JudgmentOutcome>,
}
