//! Consolidation by connected AI clients ([07 §5](../../../docs/architecture/07-consolidation.md)).
//!
//! Orbit picks candidates mechanically and a connected AI judges them, as with extraction:
//!
//! - **associate** (REM): beliefs about different things that share a rare entity — two
//!   projects calling the same small service. The client says whether they are meaningfully
//!   related and, if so, states the relation in one sentence that cites both beliefs by handle
//!   (`⟦bl:…⟧`) and types no value of its own. An accepted link is an `associated` edge with
//!   basis `inferred`: it shapes associative ranking and is never served as a fact.
//! - **entity** (N1): entities of one type with similar names ("Postgres", "PostgreSQL 18"). The
//!   client says same, different or unsure. Same and different become soft `entity_link`s — never
//!   a merge — and unsure is left for the owner.
//! - **induce**: one choice the user made the same way for several things (three projects on
//!   one database). The client says `pattern` or `coincidence`; for a pattern Orbit stores an
//!   `inferred` belief that waits for the owner's confirmation ([`crate::induce`]).
//!
//! Every judgement is kept, "unrelated" included, so no pair is asked twice. Each task first
//! brings existing inferences in line with their support.

use crate::{Memory, MemoryError, intake::ENGINE};
use orbit_formation::{HandleKind, parse_handles, validate};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// An entity shared by more subjects than this is common, not a bridge ("Rust", "PostgreSQL").
const RARE_BRIDGE: i64 = 4;
const PAIRS_PER_TASK: i64 = 8;
/// Name similarity (trigram) above which two entities are worth asking about.
const SIMILAR_NAMES: f32 = 0.35;
/// Confidence given to an AI's same / different judgement; the owner's own word is certain.
const AI_LINK_CONFIDENCE: f32 = 0.7;

const ASSOCIATE_INSTRUCTIONS: &str = "Each pair is two beliefs about different things that share something. Say whether \
they are meaningfully related for the user — would knowing one help when thinking about the other? — with verdict \
`related` or `unrelated`. For `related`, write one sentence stating the relation that cites both beliefs by their \
handles exactly as given (⟦bl:…⟧) and contains no names, numbers or values typed by you: the handles stand for them. \
Example: \"⟦bl:a⟧ and ⟦bl:b⟧ both depend on the same service, so an outage there affects both.\" When unsure, \
say `unrelated`.";

const ENTITY_INSTRUCTIONS: &str = "Each pair is two names of the same type found in the user's memory. Say whether they \
name the same thing (`same`), different things (`different`), or you cannot tell (`unsure`). Different versions of a \
technology (PostgreSQL 16 and PostgreSQL 18) are `different`. Use `unsure` rather than guess: the owner decides those.";

