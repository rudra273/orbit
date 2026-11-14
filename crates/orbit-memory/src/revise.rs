//! Revision: recomputing a slot family's beliefs from all of its claims, and storing the result
//! bitemporally ([07 §1–3](../../../docs/architecture/07-consolidation.md)).
//!
//! The family's claims are replayed by `orbit-revision` (Scope-Before-Supersede, order
//! independent). The stored versions believed now are then compared with the result: a version
//! that changed is closed in system time (`believed` ends now) and a new row opened, so what
//! Orbit believed at any past moment stays answerable. Nothing is edited in place.
//!
//! Left out of replay: retracted claims, echoes of what Orbit served (the Echo Guard), an
//! assistant's suggestions (they wait for the user to ratify them), and claims below the
//! predicate's integrity floor (INV-6).

use crate::{
    Memory, MemoryError, catalog,
    intake::{parse_author, parse_integrity},
};
use chrono::{DateTime, Utc};
use orbit_core::{ClaimId, Explicitness, LiteralId, Scope, SpeechAct};
use orbit_revision::{BeliefVersion, Claim, LinkKind, ReviewReason, StructuredOnly, Value, assess, replay};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

type ClaimRow = (
    Uuid,
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    bool,
    serde_json::Value,
    DateTime<Utc>,
    String,
    String,
    f32,
    String,
);

/// The stored part of a version that, if it differs, means a new row.
#[derive(PartialEq)]
struct Stored {
    object_entity: Option<Uuid>,
    object_literal: Option<Uuid>,
    negated: bool,
    scope: serde_json::Value,
    valid_from: DateTime<Utc>,
    valid_to: Option<DateTime<Utc>>,
    lifecycle: String,
    standing: String,
    basis: String,
    confidence: i32,
    /// What it replaced or refined. A late-arriving older claim changes only this.
    links: serde_json::Value,
}

