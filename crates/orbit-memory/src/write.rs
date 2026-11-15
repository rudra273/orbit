//! Writes from AI clients: remembering something, and correcting a belief
//! ([10 §5](../../../docs/architecture/10-interop-mcp-apis.md)).
//!
//! A write is a claim by that client on someone's behalf, not a fact. The words are stored as
//! evidence first — `user_relayed` when the client quotes the user, `agent` otherwise — and any
//! claim built from them goes through the same verification as extraction. A write containing a
//! credential is refused. A correction from a weaker channel than the belief it targets does not
//! replace it: it goes to the owner's review queue.

use crate::{
    Memory, MemoryError,
    entity::EntityRef,
    proposal::{Act, ClaimOutcome, ClaimProposal, Object, QuoteRef, Speaker},
};
use chrono::Utc;
use orbit_core::{AuthorRole, Integrity, Sensitivity, sha256};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SaidBy {
    /// The user said it; give their words in `user_quote`.
    User,
    /// The assistant concluded or proposed it.
    Assistant,
    /// The assistant read it in a file or tool result.
    Observed,
}

/// A structured claim to attach to a remembered note.
#[derive(Clone, Debug, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ClaimFields {
    pub subject: EntityRef,
    pub predicate: String,
    pub object: Object,
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    /// Defaults to `assert`.
    #[serde(default)]
    pub act: Option<Act>,
}

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
pub struct RememberRequest {
    /// One self-contained thing to remember.
    pub content: String,
    /// The user's own words, verbatim, if they said this.
    #[serde(default)]
    pub user_quote: Option<String>,
    pub said_by: SaidBy,
    /// Optional structure, so it is stored as a belief and not only as a note.
    #[serde(default)]
    pub claim: Option<ClaimFields>,
    /// The project this is about, by name. A client whose grant covers one project writes
    /// into it by default.
    #[serde(default)]
    pub project: Option<String>,
    /// Your name, such as claude-code.
    #[serde(default)]
    pub client: Option<String>,
    /// Repeating a write with the same key stores it once.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct RememberResult {
    pub evidence_id: String,
    /// True when this exact write was already stored.
    pub duplicate: bool,
    pub claim: Option<ClaimOutcome>,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CorrectAction {
    /// The value is wrong; give the right one in `replacement`.
    Correct,
    /// The belief is wrong and there is no replacement.
    Retract,
    /// The user confirms the belief.
    Confirm,
}

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
pub struct CorrectRequest {
    /// The belief to correct (`bl_…`, from a recall result).
    pub memory_id: String,
    pub action: CorrectAction,
    /// For `correct`: the right value, exactly as the user said it (it must appear in `user_quote`).
    #[serde(default)]
    pub replacement: Option<String>,
    /// The user's own words asking for this, verbatim.
    pub user_quote: String,
    #[serde(default)]
    pub client: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct CorrectResult {
    /// applied | needs_review | rejected
    pub status: String,
    pub claim: ClaimOutcome,
    pub note: String,
}

impl Memory {
    pub async fn remember(&self, request: &RememberRequest) -> Result<RememberResult, MemoryError> {
        let client = request.client.as_deref().unwrap_or("mcp-client");
        let (author, integrity, words) = match (request.said_by, &request.user_quote) {
            (SaidBy::User, Some(quote)) if !quote.trim().is_empty() => {
                (AuthorRole::User, Integrity::UserRelayed, quote.clone())
            }
            (SaidBy::User, _) => {
                return Err(MemoryError::Invalid(
                    "said_by user needs the user's own words in user_quote".into(),
                ));
            }
            _ => (AuthorRole::Assistant, Integrity::Agent, request.content.clone()),
        };
        let key = request.idempotency_key.clone().unwrap_or_else(|| {
            format!(
                "mcp:{client}:{}",
                sha256(words.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            )
        });
        let mut names: Vec<String> = request.project.iter().cloned().collect();
        if let Some(c) = &request.claim {
            names.extend(claim_projects(c));
        }
        let project = self.write_target(None, &names).await?;
        let (evidence, duplicate) = self
            .write_evidence(client, author, integrity, &words, &key, project)
            .await?;

        let claim = match &request.claim {
            Some(c) => {
                let proposal = ClaimProposal {
                    speaker: if author == AuthorRole::User {
                        Speaker::User
                    } else {
                        Speaker::Assistant
                    },
                    act: c.act.unwrap_or(Act::Assert),
                    subject: c.subject.clone(),
                    predicate: c.predicate.clone(),
                    object: c.object.clone(),
                    negated: false,
                    scope: c.scope.clone(),
                    quotes: vec![QuoteRef {
                        evidence_id: format!("ev_{}", evidence.simple()),
                        text: words.clone(),
                    }],
                    referenced: vec![],
                };
                self.submit(client, &[evidence], &[proposal]).await?.pop()
            }
            None => None,
        };
        let note = match (&claim, author) {
            (Some(c), _) if c.status == "accepted" => "stored, and recorded as a claim".to_string(),
            (Some(_), _) => "stored as a note; the claim was rejected (see its reason)".to_string(),
            (None, _) => "stored as a note; it will be read in the next extraction".to_string(),
        };
        Ok(RememberResult {
            evidence_id: format!("ev_{}", evidence.simple()),
            duplicate,
            claim,
            note,
        })
    }

    /// A correction relayed by an AI client: the user's words at `user_relayed`.
    pub async fn correct(&self, request: &CorrectRequest) -> Result<CorrectResult, MemoryError> {
        self.correct_through(request, Integrity::UserRelayed).await
    }

    /// A correction the owner made in Orbit's own UI: their words at `user_direct`, so it
    /// outranks what any client relayed, and a confirmation makes the belief `stated` and
    /// `confirmed` ([07 §9](../../../docs/architecture/07-consolidation.md)). The owner's open
    /// review items on the belief are settled by it.
    pub async fn correct_as_owner(&self, request: &CorrectRequest) -> Result<CorrectResult, MemoryError> {
        if !self.access.is_owner() {
            return Err(MemoryError::Invalid(
                "only the owner corrects through Orbit's UI".into(),
            ));
        }
        let target = self.belief_ref(&request.memory_id).await?;
        let result = self.correct_through(request, Integrity::UserDirect).await?;
        if result.status == "applied" {
            self.settle_reviews(target.id, &format!("owner: {:?}", request.action).to_lowercase())
                .await?;
        }
        Ok(result)
    }

    async fn correct_through(
        &self,
        request: &CorrectRequest,
        channel: Integrity,
    ) -> Result<CorrectResult, MemoryError> {
        let owner_ui = channel == Integrity::UserDirect;
        let client = request
            .client
            .as_deref()
            .unwrap_or(if owner_ui { "orbit-ui" } else { "mcp-client" });
        let target = self.belief_ref(&request.memory_id).await?;
        // The correction is about the belief, so it lands where the belief is.
        let project = match self.belief_compartments(target.id).await?.as_slice() {
            [] => None,
            [one] => Some(*one),
            // The owner's own word belongs to no single project.
            _ if owner_ui => None,
            _ => {
                return Err(MemoryError::Invalid(
                    "this belief spans several projects; the owner must correct it".into(),
                ));
            }
        };
        self.check_writable(project)?;
        let key = format!(
            "mcp:{client}:correct:{}:{}",
            request.memory_id,
            sha256(request.user_quote.as_bytes())
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let (evidence, _) = self
            .write_evidence(client, AuthorRole::User, channel, &request.user_quote, &key, project)
            .await?;
        let quote = QuoteRef {
            evidence_id: format!("ev_{}", evidence.simple()),
            text: request.user_quote.clone(),
        };
        let (act, object, negated) = match request.action {
            CorrectAction::Correct => {
                let Some(value) = request.replacement.as_ref().filter(|v| !v.trim().is_empty()) else {
                    return Err(MemoryError::Invalid(
                        "action correct needs the right value in replacement".into(),
                    ));
                };
                let object = match &target.object {
                    Object::Entity(e) => Object::Entity(EntityRef {
                        name: value.clone(),
                        kind: e.kind.clone(),
                    }),
                    Object::Value(_) => Object::Value(value.clone()),
                };
                (Act::Correct, object, false)
            }
            CorrectAction::Retract => (Act::Correct, target.object.clone(), true),
            CorrectAction::Confirm => (Act::Ratify, target.object.clone(), false),
        };
        let proposal = ClaimProposal {
            speaker: Speaker::User,
            act,
            subject: target.subject.clone(),
            predicate: target.predicate.clone(),
            object,
            negated,
            scope: target.scope.clone(),
            quotes: vec![quote],
            referenced: target.source.clone().into_iter().collect(),
        };
        let claim = self
            .submit(client, &[evidence], &[proposal])
            .await?
            .pop()
            .expect("one proposal gives one outcome");
        let status = if claim.status != "accepted" {
            "rejected"
        } else if self.has_review(claim.claim_id.as_deref().unwrap_or_default()).await? {
            "needs_review"
        } else {
            "applied"
        };
        let note = match status {
            "applied" => "the belief is updated; its history is kept",
            "needs_review" => {
                "the belief came from a stronger source than this correction, so it waits for the owner's review"
            }
            _ => "nothing changed (see the claim's reason)",
        };
        Ok(CorrectResult {
            status: status.into(),
            claim,
            note: note.into(),
        })
    }

    /// Appends one turn to the client's notes for today in `project` (or general memory);
    /// returns its id and whether it existed. Callers decide the project with `write_target`.
    pub(crate) async fn write_evidence(
        &self,
        client: &str,
        author: AuthorRole,
        integrity: Integrity,
        words: &str,
        key: &str,
        project: Option<Uuid>,
    ) -> Result<(Uuid, bool), MemoryError> {
        let admitted = admit(IncomingEvent {
            seq: 0,
            author_role: author,
            author_ref: Some(format!("mcp:{client}")),
            occurred_at: Utc::now(),
            content: words.to_string(),
            idempotency_key: key.to_string(),
            integrity,
            sensitivity: Sensitivity::Work,
        })
        .map_err(|e| MemoryError::Invalid(e.to_string()))?;
        if admitted.taint.iter().any(|t| t == "secret_redacted") {
            return Err(MemoryError::Invalid(
                "this contains a credential; Orbit does not store secrets".into(),
            ));
        }
        let ledger = Ledger::new(self.pool.clone(), self.tenant_id);
        // One notes source per client, day and project: a source has one label.
        let external_ref = match project {
            Some(p) => format!("mcp:{client}:{}:{}", Utc::now().date_naive(), p.simple()),
            None => format!("mcp:{client}:{}", Utc::now().date_naive()),
        };
        let source = ledger
            .upsert_source_in(
                &SourceSpec {
                    kind: "note".into(),
                    external_ref,
                    app: Some(client.into()),
                    model: None,
                    title: Some(format!("notes from {client}")),
                    meta: Default::default(),
                },
                project,
            )
            .await
            .map_err(|e| MemoryError::Invalid(e.to_string()))?;
        let next: i32 = {
            let mut tx = self.read().await?;
            let n = sqlx::query_scalar(
                "select coalesce(max(seq) + 1, 0) from evidence where tenant_id = $1 and source_id = $2",
            )
            .bind(self.tenant_id)
            .bind(source.0)
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            n
        };
        let mut admitted = admitted;
        admitted.seq = next;
        let appended = ledger
            .append(source, &admitted)
            .await
            .map_err(|e| MemoryError::Invalid(e.to_string()))?;
        Ok((appended.evidence_id.0, appended.duplicate))
    }

    async fn has_review(&self, claim_id: &str) -> Result<bool, MemoryError> {
        let Some(id) = claim_id.strip_prefix("cl_").and_then(|s| Uuid::parse_str(s).ok()) else {
            return Ok(false);
        };
        let mut tx = self.read().await?;
        let found =
            sqlx::query_scalar("select exists (select 1 from review_item where tenant_id = $1 and claim_id = $2)")
                .bind(self.tenant_id)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(found)
    }

    /// What a belief is about, as a client would name it, and the first quote behind it.
    async fn belief_ref(&self, memory_id: &str) -> Result<BeliefRef, MemoryError> {
        let id = memory_id
            .strip_prefix("bl_")
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| MemoryError::Invalid(format!("{memory_id} is not a belief id (bl_…)")))?;
        let mut tx = self.read().await?;
        type Row = (
            String,
            String,
            String,
            serde_json::Value,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: Option<Row> = sqlx::query_as(
            "select s.canonical_name, s.type, b.predicate, b.scope, o.canonical_name, o.type, l.exact
             from belief b
             join entity s on s.tenant_id = b.tenant_id and s.entity_id = b.subject_id
             left join entity o on o.tenant_id = b.tenant_id and o.entity_id = b.object_entity_id
             left join literal l on l.tenant_id = b.tenant_id and l.literal_id = b.object_literal_id
             where b.tenant_id = $1 and b.belief_id = $2",
        )
        .bind(self.tenant_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let Some((subject, subject_type, predicate, scope, object, object_type, literal)) = row else {
            return Err(MemoryError::Invalid(format!("no belief {memory_id}")));
        };
        let object = match (object, object_type, literal) {
            (Some(name), Some(kind), _) => Object::Entity(EntityRef { name, kind }),
            (_, _, Some(exact)) => Object::Value(exact),
            _ => return Err(MemoryError::Invalid(format!("belief {memory_id} has no object"))),
        };
        let sources = self.beliefs_sources(id).await?;
        Ok(BeliefRef {
            id,
            subject: EntityRef {
                name: subject,
                kind: subject_type,
            },
            predicate,
            object,
            scope: serde_json::from_value(scope).unwrap_or_default(),
            source: sources.into_iter().next(),
        })
    }

    async fn beliefs_sources(&self, belief_id: Uuid) -> Result<Vec<QuoteRef>, MemoryError> {
        let mut tx = self.read().await?;
        let sources = self.sources_in(&mut tx, belief_id).await?;
        tx.commit().await?;
        Ok(sources
            .into_iter()
            .map(|s| QuoteRef {
                evidence_id: s.evidence_id,
                text: s.quote,
            })
            .collect())
    }
}

struct BeliefRef {
    id: Uuid,
    subject: EntityRef,
    predicate: String,
    object: Object,
    scope: BTreeMap<String, String>,
    source: Option<QuoteRef>,
}

/// The projects a claim names: its subject or object when they are projects, and its scope.
fn claim_projects(claim: &ClaimFields) -> Vec<String> {
    let mut names = Vec::new();
    if claim.subject.kind == "project" {
        names.push(claim.subject.name.clone());
    }
    if let Object::Entity(e) = &claim.object
        && e.kind == "project"
    {
        names.push(e.name.clone());
    }
    names.extend(claim.scope.get("project").cloned());
    names
}
