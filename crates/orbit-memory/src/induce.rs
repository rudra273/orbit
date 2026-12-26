//! Induction: beliefs Orbit infers from choices the user keeps making
//! ([05 §3.1](../../../docs/architecture/05-memory-model.md), [07 §9](../../../docs/architecture/07-consolidation.md)).
//!
//! Orbit finds the candidates mechanically: one stack choice (database, language, hosting) made
//! the same way for at least three different things, in at least three independent episodes on
//! at least two days, each resting on the user's own words or files (basis `stated` or
//! `observed`). A connected AI, through the consolidation tools, judges whether that is the
//! user's tendency or a coincidence; it types nothing. For a pattern Orbit writes its own claim —
//! speaker `system`, so revision labels it `inferred` — "the owner tends to choose X as their
//! database", with the supporting claims recorded and their quotes as its anchors.
//!
//! An inferred belief is never served as a fact until the owner confirms it ([`BeliefItem::servable`]):
//! it waits in the review queue, and recall shows it with its label without grounding an answer.
//! It is visible only to a grant that sees every claim it rests on (migration 0014). When its
//! support falls below the bar (a project changes database), [`Memory::refresh_inferences`]
//! retracts it and forgets the judgement, so the pattern can be judged again if it returns.
//!
//! [`BeliefItem::servable`]: crate::BeliefItem::servable

use crate::{
    Memory, MemoryError, catalog,
    entity::{self, EntityRef, SELF_TYPE},
};
use chrono::{DateTime, NaiveDate, Utc};
use orbit_core::{Integrity, Sensitivity};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The predicate inferred beliefs are stated with.
pub const PREDICATE: &str = "tends_to_choose";
/// Distinct things the same choice was made for.
pub const MIN_SUBJECTS: usize = 3;
/// Independent episodes (independence groups) behind them.
pub const MIN_EPISODES: usize = 3;
/// Distinct days they were said on.
pub const MIN_DAYS: usize = 2;
/// The weight of Orbit's own derivation, as for an AI's other consolidation judgements.
const INFERENCE_CONFIDENCE: f32 = 0.7;

/// One of the user's claims a pattern rests on.
#[derive(Clone, Debug)]
pub(crate) struct Support {
    pub claim: Uuid,
    pub belief: Uuid,
    pub subject: Uuid,
    pub group: String,
    pub at: DateTime<Utc>,
    pub integrity: Integrity,
    pub sensitivity: Sensitivity,
    pub source: Uuid,
}

/// Whether a set of supports is enough to infer from: `(subject, independence group, day)` each.
pub fn qualifies<'a>(supports: impl IntoIterator<Item = (Uuid, &'a str, NaiveDate)>) -> bool {
    let (mut subjects, mut groups, mut days) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for (subject, group, day) in supports {
        subjects.insert(subject);
        groups.insert(group);
        days.insert(day);
    }
    subjects.len() >= MIN_SUBJECTS && groups.len() >= MIN_EPISODES && days.len() >= MIN_DAYS
}

fn enough(supports: &[Support]) -> bool {
    qualifies(
        supports
            .iter()
            .map(|s| (s.subject, s.group.as_str(), s.at.date_naive())),
    )
}

/// The choices that can be generalised over: stack predicates whose object is a thing.
fn inducible() -> Vec<String> {
    catalog::PREDICATES
        .iter()
        .filter(|p| p.kind == "project.stack" && p.object == catalog::ObjectKind::Entity)
        .map(|p| p.name.to_string())
        .collect()
}

type SupportRow = (
    String,
    Uuid,
    Uuid,
    Uuid,
    Uuid,
    String,
    DateTime<Utc>,
    String,
    String,
    Uuid,
);