impl Memory {
    /// Recomputes and stores the beliefs about `predicate` of `subject`.
    pub(crate) async fn revise(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        subject: Uuid,
        predicate: &str,
    ) -> Result<(), MemoryError> {
        let def = catalog::get(predicate);
        let info = def.map_or(catalog::UNLISTED, |d| d.info);
        let floor = def.map(|d| d.min_integrity);

        let rows: Vec<ClaimRow> = sqlx::query_as(
            "select claim_id, speaker_role, act, object_entity_id, object_literal_id, negated, scope, asserted_at,
                    integrity::text, explicitness, extract_conf, independence_group
             from claim where tenant_id = $1 and subject_id = $2 and predicate = $3 and retracted_at is null
               and echo_of_belief is null",
        )
        .bind(self.tenant_id)
        .bind(subject)
        .bind(predicate)
        .fetch_all(&mut **tx)
        .await?;
        let claims: Vec<Claim> = rows
            .into_iter()
            .filter_map(
                |(id, speaker, act, entity, literal, negated, scope, at, integrity, explicitness, conf, group)| {
                    let act = parse_act(&act)?;
                    let integrity = parse_integrity(&integrity)?;
                    if act == SpeechAct::Hypothesize || floor.is_some_and(|f| integrity < f) {
                        return None;
                    }
                    Some(Claim {
                        id: ClaimId(id),
                        speaker: parse_author(&speaker)?,
                        act,
                        subject,
                        predicate: predicate.to_string(),
                        object: match (entity, literal) {
                            (Some(e), _) => Value::Entity(e),
                            (_, Some(l)) => Value::Literal(LiteralId(l)),
                            _ => return None,
                        },
                        negated,
                        scope: serde_json::from_value(scope).ok()?,
                        asserted_at: at,
                        valid_hint: None,
                        integrity,
                        explicitness: if explicitness == "explicit" {
                            Explicitness::Explicit
                        } else {
                            Explicitness::Implicit
                        },
                        extract_confidence: conf,
                        independence_group: group,
                        corrects: None,
                    })
                },
            )
            .collect();
        let state = replay(&claims, &info, &StructuredOnly).expect("claims were loaded for one family");

        let kind = def.map_or("fact", |d| d.kind);
        let open: Vec<(Uuid, Uuid, Stored)> = self.open_versions(tx, subject, predicate).await?;
        let mut keep: Vec<Uuid> = Vec::new();
        for v in &state.versions {
            let a = assess(v, &claims);
            let stored = to_stored(v, &a);
            if let Some((belief_id, ..)) = open.iter().find(|(_, key, s)| *key == v.key.0 && *s == stored) {
                keep.push(*belief_id);
                continue;
            }
            self.close(tx, &open, v.key.0).await?;
            self.insert_version(tx, subject, predicate, kind, info.cardinality, v, &a, &stored)
                .await?;
        }
        // Versions that no longer exist at all (their claims were retracted).
        for (belief_id, key, _) in &open {
            if !keep.contains(belief_id) && !state.versions.iter().any(|v| v.key.0 == *key) {
                sqlx::query("update belief set believed = tstzrange(lower(believed), now()) where tenant_id = $1 and belief_id = $2")
                    .bind(self.tenant_id)
                    .bind(belief_id)
                    .execute(&mut **tx)
                    .await?;
            }
        }
        for r in &state.reviews {
            sqlx::query(
                "insert into review_item (tenant_id, claim_id, version_key, reason) values ($1, $2, $3, $4)
                 on conflict do nothing",
            )
            .bind(self.tenant_id)
            .bind(r.claim.0)
            .bind(r.version.0)
            .bind(match r.reason {
                ReviewReason::Dispute => "dispute",
                ReviewReason::WeakCorrection => "weak_correction",
            })
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    async fn open_versions(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        subject: Uuid,
        predicate: &str,
    ) -> Result<Vec<(Uuid, Uuid, Stored)>, sqlx::Error> {
        type Row = (
            Uuid,
            Uuid,
            Option<Uuid>,
            Option<Uuid>,
            bool,
            serde_json::Value,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            String,
            String,
            String,
            f32,
            serde_json::Value,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "select belief_id, version_key, object_entity_id, object_literal_id, negated, scope, lower(valid), upper(valid),
                    lifecycle::text, standing::text, basis::text, confidence, links
             from belief where tenant_id = $1 and subject_id = $2 and predicate = $3 and upper_inf(believed)",
        )
        .bind(self.tenant_id)
        .bind(subject)
        .bind(predicate)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    key,
                    entity,
                    literal,
                    negated,
                    scope,
                    from,
                    to,
                    lifecycle,
                    standing,
                    basis,
                    confidence,
                    links,
                )| {
                    let stored = Stored {
                        object_entity: entity,
                        object_literal: literal,
                        negated,
                        scope,
                        valid_from: from,
                        valid_to: to,
                        lifecycle,
                        standing,
                        basis,
                        confidence: (confidence * 1000.0).round() as i32,
                        links,
                    };
                    (id, key, stored)
                },
            )
            .collect())
    }

    /// Ends, in system time, the open row of the version with this key, if there is one.
    async fn close(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        open: &[(Uuid, Uuid, Stored)],
        key: Uuid,
    ) -> Result<(), sqlx::Error> {
        for (belief_id, _, _) in open.iter().filter(|(_, k, _)| *k == key) {
            sqlx::query("update belief set believed = tstzrange(lower(believed), now()) where tenant_id = $1 and belief_id = $2")
                .bind(self.tenant_id)
                .bind(belief_id)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_version(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        subject: Uuid,
        predicate: &str,
        kind: &str,
        cardinality: orbit_revision::Cardinality,
        v: &BeliefVersion,
        a: &orbit_revision::Assessment,
        stored: &Stored,
    ) -> Result<(), MemoryError> {
        let scope_key = v.scope.key();
        let mut slot_key = format!("{subject}|{predicate}|{scope_key}");
        if cardinality == orbit_revision::Cardinality::Multi {
            slot_key += &format!("|{}", object_key(&v.object));
        }
        let statement: String =
            sqlx::query_scalar("select statement_tpl from claim where tenant_id = $1 and claim_id = $2")
                .bind(self.tenant_id)
                .bind(v.key.0)
                .fetch_one(&mut **tx)
                .await?;
        let derivation: Uuid = sqlx::query_scalar(
            "insert into derivation (stage, engine_version, params) values ('revise', $1, '{}') returning derivation_id",
        )
        .bind(crate::intake::ENGINE)
        .fetch_one(&mut **tx)
        .await?;
        let belief_id = Uuid::now_v7();
        sqlx::query(
            "insert into belief (tenant_id, belief_id, slot_key, version_key, kind, subject_id, predicate,
                                 object_entity_id, object_literal_id, negated, scope, scope_key, statement_tpl,
                                 valid, believed, basis, standing, lifecycle, confidence, integrity, sensitivity,
                                 links, derivation_id)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                     tstzrange($14, $15), tstzrange(now(), null), $16::basis, $17::standing, $18::lifecycle, $19,
                     $20::integrity, 'work', $21, $22)",
        )
        .bind(self.tenant_id)
        .bind(belief_id)
        .bind(slot_key)
        .bind(v.key.0)
        .bind(kind)
        .bind(subject)
        .bind(predicate)
        .bind(stored.object_entity)
        .bind(stored.object_literal)
        .bind(v.negated)
        .bind(&stored.scope)
        .bind(scope_key)
        .bind(statement)
        .bind(v.valid_from)
        .bind(v.valid_to)
        .bind(&stored.basis)
        .bind(&stored.standing)
        .bind(&stored.lifecycle)
        .bind(a.confidence)
        .bind(a.integrity.as_str())
        .bind(&stored.links)
        .bind(derivation)
        .execute(&mut **tx)
        .await?;
        for (claims, role) in [(&v.supports, "supports"), (&v.attacks, "attacks")] {
            for c in claims {
                sqlx::query(
                    "insert into justification (tenant_id, belief_id, claim_id, role) values ($1, $2, $3, $4) on conflict do nothing",
                )
                .bind(self.tenant_id)
                .bind(belief_id)
                .bind(c.0)
                .bind(role)
                .execute(&mut **tx)
                .await?;
            }
        }
        Ok(())
    }
}

