//! The extraction queue: unprocessed conversation, handed to connected AI clients.
//!
//! A client asks for a task and gets the next unprocessed turns of one conversation, a little
//! earlier context, the predicate catalogue and instructions. It answers with claim proposals;
//! Orbit verifies them ([`crate::intake`]) and marks the turns processed. A task is leased for
//! 15 minutes, so a client that disappears never blocks the queue.

use crate::{
    Memory, MemoryError, catalog,
    proposal::{ClaimOutcome, ClaimProposal},
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

const LEASE_MINUTES: i32 = 15;
const MAX_TURNS: i64 = 24;
const MAX_CHARS: usize = 24_000;
const CONTEXT_TURNS: i64 = 2;
/// A turn longer than this is shown cut; quotes must come from the part shown.
const TURN_CHARS: usize = 6_000;

pub const INSTRUCTIONS: &str = "Read the turns and propose claims worth remembering long term: what the user decided, \
prefers, uses, plans, corrects or states about their projects, people, tools and themselves. Skip small talk, \
questions, and anything only true for this moment. For each claim give the speaker, the speech act, the subject, a \
predicate from the catalogue (or a new lower_snake_case one), the object, any scope, and quotes: the speaker's exact \
words, copied character for character from the turn. An object of kind `value` (a number, a command, a version \
line) must be copied exactly from inside the quote. An assistant's suggestion is act `propose`; if the user then \
agrees, add a separate claim with speaker `user`, act `ratify`, the user's words as `quotes` and the suggestion as \
`referenced`. When the user says an earlier value was wrong, use act `correct`. When nothing is worth keeping, \
submit an empty list: the turns are still marked as processed.";

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct TaskTurn {
    pub evidence_id: String,
    /// user | assistant
    pub speaker: String,
    pub at: DateTime<Utc>,
    pub text: String,
    /// True when `text` is only the start of a longer turn.
    pub cut: bool,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct PredicateEntry {
    pub name: String,
    pub description: String,
    /// entity | value
    pub object: catalog::ObjectKind,
    pub object_type: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct ExtractionTask {
    pub task_id: String,
    pub conversation: Option<String>,
    pub via: Option<String>,
    /// Earlier turns, for context only.
    pub context: Vec<TaskTurn>,
    /// The turns to extract from.
    pub turns: Vec<TaskTurn>,
    pub predicates: Vec<PredicateEntry>,
    pub instructions: String,
    /// Conversations still waiting after this one.
    pub remaining: i64,
}

/// What a finished task reports.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct TaskResult {
    pub outcomes: Vec<ClaimOutcome>,
    pub accepted: usize,
    pub rejected: usize,
    /// Conversations still waiting.
    pub remaining: i64,
}

/// Turns extraction looks at: what the user and assistants said, not tool activity or injected context.
const CONVERSATION: &str = "e.author_role in ('user', 'assistant') and coalesce(e.author_ref, '') not like 'tool_use:%'
     and coalesce(e.author_ref, '') not in ('command_execution', 'client_context')
     and e.content is not null and e.erased_at is null";

impl Memory {
    /// Conversations with turns no one has processed yet.
    pub async fn pending(&self) -> Result<i64, MemoryError> {
        let mut tx = self.read().await?;
        let n = self.count_pending(&mut tx).await?;
        tx.commit().await?;
        Ok(n)
    }

    async fn count_pending(&self, tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(&format!(
            "select count(distinct e.source_id) from evidence e
             left join extraction_progress p on p.tenant_id = e.tenant_id and p.source_id = e.source_id
             where e.tenant_id = $1 and e.seq > coalesce(p.done_seq, -1) and {CONVERSATION}"
        ))
        .bind(self.tenant_id)
        .fetch_one(&mut **tx)
        .await
    }

    /// Leases the next task to `client`, or returns `None` when everything is processed. Under a
    /// grant, only conversations whose unprocessed turns are all inside it are handed out; the
    /// rest wait for a client that may see them.
    pub async fn next_task(&self, client: &str) -> Result<Option<ExtractionTask>, MemoryError> {
        let mut tx = self.begin().await?;
        let next: Option<(Uuid, i32, Option<String>, Option<String>)> = sqlx::query_as(&format!(
            "select e.source_id, coalesce(p.done_seq, -1), s.title, s.app from evidence e
             join source s on s.tenant_id = e.tenant_id and s.source_id = e.source_id
             left join extraction_progress p on p.tenant_id = e.tenant_id and p.source_id = e.source_id
             where e.tenant_id = $1 and e.seq > coalesce(p.done_seq, -1) and {CONVERSATION}
               and (p.leased_until is null or p.leased_until < now())
             group by e.source_id, p.done_seq, s.title, s.app
             having bool_and(orbit_evidence_admitted(e.tenant_id, e.evidence_id))
             order by min(e.occurred_at) limit 1"
        ))
        .bind(self.tenant_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((source, done, title, app)) = next else {
            return Ok(None);
        };

        type T = (Uuid, i32, String, DateTime<Utc>, Vec<u8>);
        let rows: Vec<T> = sqlx::query_as(&format!(
            "select e.evidence_id, e.seq, e.author_role, e.occurred_at, e.content from evidence e
             where e.tenant_id = $1 and e.source_id = $2 and e.seq > $3 and {CONVERSATION} order by e.seq limit $4"
        ))
        .bind(self.tenant_id)
        .bind(source)
        .bind(done)
        .bind(MAX_TURNS)
        .fetch_all(&mut *tx)
        .await?;
        let mut turns = Vec::new();
        let mut chars = 0;
        let mut last_seq = done;
        for (id, seq, author, at, content) in rows {
            let turn = task_turn(id, &author, at, &content);
            chars += turn.text.len();
            if !turns.is_empty() && chars > MAX_CHARS {
                break;
            }
            turns.push(turn);
            last_seq = seq;
        }
        let context_rows: Vec<T> = sqlx::query_as(&format!(
            "select * from (select e.evidence_id, e.seq, e.author_role, e.occurred_at, e.content from evidence e
             where e.tenant_id = $1 and e.source_id = $2 and e.seq <= $3 and {CONVERSATION}
               and orbit_evidence_admitted(e.tenant_id, e.evidence_id) order by e.seq desc limit $4) c
             order by seq"
        ))
        .bind(self.tenant_id)
        .bind(source)
        .bind(done)
        .bind(CONTEXT_TURNS)
        .fetch_all(&mut *tx)
        .await?;
        let context = context_rows
            .into_iter()
            .map(|(id, _, author, at, content)| task_turn(id, &author, at, &content))
            .collect();

        let task_id = Uuid::now_v7();
        sqlx::query(
            "insert into extraction_progress (tenant_id, source_id, done_seq, task_id, task_from_seq, task_to_seq, leased_until, leased_to)
             values ($1, $2, $3, $4, $5, $6, now() + make_interval(mins => $7), $8)
             on conflict (tenant_id, source_id) do update set task_id = excluded.task_id, task_from_seq = excluded.task_from_seq,
               task_to_seq = excluded.task_to_seq, leased_until = excluded.leased_until, leased_to = excluded.leased_to,
               updated_at = now()",
        )
        .bind(self.tenant_id)
        .bind(source)
        .bind(done)
        .bind(task_id)
        .bind(done + 1)
        .bind(last_seq)
        .bind(LEASE_MINUTES)
        .bind(client)
        .execute(&mut *tx)
        .await?;
        let remaining = self.count_pending(&mut tx).await? - 1;
        tx.commit().await?;
        Ok(Some(ExtractionTask {
            task_id: format!("tk_{}", task_id.simple()),
            conversation: title,
            via: app,
            context,
            turns,
            predicates: catalog::PREDICATES
                .iter()
                .map(|p| PredicateEntry {
                    name: p.name.into(),
                    description: p.description.into(),
                    object: p.object,
                    object_type: p.object_type.map(String::from),
                })
                .collect(),
            instructions: INSTRUCTIONS.into(),
            remaining: remaining.max(0),
        }))
    }

    /// Verifies a task's proposals, stores what passes, and marks its turns processed.
    pub async fn complete_task(
        &self,
        task_id: &str,
        client: &str,
        proposals: &[ClaimProposal],
    ) -> Result<TaskResult, MemoryError> {
        let task = task_id
            .strip_prefix("tk_")
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| MemoryError::Invalid(format!("{task_id} is not a task id; call orbit_extract_next")))?;
        let lease: Option<(Uuid, i32, i32)> = {
            let mut tx = self.read().await?;
            let row = sqlx::query_as(
                "select source_id, task_from_seq, task_to_seq from extraction_progress where tenant_id = $1 and task_id = $2",
            )
            .bind(self.tenant_id)
            .bind(task)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            row
        };
        let Some((source, from, to)) = lease else {
            return Err(MemoryError::Invalid(format!(
                "task {task_id} is unknown or finished; call orbit_extract_next"
            )));
        };
        let allowed = self.task_evidence(source, from, to).await?;
        let outcomes = self.submit(client, &allowed, proposals).await?;

        let mut tx = self.begin().await?;
        sqlx::query(
            "update extraction_progress set done_seq = greatest(done_seq, $3), task_id = null, task_from_seq = null,
               task_to_seq = null, leased_until = null, leased_to = null, updated_at = now()
             where tenant_id = $1 and source_id = $2 and task_id = $4",
        )
        .bind(self.tenant_id)
        .bind(source)
        .bind(to)
        .bind(task)
        .execute(&mut *tx)
        .await?;
        let remaining = self.count_pending(&mut tx).await?;
        tx.commit().await?;
        let accepted = outcomes.iter().filter(|o| o.status == "accepted").count();
        Ok(TaskResult {
            rejected: outcomes.len() - accepted,
            accepted,
            outcomes,
            remaining,
        })
    }
}

impl Memory {
    /// The turns a task's proposals may quote: the task's own, and the context shown before them.
    async fn task_evidence(&self, source: Uuid, from: i32, to: i32) -> Result<Vec<Uuid>, MemoryError> {
        let mut tx = self.read().await?;
        let mut ids: Vec<Uuid> = sqlx::query_scalar(&format!(
            "select e.evidence_id from evidence e
             where e.tenant_id = $1 and e.source_id = $2 and e.seq between $3 and $4 and {CONVERSATION}"
        ))
        .bind(self.tenant_id)
        .bind(source)
        .bind(from)
        .bind(to)
        .fetch_all(&mut *tx)
        .await?;
        let context: Vec<Uuid> = sqlx::query_scalar(&format!(
            "select e.evidence_id from evidence e
             where e.tenant_id = $1 and e.source_id = $2 and e.seq < $3 and {CONVERSATION} order by e.seq desc limit $4"
        ))
        .bind(self.tenant_id)
        .bind(source)
        .bind(from)
        .bind(CONTEXT_TURNS)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        ids.extend(context);
        Ok(ids)
    }
}

fn task_turn(id: Uuid, author: &str, at: DateTime<Utc>, content: &[u8]) -> TaskTurn {
    let text = String::from_utf8_lossy(content);
    let cut = text.chars().count() > TURN_CHARS;
    let text: String = text.chars().take(TURN_CHARS).collect();
    TaskTurn {
        evidence_id: format!("ev_{}", id.simple()),
        speaker: author.to_string(),
        at,
        text,
        cut,
    }
}

impl Memory {
    /// Review items the owner has not settled yet.
    pub async fn reviews_waiting(&self) -> Result<i64, MemoryError> {
        let mut tx = self.read().await?;
        let n = sqlx::query_scalar("select count(*) from review_item where tenant_id = $1 and resolved_at is null")
            .bind(self.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(n)
    }
}