/// Every repeated choice and its supports. `masked`: only beliefs the reader's grant admits
/// (what a client may be asked about); otherwise everything (Orbit's own upkeep).
pub(crate) async fn patterns(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    masked: bool,
) -> Result<BTreeMap<(String, Uuid), Vec<Support>>, sqlx::Error> {
    let rows: Vec<SupportRow> = sqlx::query_as(
        "select b.predicate, b.object_entity_id, c.claim_id, b.belief_id, b.subject_id, c.independence_group,
                c.asserted_at, c.integrity::text, c.sensitivity::text, c.source_id
         from belief b
         join justification j on j.tenant_id = b.tenant_id and j.belief_id = b.belief_id and j.role = 'supports'
         join claim c on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
         where b.tenant_id = $1 and b.predicate = any($2) and b.object_entity_id is not null and not b.negated
           and b.lifecycle = 'current' and upper_inf(b.believed) and b.basis in ('stated', 'observed')
           and c.retracted_at is null and c.echo_of_belief is null and c.explicitness = 'explicit'
           and (c.speaker_role = 'user' and c.integrity in ('user_direct', 'user_artifact')
                or c.speaker_role = 'tool' and c.integrity = 'user_artifact')
           and (not $3 or orbit_belief_admitted(b.tenant_id, b.belief_id))",
    )
    .bind(tenant)
    .bind(inducible())
    .bind(masked)
    .fetch_all(&mut **tx)
    .await?;
    let mut out: BTreeMap<(String, Uuid), Vec<Support>> = BTreeMap::new();
    for (predicate, object, claim, belief, subject, group, at, integrity, sensitivity, source) in rows {
        let (Some(integrity), Some(sensitivity)) = (
            crate::intake::parse_integrity(&integrity),
            crate::intake::parse_sensitivity(&sensitivity),
        ) else {
            continue;
        };
        out.entry((predicate, object)).or_default().push(Support {
            claim,
            belief,
            subject,
            group,
            at,
            integrity,
            sensitivity,
            source,
        });
    }
    out.retain(|_, s| enough(s));
    Ok(out)
}

