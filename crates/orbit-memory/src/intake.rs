//! Intake: turning a client's claim proposals into verified claims.
//!
//! Each proposal is checked mechanically before anything is stored
//! ([06 §4](../../../docs/architecture/06-memory-formation.md)):
//!
//! 1. the predicate, types and object kind are well formed;
//! 2. every quote is found verbatim in the turn it names, and content quotes are the
//!    speaker's own words;
//! 3. a value object is copied byte for byte from inside a content quote — never taken from
//!    the proposal — and stored as a literal;
//! 4. Orbit writes the statement from the predicate's phrase, with handles only;
//! 5. the object must appear in the speaker's quote to count as explicit, or at least in the
//!    cited turns to count as implicit (a deterministic stand-in for a model entailment score).
//!
//! Accepted claims are stored with their anchors, then every slot they touch is revised.

use crate::{
    Memory, MemoryError,
    catalog::{self, ObjectKind},
    entity::{self, SELF_TYPE},
    proposal::{Act, ClaimOutcome, ClaimProposal, Object, QuoteRef, Speaker},
};
use chrono::{DateTime, Utc};
use orbit_core::{AuthorRole, EvidenceId, Integrity, Sensitivity, sha256};
use orbit_formation::{
    EvidenceText, LiteralRef, Proposal, Quote, QuoteRole, Rejection, Thresholds, locate, verify, verify::Entailment,
};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

const THRESHOLDS: Thresholds = Thresholds {
    explicit: 0.9,
    implicit: 0.6,
};
pub const ENGINE: &str = concat!("orbit-memory ", env!("CARGO_PKG_VERSION"));

/// One turn a proposal may quote.
pub(crate) struct Turn {
    pub id: Uuid,
    pub source_id: Uuid,
    pub author: AuthorRole,
    pub integrity: Integrity,
    pub sensitivity: Sensitivity,
    pub occurred_at: DateTime<Utc>,
    pub content: String,
}

pub(crate) async fn turns(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Turn>, sqlx::Error> {
    type Row = (Uuid, Uuid, String, String, String, DateTime<Utc>, Vec<u8>);
    let rows: Vec<Row> = sqlx::query_as(
        "select evidence_id, source_id, author_role, integrity::text, sensitivity::text, occurred_at, content
         from evidence where tenant_id = $1 and evidence_id = any($2) and content is not null and erased_at is null",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(
            |(id, source_id, author, integrity, sensitivity, occurred_at, content)| {
                Some(Turn {
                    id,
                    source_id,
                    author: parse_author(&author)?,
                    integrity: parse_integrity(&integrity)?,
                    sensitivity: parse_sensitivity(&sensitivity)?,
                    occurred_at,
                    content: String::from_utf8(content).ok()?,
                })
            },
        )
        .collect())
}

impl Memory {
    /// Verifies and stores proposals quoting only the turns in `allowed`; returns one outcome per
    /// proposal, in order. `client` names who proposed them, for the derivation record.
    pub async fn submit(
        &self,
        client: &str,
        allowed: &[Uuid],
        proposals: &[ClaimProposal],
    ) -> Result<Vec<ClaimOutcome>, MemoryError> {
        let mut tx = self.begin().await?;
        let derivation: Uuid = sqlx::query_scalar(
            "insert into derivation (stage, engine_version, model_id, params) values ('extract', $1, $2, '{}') returning derivation_id",
        )
        .bind(ENGINE)
        .bind(client)
        .fetch_one(&mut *tx)
        .await?;
        // Content quotes must come from `allowed`; a referenced quote (what a claim agrees to or
        // refers to) may be any recorded turn, since it is verified the same way.
        let mut ids = allowed.to_vec();
        ids.extend(
            proposals
                .iter()
                .flat_map(|p| &p.referenced)
                .filter_map(|q| q.evidence_id.strip_prefix("ev_").and_then(|s| Uuid::parse_str(s).ok())),
        );
        ids.sort();
        ids.dedup();
        let turns = turns(&mut tx, self.tenant_id, &ids).await?;
        let mut outcomes = Vec::new();
        let mut families: BTreeSet<(Uuid, String)> = BTreeSet::new();
        for (index, p) in proposals.iter().enumerate() {
            match self.admit_one(&mut tx, derivation, &turns, allowed, p).await? {
                Ok((claim_id, subject, explicit)) => {
                    families.insert((subject, p.predicate.clone()));
                    outcomes.push(ClaimOutcome {
                        index,
                        status: "accepted".into(),
                        claim_id: Some(format!("cl_{}", claim_id.simple())),
                        reason: None,
                        explicitness: Some(if explicit { "explicit" } else { "implicit" }.into()),
                    });
                }
                Err(reason) => outcomes.push(ClaimOutcome {
                    index,
                    status: "rejected".into(),
                    claim_id: None,
                    reason: Some(reason),
                    explicitness: None,
                }),
            }
        }
        for (subject, predicate) in &families {
            self.revise(&mut tx, *subject, predicate).await?;
        }
        tx.commit().await?;
        Ok(outcomes)
    }