fn to_stored(v: &BeliefVersion, a: &orbit_revision::Assessment) -> Stored {
    let (object_entity, object_literal) = match &v.object {
        Value::Entity(e) => (Some(*e), None),
        Value::Literal(l) => (None, Some(l.0)),
        Value::Text(_) => (None, None),
    };
    Stored {
        object_entity,
        object_literal,
        negated: v.negated,
        scope: serde_json::to_value(&v.scope).expect("a map of strings"),
        valid_from: v.valid_from,
        valid_to: v.valid_to,
        lifecycle: v.lifecycle.as_str().to_string(),
        standing: if v.disputed {
            "disputed".into()
        } else {
            a.standing.as_str().to_string()
        },
        basis: a.basis.as_str().to_string(),
        confidence: (a.confidence * 1000.0).round() as i32,
        links: serde_json::Value::Array(
            v.links
                .iter()
                .map(|l| serde_json::json!({ "kind": link_name(l.kind), "target": l.target.0 }))
                .collect(),
        ),
    }
}

fn object_key(v: &Value) -> String {
    match v {
        Value::Entity(e) => format!("en:{e}"),
        Value::Literal(l) => format!("lt:{}", l.0),
        Value::Text(t) => format!("tx:{t}"),
    }
}

pub(crate) fn link_name(k: LinkKind) -> &'static str {
    match k {
        LinkKind::Supersedes => "supersedes",
        LinkKind::Refines => "refines",
        LinkKind::Specializes => "specializes",
        LinkKind::Generalizes => "generalizes",
        LinkKind::Overlaps => "overlaps",
        LinkKind::Corrects => "corrects",
        LinkKind::Overrides => "overrides",
        LinkKind::DisputedWith => "disputed_with",
    }
}

pub(crate) fn parse_act(s: &str) -> Option<SpeechAct> {
    Some(match s {
        "assert" => SpeechAct::Assert,
        "prefer" => SpeechAct::Prefer,
        "decide" => SpeechAct::Decide,
        "plan" => SpeechAct::Plan,
        "commit" => SpeechAct::Commit,
        "instruct" => SpeechAct::Instruct,
        "correct" => SpeechAct::Correct,
        "reject" => SpeechAct::Reject,
        "ask" => SpeechAct::Ask,
        "hypothesize" => SpeechAct::Hypothesize,
        "define" => SpeechAct::Define,
        "report" => SpeechAct::Report,
        "evaluate" => SpeechAct::Evaluate,
        "rationale" => SpeechAct::Rationale,
        "ratify" => SpeechAct::Ratify,
        _ => return None,
    })
}

/// A scope as stored: a JSON object of strings.
pub(crate) fn scope_of(v: &serde_json::Value) -> Scope {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

impl Memory {
    /// Revises every slot whose believed versions still rest on a claim that has since been
    /// retracted (for instance because its evidence was erased). Returns how many slots changed.
    pub async fn settle(&self) -> Result<usize, MemoryError> {
        let mut tx = self.begin().await?;
        let families: Vec<(Uuid, String)> = sqlx::query_as(
            "select distinct b.subject_id, b.predicate from belief b
             join justification j on j.tenant_id = b.tenant_id and j.belief_id = b.belief_id
             join claim c on c.tenant_id = j.tenant_id and c.claim_id = j.claim_id
             where b.tenant_id = $1 and upper_inf(b.believed) and c.retracted_at is not null",
        )
        .bind(self.tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        for (subject, predicate) in &families {
            self.revise(&mut tx, *subject, predicate).await?;
        }
        tx.commit().await?;
        Ok(families.len())
    }
}