const INDUCE_INSTRUCTIONS: &str = "Each pattern is one choice the user made the same way for several different \
things, each time in their own words or files — say, three projects all on the same database. Judge whether it shows \
the user's own tendency, worth knowing when they start something new (`pattern`), or a coincidence or something \
imposed on them, such as one employer's platform (`coincidence`), using the beliefs and quotes given. Write nothing \
else: Orbit states the tendency itself, labels it inferred, and asks the user to confirm it. When unsure, say \
`coincidence`. Use `pair` for the pattern's index.";

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct PairSide {
    /// `bl_…` for a belief, `en_…` for an entity.
    pub id: String,
    /// The handle to cite it by, for associate tasks.
    pub handle: Option<String>,
    pub text: String,
    /// The user's words behind a belief, or beliefs that mention an entity.
    pub context: Vec<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct ConsolidationTask {
    pub task_id: String,
    /// associate | entity | induce
    pub kind: String,
    /// For associate and entity tasks.
    pub pairs: Vec<[PairSide; 2]>,
    /// For induce tasks.
    pub patterns: Vec<Pattern>,
    pub instructions: String,
}

/// One choice made the same way for several things.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct Pattern {
    /// What was chosen each time: database, language, hosting.
    pub choice: String,
    /// The value chosen each time.
    pub value: String,
    /// The beliefs it rests on, with the user's words.
    pub beliefs: Vec<PairSide>,
}

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
pub struct Judgment {
    /// Index of the pair (or, for induce, the pattern) in the task.
    pub pair: usize,
    /// associate: related | unrelated. entity: same | different | unsure. induce: pattern | coincidence.
    pub verdict: String,
    /// For related: one sentence citing both beliefs by handle.
    #[serde(default)]
    pub statement: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct JudgmentOutcome {
    pub pair: usize,
    pub status: String,
    pub reason: Option<String>,
}

impl Memory {
    /// The next batch of candidates, or `None` when there is nothing to consolidate. Under a
    /// grant, only pairs the client can see are offered.
    pub async fn next_consolidation(&self, client: &str) -> Result<Option<ConsolidationTask>, MemoryError> {
        let mut tx = self.begin().await?;
        self.refresh_inferences_in(&mut tx).await?;
        let associate: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "with cur as (
               select belief_id, subject_id, object_entity_id, lower(believed) as revised from belief
               where tenant_id = $1 and lifecycle = 'current' and upper_inf(believed) and object_entity_id is not null
                 and orbit_belief_admitted(tenant_id, belief_id)),
             degree as (select object_entity_id, count(distinct subject_id) as n from cur group by 1)
             select a.belief_id, b.belief_id from cur a
             join cur b on b.object_entity_id = a.object_entity_id and b.subject_id <> a.subject_id and a.belief_id < b.belief_id
             join degree d on d.object_entity_id = a.object_entity_id and d.n between 2 and $2
             where not exists (select 1 from consolidation_judgment j where j.tenant_id = $1 and j.kind = 'associate'
                                 and j.a_id = a.belief_id and j.b_id = b.belief_id)
             and not exists (select 1 from consolidation_task t where t.tenant_id = $1 and t.kind = 'associate'
                           and t.done_at is null and t.created_at > now() - interval '15 minutes'
                           and t.pairs @> jsonb_build_array(jsonb_build_array(a.belief_id,b.belief_id)))
             order by d.n, greatest(a.revised,b.revised) desc nulls last, a.belief_id, b.belief_id limit $3",
        )
        .bind(self.tenant_id)
        .bind(RARE_BRIDGE)
        .bind(PAIRS_PER_TASK)
        .fetch_all(&mut *tx)
        .await?;
        let (kind, pairs) = if !associate.is_empty() {
            ("associate", associate)
        } else {
            let entities: Vec<(Uuid, Uuid)> = sqlx::query_as(
                "select a.entity_id, b.entity_id from entity a
                 join entity b on b.tenant_id = a.tenant_id and b.type = a.type and a.entity_id < b.entity_id
                 where a.tenant_id = $1 and a.type <> 'self'
                   and orbit_entity_admitted(a.tenant_id, a.entity_id) and orbit_entity_admitted(b.tenant_id, b.entity_id)
                   and similarity(lower(a.canonical_name), lower(b.canonical_name)) > $2
                   and not exists (select 1 from consolidation_judgment j where j.tenant_id = $1 and j.kind = 'entity'
                                     and j.a_id = a.entity_id and j.b_id = b.entity_id)
                   and not exists (select 1 from entity_link l where l.tenant_id = $1
                                     and l.a_id = a.entity_id and l.b_id = b.entity_id)
                 and not exists (select 1 from consolidation_task t where t.tenant_id = $1 and t.kind = 'entity'
                               and t.done_at is null and t.created_at > now() - interval '15 minutes'
                               and t.pairs @> jsonb_build_array(jsonb_build_array(a.entity_id,b.entity_id)))
                 order by similarity(lower(a.canonical_name), lower(b.canonical_name)) desc, a.entity_id, b.entity_id limit $3",
            )
            .bind(self.tenant_id)
            .bind(SIMILAR_NAMES)
            .bind(PAIRS_PER_TASK)
            .fetch_all(&mut *tx)
            .await?;
            ("entity", entities)
        };
        if pairs.is_empty() {
            let task = self.next_induction(&mut tx, client).await?;
            tx.commit().await?;
            return match task {
                Some((task_id, candidates)) => {
                    let mut patterns = Vec::new();
                    for ((predicate, object), supports) in candidates {
                        patterns.push(self.pattern(&predicate, object, &supports).await?);
                    }
                    Ok(Some(ConsolidationTask {
                        task_id,
                        kind: "induce".into(),
                        pairs: Vec::new(),
                        patterns,
                        instructions: INDUCE_INSTRUCTIONS.into(),
                    }))
                }
                None => Ok(None),
            };
        }
        let task_id: Uuid = sqlx::query_scalar(
            "insert into consolidation_task (tenant_id, kind, pairs, client) values ($1, $2, $3, $4) returning task_id",
        )
        .bind(self.tenant_id)
        .bind(kind)
        .bind(serde_json::json!(pairs.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>()))
        .bind(client)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut sides = Vec::new();
        for (a, b) in &pairs {
            sides.push([self.side(kind, *a).await?, self.side(kind, *b).await?]);
        }
        Ok(Some(ConsolidationTask {
            task_id: format!("ct_{}", task_id.simple()),
            kind: kind.into(),
            pairs: sides,
            patterns: Vec::new(),
            instructions: if kind == "associate" {
                ASSOCIATE_INSTRUCTIONS
            } else {
                ENTITY_INSTRUCTIONS
            }
            .into(),
        }))
    }

    /// An induce task over the repeated choices no one has judged, or `None` when there are none.
    async fn next_induction(
        &self,
        tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
        client: &str,
    ) -> Result<Option<(String, Vec<((String, Uuid), Vec<crate::induce::Support>)>)>, MemoryError> {
        let candidates = self.induction_candidates(tx, PAIRS_PER_TASK as usize).await?;
        if candidates.is_empty() {
            return Ok(None);
        }
        let keys: Vec<_> = candidates.iter().map(|((p, o), _)| serde_json::json!([p, o])).collect();
        let task_id: Uuid = sqlx::query_scalar(
            "insert into consolidation_task (tenant_id, kind, pairs, client) values ($1, 'induce', $2, $3) returning task_id",
        )
        .bind(self.tenant_id)
        .bind(serde_json::Value::Array(keys))
        .bind(client)
        .fetch_one(&mut **tx)
        .await?;
        Ok(Some((format!("ct_{}", task_id.simple()), candidates)))
    }

    async fn pattern(
        &self,
        predicate: &str,
        object: Uuid,
        supports: &[crate::induce::Support],
    ) -> Result<Pattern, MemoryError> {
        let mut beliefs: Vec<Uuid> = supports.iter().map(|s| s.belief).collect();
        beliefs.sort();
        beliefs.dedup();
        let mut sides = Vec::new();
        for b in beliefs {
            sides.push(self.side("associate", b).await?);
        }
        let mut tx = self.read().await?;
        let value: String =
            sqlx::query_scalar("select canonical_name from entity where tenant_id = $1 and entity_id = $2")
                .bind(self.tenant_id)
                .bind(object)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(Pattern {
            choice: predicate.to_string(),
            value,
            beliefs: sides,
        })
    }

    async fn side(&self, kind: &str, id: Uuid) -> Result<PairSide, MemoryError> {
        if kind == "associate" {
            let b = self.beliefs_by_id(&[id]).await?.into_iter().next();
            return Ok(PairSide {
                id: format!("bl_{}", id.simple()),
                handle: Some(format!("⟦bl:{}⟧", id.simple())),
                text: b.as_ref().map(|b| b.text.clone()).unwrap_or_default(),
                context: b
                    .map(|b| b.sources.into_iter().map(|s| s.quote).collect())
                    .unwrap_or_default(),
            });
        }
        let mut tx = self.read().await?;
        let name: String =
            sqlx::query_scalar("select canonical_name from entity where tenant_id = $1 and entity_id = $2")
                .bind(self.tenant_id)
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        let about: Vec<Uuid> = sqlx::query_scalar(
            "select belief_id from belief where tenant_id = $1 and (subject_id = $2 or object_entity_id = $2)
               and lifecycle = 'current' and upper_inf(believed) limit 3",
        )
        .bind(self.tenant_id)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let context = self.beliefs_by_id(&about).await?.into_iter().map(|b| b.text).collect();
        Ok(PairSide {
            id: format!("en_{}", id.simple()),
            handle: None,
            text: name,
            context,
        })
    }

    /// Validates and stores the judgements for a task.
    pub async fn complete_consolidation(
        &self,
        task_id: &str,
        client: &str,
        judgments: &[Judgment],
    ) -> Result<Vec<JudgmentOutcome>, MemoryError> {
        let task = task_id
            .strip_prefix("ct_")
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| MemoryError::Invalid(format!("{task_id} is not a consolidation task id")))?;
        let mut tx = self.begin().await?;
        let row: Option<(String, serde_json::Value)> = sqlx::query_as(
            "select kind, pairs from consolidation_task where tenant_id = $1 and task_id = $2 and done_at is null
             and client = $3 and created_at > now() - interval '15 minutes' for update",
        )
        .bind(self.tenant_id)
        .bind(task)
        .bind(client)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((kind, pairs)) = row else {
            return Err(MemoryError::Invalid(format!(
                "task {task_id} is unknown or finished; call orbit_consolidate_next"
            )));
        };
        let derivation: Uuid = sqlx::query_scalar(
            "insert into derivation (stage, engine_version, model_id, params) values ($1, $2, $3, '{}') returning derivation_id",
        )
        .bind(if kind == "induce" { "induce" } else { "relate" })
        .bind(ENGINE)
        .bind(client)
        .fetch_one(&mut *tx)
        .await?;
        if kind == "induce" {
            let keys: Vec<(String, Uuid)> =
                serde_json::from_value(pairs).map_err(|e| MemoryError::Invalid(e.to_string()))?;
            let outcomes = self
                .complete_induction(&mut tx, derivation, client, &keys, judgments)
                .await?;
            sqlx::query("update consolidation_task set done_at = now() where tenant_id = $1 and task_id = $2")
                .bind(self.tenant_id)
                .bind(task)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(outcomes);
        }
        let pairs: Vec<[Uuid; 2]> = serde_json::from_value(pairs).map_err(|e| MemoryError::Invalid(e.to_string()))?;

        let mut outcomes = Vec::new();
        for j in judgments {
            let reject = |reason: String| JudgmentOutcome {
                pair: j.pair,
                status: "rejected".into(),
                reason: Some(reason),
            };
            let Some([a, b]) = pairs.get(j.pair).copied() else {
                outcomes.push(reject(format!("there is no pair {}", j.pair)));
                continue;
            };
            // Recheck both sides under the current grant before recording a decision.
            let eligible: bool = sqlx::query_scalar(if kind == "associate" {
                "select count(*)=2 from belief where tenant_id=$1 and belief_id in ($2,$3)
                 and upper_inf(believed) and lifecycle='current' and orbit_belief_admitted(tenant_id,belief_id)"
            } else {
                "select count(*)=2 from entity where tenant_id=$1 and entity_id in ($2,$3)
                 and orbit_entity_admitted(tenant_id,entity_id)"
            })
            .bind(self.tenant_id)
            .bind(a)
            .bind(b)
            .fetch_one(&mut *tx)
            .await?;
            if !eligible {
                outcomes.push(reject("Pair no longer available".into()));
                continue;
            }
            let allowed: &[&str] = if kind == "associate" {
                &["related", "unrelated"]
            } else {
                &["same", "different", "unsure"]
            };
            if !allowed.contains(&j.verdict.as_str()) {
                outcomes.push(reject(format!("verdict must be one of {}", allowed.join(", "))));
                continue;
            }
            let statement = if j.verdict == "related" {
                match check_statement(j.statement.as_deref().unwrap_or_default(), a, b) {
                    Ok(s) => Some(s),
                    Err(reason) => {
                        outcomes.push(reject(reason));
                        continue;
                    }
                }
            } else {
                None
            };
            let saved=sqlx::query(
                "insert into consolidation_judgment (tenant_id, kind, a_id, b_id, verdict, statement_tpl, client, derivation_id)
                 values ($1, $2, $3, $4, $5, $6, $7, $8) on conflict do nothing",
            )
            .bind(self.tenant_id)
            .bind(&kind)
            .bind(a)
            .bind(b)
            .bind(&j.verdict)
            .bind(&statement)
            .bind(client)
            .bind(derivation)
            .execute(&mut *tx)
            .await?;
            if saved.rows_affected() == 0 {
                outcomes.push(reject("Pair already judged".into()));
                continue;
            }
            if let Some(relation) = match j.verdict.as_str() {
                "same" => Some("same_as"),
                "different" => Some("different_from"),
                _ => None,
            } {
                sqlx::query(
                    "insert into entity_link (tenant_id, a_id, b_id, relation, confidence, asserted_by, derivation_id)
                     values ($1, $2, $3, $4, $5, 'system', $6) on conflict do nothing",
                )
                .bind(self.tenant_id)
                .bind(a)
                .bind(b)
                .bind(relation)
                .bind(AI_LINK_CONFIDENCE)
                .bind(derivation)
                .execute(&mut *tx)
                .await?;
            }
            outcomes.push(JudgmentOutcome {
                pair: j.pair,
                status: "accepted".into(),
                reason: None,
            });
        }
        sqlx::query("update consolidation_task set done_at = now() where tenant_id = $1 and task_id = $2")
            .bind(self.tenant_id)
            .bind(task)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(outcomes)
    }
}