    /// Checks and stores one proposal. The outer error is a database failure; the inner one a
    /// rejection to report to the client.
    async fn admit_one(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        derivation: Uuid,
        turns: &[Turn],
        allowed: &[Uuid],
        p: &ClaimProposal,
    ) -> Result<Result<(Uuid, Uuid, bool), String>, MemoryError> {
        // 1. Well formed.
        if !catalog::valid_name(&p.predicate) {
            return Ok(Err(format!(
                "predicate {:?} must be lower_snake_case, 2 to 48 characters",
                p.predicate
            )));
        }
        let listed = catalog::get(&p.predicate);
        for e in std::iter::once(&p.subject).chain(match &p.object {
            Object::Entity(e) => Some(e),
            Object::Value(_) => None,
        }) {
            if !entity::valid_type(&e.kind) || (e.kind != SELF_TYPE && e.name.trim().is_empty()) {
                return Ok(Err(format!("entity {:?} needs a name and a lower-case type", e.name)));
            }
        }
        if let Some(def) = listed {
            match (&p.object, def.object) {
                (Object::Entity(_), ObjectKind::Value) => {
                    return Ok(Err(format!(
                        "{} takes a value copied from the quote, not an entity",
                        def.name
                    )));
                }
                (Object::Value(_), ObjectKind::Entity) => {
                    return Ok(Err(format!("{} takes an entity, not a value", def.name)));
                }
                _ => {}
            }
        }
        if p.quotes.is_empty() {
            return Ok(Err("at least one quote of the speaker's own words is needed".into()));
        }

        // 2. Quotes are in the turns they name.
        let mut cited: Vec<&Turn> = Vec::new();
        for (q, content) in p
            .quotes
            .iter()
            .map(|q| (q, true))
            .chain(p.referenced.iter().map(|q| (q, false)))
        {
            let Some(turn) = find_turn(turns, q).filter(|t| !content || allowed.contains(&t.id)) else {
                return Ok(Err(format!("{} is not one of the turns in this task", q.evidence_id)));
            };
            if locate(&turn.content, &q.text).is_none() {
                return Ok(Err(format!(
                    "quote not found verbatim in {}: {:?}",
                    q.evidence_id, q.text
                )));
            }
            if !cited.iter().any(|t| t.id == turn.id) {
                cited.push(turn);
            }
        }
        let speaker = match p.speaker {
            Speaker::User => AuthorRole::User,
            Speaker::Assistant => AuthorRole::Assistant,
            Speaker::Tool => AuthorRole::Tool,
        };
        // A file states what is so; it does not decide, prefer, plan or agree to anything.
        if speaker == AuthorRole::Tool && p.act != Act::Assert {
            return Ok(Err("a tool or file turn can only `assert` what it shows".into()));
        }

        // 3. Entities, and a value copied from the evidence.
        let subject = entity::resolve(tx, self.tenant_id, &p.subject).await?;
        let (object_entity, object_literal, object_surface) = match &p.object {
            Object::Entity(e) => (
                Some(entity::resolve(tx, self.tenant_id, e).await?),
                None,
                e.name.trim().to_string(),
            ),
            Object::Value(v) => {
                let Some((turn, start, end)) = value_span(turns, &p.quotes, v) else {
                    return Ok(Err(format!(
                        "value {v:?} must appear exactly inside one of the speaker's quotes"
                    )));
                };
                let exact = turn.content[start..end].to_string();
                let literal = self.store_value(tx, turn, start, end, speaker).await?;
                (None, Some((literal, turn.id)), exact)
            }
        };

        // 4. The statement, written by Orbit.
        let phrase = listed.map_or("{s} has {p} {o}", |d| d.phrase);
        let object_handle = match (object_entity, object_literal) {
            (Some(e), _) => format!("⟦en:{}⟧", e.simple()),
            (_, Some((l, _))) => format!("⟦lt:{}⟧", l.simple()),
            _ => unreachable!("an object is an entity or a value"),
        };
        let statement = phrase
            .replace("{s}", &format!("⟦en:{}⟧", subject.simple()))
            .replace("{p}", &p.predicate.replace('_', " "))
            .replace("{o}", &object_handle);

        // 5. Verification.
        let texts: Vec<EvidenceText<'_>> = cited
            .iter()
            .map(|t| EvidenceText {
                id: EvidenceId(t.id),
                author: t.author,
                integrity: t.integrity,
                sensitivity: t.sensitivity,
                content: &t.content,
                quoted: &[],
            })
            .collect();
        let quotes: Vec<Quote> = p
            .quotes
            .iter()
            .map(|q| Quote {
                text: q.text.clone(),
                role: QuoteRole::Content,
            })
            .chain(p.referenced.iter().map(|q| Quote {
                text: q.text.clone(),
                role: QuoteRole::Referenced,
            }))
            .collect();
        let literals: HashMap<String, LiteralRef> = object_literal
            .iter()
            .map(|(l, ev)| {
                (
                    l.simple().to_string(),
                    LiteralRef {
                        evidence_id: EvidenceId(*ev),
                    },
                )
            })
            .collect();
        let subject_name = if p.subject.kind == SELF_TYPE {
            String::new()
        } else {
            p.subject.name.trim().to_string()
        };
        // People rarely repeat a subject's name in every turn ("let's use Kotlin instead"), so the
        // subject must be named somewhere in the conversation, not necessarily in the cited turn.
        let subject_named = subject_name.is_empty()
            || turns
                .iter()
                .filter(|t| allowed.contains(&t.id) || cited.iter().any(|c| c.id == t.id))
                .any(|t| t.content.to_lowercase().contains(&subject_name.to_lowercase()));
        let entail = ValueInQuote {
            quotes: p.quotes.iter().map(|q| q.text.to_lowercase()).collect(),
            referenced: p.referenced.iter().map(|q| q.text.to_lowercase()).collect(),
            object: object_surface.to_lowercase(),
            subject_named,
            uses_reference: p.act == Act::Ratify || (p.act == Act::Correct && p.negated),
        };
        let proposal = Proposal {
            speaker,
            quotes,
            statement_tpl: statement.clone(),
        };
        let verified = match verify(
            &proposal,
            &texts,
            &literals,
            |_| Some(statement.clone()),
            &entail,
            THRESHOLDS,
        ) {
            Ok(v) => v,
            Err(rejection) => return Ok(Err(explain(rejection))),
        };

        // Stored.
        let first = cited
            .iter()
            .find(|t| {
                p.quotes
                    .iter()
                    .any(|q| q.evidence_id == format!("ev_{}", t.id.simple()))
            })
            .expect("a content quote was found");
        let claim_id = Uuid::now_v7();
        let explicit = verified.explicitness == orbit_core::Explicitness::Explicit;
        let scope_json = serde_json::to_value(&p.scope).expect("a map of strings");
        // The Echo Guard: an assistant repeating what Orbit just served is not new support.
        let echo = if speaker == AuthorRole::User && !crate::echo::attributed(&first.content, p.act) {
            None
        } else {
            crate::echo::echo_of(
                tx,
                self.tenant_id,
                subject,
                &p.predicate,
                object_entity,
                object_literal.map(|(l, _)| l),
                &scope_json,
            )
            .await?
        };
        sqlx::query(
            "insert into claim (tenant_id, claim_id, source_id, speaker_role, act, subject_id, predicate,
                                object_entity_id, object_literal_id, negated, scope, statement_tpl, asserted_at,
                                explicitness, extract_conf, entail_score, integrity, sensitivity, independence_group,
                                derivation_id, echo_of_belief)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                     $17::integrity, $18::sensitivity, $19, $20, $21)",
        )
        .bind(self.tenant_id)
        .bind(claim_id)
        .bind(first.source_id)
        .bind(speaker.as_str())
        .bind(act_name(p.act))
        .bind(subject)
        .bind(&p.predicate)
        .bind(object_entity)
        .bind(object_literal.map(|(l, _)| l))
        .bind(p.negated)
        .bind(&scope_json)
        .bind(&statement)
        .bind(first.occurred_at)
        .bind(verified.explicitness.as_str())
        .bind(verified.entailment)
        .bind(verified.entailment)
        .bind(verified.integrity.as_str())
        .bind(verified.sensitivity.as_str())
        .bind(format!("{}:{}", first.source_id, first.occurred_at.date_naive()))
        .bind(derivation)
        .bind(echo)
        .execute(&mut **tx)
        .await?;
        crate::intention::opened(tx, self.tenant_id, claim_id, &p.predicate, speaker, &scope_json).await?;
        for (anchor, role) in &verified.anchors {
            sqlx::query(
                "insert into claim_anchor (tenant_id, claim_id, evidence_id, byte_start, byte_end, span_sha256, role)
                 values ($1, $2, $3, $4, $5, $6, $7) on conflict do nothing",
            )
            .bind(self.tenant_id)
            .bind(claim_id)
            .bind(anchor.evidence_id.0)
            .bind(anchor.byte_start as i32)
            .bind(anchor.byte_end as i32)
            .bind(&anchor.span_sha256[..])
            .bind(match role {
                QuoteRole::Content => "content",
                QuoteRole::Referenced => "referenced",
            })
            .execute(&mut **tx)
            .await?;
        }
        Ok(Ok((claim_id, subject, explicit)))
    }

    /// Stores the exact bytes of a value as a literal and records where they occur. When the
    /// literal index already detected a literal at exactly these bytes (a command in backticks, a
    /// URL), the claim reuses it, with its kind; otherwise the value is a literal of kind `value`.
    async fn store_value(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        turn: &Turn,
        start: usize,
        end: usize,
        speaker: AuthorRole,
    ) -> Result<Uuid, sqlx::Error> {
        let exact = &turn.content[start..end];
        let kind = orbit_formation::detect_literals(&turn.content)
            .into_iter()
            .find(|l| l.start == start && l.end == end)
            .map_or("value", |l| l.kind.as_str());
        let hash = sha256(exact.as_bytes());
        let literal: Uuid = sqlx::query_scalar(
            "insert into literal (tenant_id, kind, exact, norm, exact_sha256) values ($1, $2, $3, $4, $5)
             on conflict (tenant_id, kind, exact_sha256) do update set norm = excluded.norm
             returning literal_id",
        )
        .bind(self.tenant_id)
        .bind(kind)
        .bind(exact.replace('\0', " "))
        .bind(entity::norm(exact))
        .bind(&hash[..])
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query(
            "insert into literal_occurrence (tenant_id, literal_id, evidence_id, byte_start, byte_end, span_sha256, role)
             values ($1, $2, $3, $4, $5, $6, $7) on conflict do nothing",
        )
        .bind(self.tenant_id)
        .bind(literal)
        .bind(turn.id)
        .bind(start as i32)
        .bind(end as i32)
        .bind(&hash[..])
        .bind(match speaker {
            AuthorRole::User => "typed_by_user",
            AuthorRole::Tool => "tool_output",
            _ => "suggested_by_assistant",
        })
        .execute(&mut **tx)
        .await?;
        Ok(literal)
    }
}