impl Memory {
    /// Repeated choices the reader can see in full and no one has judged yet.
    pub(crate) async fn induction_candidates(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        limit: usize,
    ) -> Result<Vec<((String, Uuid), Vec<Support>)>, MemoryError> {
        let judged: Vec<(String, Uuid)> = sqlx::query_as(
            "select predicate, object_entity_id from induction where tenant_id = $1
                union all select pair->>0, (pair->>1)::uuid from consolidation_task t
                cross join lateral jsonb_array_elements(t.pairs) as item(pair)
                where t.tenant_id=$1 and t.kind='induce' and t.done_at is null
                and t.created_at > now() - interval '15 minutes'
                ",
        )
        .bind(self.tenant_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut candidates: Vec<_> = patterns(tx, self.tenant_id, true)
            .await?
            .into_iter()
            .filter(|(key, _)| !judged.contains(key))
            .collect();
        candidates.sort_by_key(|(_, support)| {
            std::cmp::Reverse((
                support.iter().map(|s| s.subject).collect::<BTreeSet<_>>().len(),
                support.iter().map(|s| s.at).max(),
            ))
        });
        candidates.truncate(limit);
        Ok(candidates)
    }

    /// Records a judgement on one repeated choice and, for a pattern, stores Orbit's claim. The
    /// supports are recomputed now under the reader's grant, so a client cannot widen them.
    pub(crate) async fn judge_induction(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        derivation: Uuid,
        client: &str,
        (predicate, object): (&str, Uuid),
        pattern: bool,
    ) -> Result<Result<(), String>, MemoryError> {
        let key = (predicate.to_string(), object);
        let Some(supports) = patterns(tx, self.tenant_id, true).await?.remove(&key) else {
            return Ok(Err(
                "the supporting beliefs changed and no longer qualify; call orbit_consolidate_next".into(),
            ));
        };
        let claim = if pattern {
            Some(
                self.store_inference(tx, derivation, predicate, object, &supports)
                    .await?,
            )
        } else {
            None
        };
        sqlx::query(
            "insert into induction (tenant_id, predicate, object_entity_id, verdict, claim_id, client, derivation_id)
             values ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(self.tenant_id)
        .bind(predicate)
        .bind(object)
        .bind(if pattern { "pattern" } else { "coincidence" })
        .bind(claim)
        .bind(client)
        .bind(derivation)
        .execute(&mut **tx)
        .await?;
        Ok(Ok(()))
    }

    async fn store_inference(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        derivation: Uuid,
        predicate: &str,
        object: Uuid,
        supports: &[Support],
    ) -> Result<Uuid, MemoryError> {
        let me = entity::resolve(
            tx,
            self.tenant_id,
            &EntityRef {
                name: String::new(),
                kind: SELF_TYPE.into(),
            },
        )
        .await?;
        let latest = supports.iter().max_by_key(|s| s.at).expect("a pattern has supports");
        let integrity = Integrity::derived(supports.iter().map(|s| s.integrity)).expect("supports");
        let sensitivity = Sensitivity::derived(supports.iter().map(|s| s.sensitivity)).expect("supports");
        // Orbit writes the statement: handles and the choice's own predicate name, nothing typed.
        let statement = format!(
            "⟦en:{}⟧ tends to choose ⟦en:{}⟧ as {}",
            me.simple(),
            object.simple(),
            predicate.replace('_', " ")
        );
        let claim_id = Uuid::now_v7();
        sqlx::query(
            "insert into claim (tenant_id, claim_id, source_id, speaker_role, act, subject_id, predicate,
                                object_entity_id, negated, scope, statement_tpl, asserted_at, explicitness,
                                extract_conf, integrity, sensitivity, independence_group, derivation_id)
             values ($1, $2, $3, 'system', 'evaluate', $4, $5, $6, false, $7, $8, $9, 'explicit', $10,
                     $11::integrity, $12::sensitivity, $13, $14)",
        )
        .bind(self.tenant_id)
        .bind(claim_id)
        .bind(latest.source)
        .bind(me)
        .bind(PREDICATE)
        .bind(object)
        .bind(serde_json::json!({ "about": predicate }))
        .bind(&statement)
        .bind(latest.at)
        .bind(INFERENCE_CONFIDENCE)
        .bind(integrity.as_str())
        .bind(sensitivity.as_str())
        .bind(format!("induce:{predicate}:{}", object.simple()))
        .bind(derivation)
        .execute(&mut **tx)
        .await?;
        self.link_supports(tx, claim_id, supports).await?;
        self.revise(tx, me, PREDICATE).await?;
        sqlx::query(
            "insert into review_item (tenant_id, claim_id, version_key, reason) values ($1, $2, $2, 'inference')
             on conflict do nothing",
        )
        .bind(self.tenant_id)
        .bind(claim_id)
        .execute(&mut **tx)
        .await?;
        Ok(claim_id)
    }

    /// Records the claims an inference rests on, and takes their quotes as its anchors.
    async fn link_supports(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        claim_id: Uuid,
        supports: &[Support],
    ) -> Result<(), sqlx::Error> {
        let ids: Vec<Uuid> = supports.iter().map(|s| s.claim).collect();
        sqlx::query("delete from claim_support where tenant_id = $1 and claim_id = $2")
            .bind(self.tenant_id)
            .bind(claim_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("delete from claim_anchor where tenant_id = $1 and claim_id = $2")
            .bind(self.tenant_id)
            .bind(claim_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "insert into claim_support (tenant_id, claim_id, support_claim_id)
             select $1, $2, unnest($3::uuid[]) on conflict do nothing",
        )
        .bind(self.tenant_id)
        .bind(claim_id)
        .bind(&ids)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "insert into claim_anchor (tenant_id, claim_id, evidence_id, byte_start, byte_end, span_sha256, role)
             select tenant_id, $2, evidence_id, byte_start, byte_end, span_sha256, 'content' from claim_anchor
             where tenant_id = $1 and claim_id = any($3) and role = 'content'
             on conflict do nothing",
        )
        .bind(self.tenant_id)
        .bind(claim_id)
        .bind(&ids)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Brings every inferred claim in line with what it rests on now: new supports are added,
    /// and one that no longer meets the bar is retracted and its judgement forgotten. Returns
    /// how many were retracted. Runs over the whole brain, whatever the reader's grant.
    pub async fn refresh_inferences(&self) -> Result<usize, MemoryError> {
        let mut tx = self.begin().await?;
        let n = self.refresh_inferences_in(&mut tx).await?;
        tx.commit().await?;
        Ok(n)
    }

    pub(crate) async fn refresh_inferences_in(&self, tx: &mut Transaction<'_, Postgres>) -> Result<usize, MemoryError> {
        let live: Vec<(String, Uuid, Uuid, Uuid)> = sqlx::query_as(
            "select i.predicate, i.object_entity_id, c.claim_id, c.subject_id from induction i
             join claim c on c.tenant_id = i.tenant_id and c.claim_id = i.claim_id
             where i.tenant_id = $1 and i.verdict = 'pattern' and c.retracted_at is null",
        )
        .bind(self.tenant_id)
        .fetch_all(&mut **tx)
        .await?;
        if live.is_empty() {
            return Ok(0);
        }
        let mut all = patterns(tx, self.tenant_id, false).await?;
        let (mut retracted, mut touched) = (0, BTreeSet::new());
        for (predicate, object, claim, me) in live {
            let recorded: BTreeSet<Uuid> =
                sqlx::query_scalar("select support_claim_id from claim_support where tenant_id = $1 and claim_id = $2")
                    .bind(self.tenant_id)
                    .bind(claim)
                    .fetch_all(&mut **tx)
                    .await?
                    .into_iter()
                    .collect();
            match all.remove(&(predicate.clone(), object)) {
                Some(supports) => {
                    let now: BTreeSet<Uuid> = supports.iter().map(|s| s.claim).collect();
                    if now != recorded {
                        self.link_supports(tx, claim, &supports).await?;
                        touched.insert(me);
                    }
                }
                None => {
                    sqlx::query(
                        "update claim set retracted_at = now(), retract_reason = 'inference lost its support'
                         where tenant_id = $1 and claim_id = $2",
                    )
                    .bind(self.tenant_id)
                    .bind(claim)
                    .execute(&mut **tx)
                    .await?;
                    sqlx::query(
                        "delete from induction where tenant_id = $1 and predicate = $2 and object_entity_id = $3",
                    )
                    .bind(self.tenant_id)
                    .bind(&predicate)
                    .bind(object)
                    .execute(&mut **tx)
                    .await?;
                    sqlx::query(
                        "update review_item set resolved_at = now(), resolution = 'support lost'
                         where tenant_id = $1 and claim_id = $2 and resolved_at is null",
                    )
                    .bind(self.tenant_id)
                    .bind(claim)
                    .execute(&mut **tx)
                    .await?;
                    retracted += 1;
                    touched.insert(me);
                }
            }
        }
        for me in touched {
            self.revise(tx, me, PREDICATE).await?;
        }
        Ok(retracted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_things_in_three_episodes_over_two_days_are_needed() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 1, d).unwrap();
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        assert!(qualifies([(a, "g1", day(1)), (b, "g2", day(1)), (c, "g3", day(2))]));
        // All on one day: repeated in a burst, not a habit.
        assert!(!qualifies([(a, "g1", day(1)), (b, "g2", day(1)), (c, "g3", day(1))]));
        // Two things, however often.
        assert!(!qualifies([(a, "g1", day(1)), (b, "g2", day(2)), (a, "g3", day(3))]));
        // Three things said in one episode count as one observation.
        assert!(!qualifies([(a, "g1", day(1)), (b, "g1", day(1)), (c, "g2", day(2))]));
    }

    #[test]
    fn only_stack_choices_are_generalised_over() {
        let names = inducible();
        assert!(names.contains(&"database".to_string()) && names.contains(&"language".to_string()));
        assert!(!names.iter().any(|n| n == PREDICATE || n == "lead" || n == "rate_limit"));
    }
}