impl Memory {
    async fn complete_induction(
        &self,
        tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
        derivation: Uuid,
        client: &str,
        keys: &[(String, Uuid)],
        judgments: &[Judgment],
    ) -> Result<Vec<JudgmentOutcome>, MemoryError> {
        let mut outcomes = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for j in judgments {
            let outcome = |status: &str, reason: Option<String>| JudgmentOutcome {
                pair: j.pair,
                status: status.into(),
                reason,
            };
            let Some((predicate, object)) = keys.get(j.pair) else {
                outcomes.push(outcome("rejected", Some(format!("there is no pattern {}", j.pair))));
                continue;
            };
            let pattern = match j.verdict.as_str() {
                "pattern" => true,
                "coincidence" => false,
                _ => {
                    outcomes.push(outcome(
                        "rejected",
                        Some("verdict must be one of pattern, coincidence".into()),
                    ));
                    continue;
                }
            };
            if !seen.insert(j.pair) {
                outcomes.push(outcome(
                    "rejected",
                    Some(format!("pattern {} was already judged", j.pair)),
                ));
                continue;
            }
            match self
                .judge_induction(tx, derivation, client, (predicate, *object), pattern)
                .await?
            {
                Ok(()) => outcomes.push(outcome("accepted", None)),
                Err(reason) => outcomes.push(outcome("rejected", Some(reason))),
            }
        }
        Ok(outcomes)
    }
}