fn find_turn<'a>(turns: &'a [Turn], q: &QuoteRef) -> Option<&'a Turn> {
    let id = q
        .evidence_id
        .strip_prefix("ev_")
        .and_then(|s| Uuid::parse_str(s).ok())?;
    turns.iter().find(|t| t.id == id)
}

/// Where `value` sits, exactly, inside one of the content quotes.
fn value_span<'a>(turns: &'a [Turn], quotes: &[QuoteRef], value: &str) -> Option<(&'a Turn, usize, usize)> {
    if value.trim().is_empty() {
        return None;
    }
    quotes.iter().find_map(|q| {
        let turn = find_turn(turns, q)?;
        let (qs, qe) = locate(&turn.content, &q.text)?;
        let offset = turn.content[qs..qe].find(value)?;
        Some((turn, qs + offset, qs + offset + value.len()))
    })
}

/// A deterministic stand-in for an entailment model: the object must be in the speaker's own
/// quote, or in the words the speaker ratifies or retracts, to be explicit; elsewhere in the cited
/// turns, to be implicit.
/// A subject named nowhere in the conversation also makes the claim implicit.
struct ValueInQuote {
    quotes: Vec<String>,
    referenced: Vec<String>,
    object: String,
    subject_named: bool,
    /// Ratifying or retracting refers to someone else's words, which may then carry the object.
    uses_reference: bool,
}

impl Entailment for ValueInQuote {
    fn score(&self, premise: &str, _hypothesis: &str) -> f32 {
        let premise = premise.to_lowercase();
        let in_quote = self.quotes.iter().any(|q| q.contains(&self.object));
        let in_reference = self.uses_reference && self.referenced.iter().any(|q| q.contains(&self.object));
        let mut score: f32 = if in_quote || in_reference {
            1.0
        } else if premise.contains(&self.object) {
            0.7
        } else {
            0.0
        };
        if !self.subject_named {
            score = score.min(0.7);
        }
        score
    }
}

fn explain(r: Rejection) -> String {
    match r {
        Rejection::NoContentQuote => "at least one quote of the speaker's own words is needed".into(),
        Rejection::Unanchored(q) => format!("quote not found verbatim: {q:?}"),
        Rejection::Misattributed(q) => format!("these words are not the speaker's own: {q:?}"),
        Rejection::InvalidTemplate(e) => format!("statement could not be built: {e}"),
        Rejection::ForeignLiteral(k) => format!("the value must come from the quoted turns ({k})"),
        Rejection::NotEntailed(_) => "the object does not appear in the quoted words or turns".into(),
    }
}

pub(crate) fn act_name(act: Act) -> &'static str {
    match act {
        Act::Assert => "assert",
        Act::Prefer => "prefer",
        Act::Decide => "decide",
        Act::Plan => "plan",
        Act::Correct => "correct",
        Act::Reject => "reject",
        Act::Ratify => "ratify",
        Act::Report => "report",
        Act::Propose => "hypothesize",
    }
}

pub(crate) fn parse_author(s: &str) -> Option<AuthorRole> {
    Some(match s {
        "user" => AuthorRole::User,
        "assistant" => AuthorRole::Assistant,
        "tool" => AuthorRole::Tool,
        "system" => AuthorRole::System,
        "third_party" => AuthorRole::ThirdParty,
        _ => return None,
    })
}

pub(crate) fn parse_integrity(s: &str) -> Option<Integrity> {
    Some(match s {
        "external" => Integrity::External,
        "agent" => Integrity::Agent,
        "user_relayed" => Integrity::UserRelayed,
        "user_artifact" => Integrity::UserArtifact,
        "user_direct" => Integrity::UserDirect,
        _ => return None,
    })
}

pub(crate) fn parse_sensitivity(s: &str) -> Option<Sensitivity> {
    Some(match s {
        "public" => Sensitivity::Public,
        "work" => Sensitivity::Work,
        "personal" => Sensitivity::Personal,
        "sensitive" => Sensitivity::Sensitive,
        _ => return None,
    })
}