/// A relation sentence must cite both beliefs by handle, cite nothing else, and type no value
/// of its own (no digits or literals outside handles: INV-3).
fn check_statement(statement: &str, a: Uuid, b: Uuid) -> Result<String, String> {
    let keys = [a.simple().to_string(), b.simple().to_string()];
    let handles = parse_handles(statement).map_err(|e| format!("statement: {e}"))?;
    for key in &keys {
        if !handles.iter().any(|h| h.kind == HandleKind::Belief && &h.key == key) {
            return Err(format!("the statement must cite ⟦bl:{key}⟧"));
        }
    }
    validate(statement, |h| h.kind == HandleKind::Belief && keys.contains(&h.key))
        .map_err(|v| format!("the statement may only cite the two beliefs and must not type values: {v:?}"))?;
    if statement.len() > 400 {
        return Err("one sentence, please".into());
    }
    Ok(statement.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relation_must_cite_both_beliefs_and_type_no_values() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let (ha, hb) = (format!("⟦bl:{}⟧", a.simple()), format!("⟦bl:{}⟧", b.simple()));
        assert!(check_statement(&format!("{ha} and {hb} share one service."), a, b).is_ok());
        assert!(check_statement(&format!("{ha} relates to something."), a, b).is_err());
        assert!(check_statement(&format!("{ha} and {hb} both allow 500 requests."), a, b).is_err());
    }
}
