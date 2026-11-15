//! Episodes: conversations cut where the topic changes, each with a salience and a tier
//! ([06 §3 and §6](../../../docs/architecture/06-memory-formation.md)).
//!
//! The deciding is done by pure functions in `orbit-formation` ([`segment`], [`salience`]); this
//! module feeds them from the ledger and stores the result. It follows the change feed like the
//! indexers do. New turns re-open only the tail of their conversation: everything from the start
//! of its last automatically placed episode is segmented again, which gives the same episodes as
//! segmenting the whole conversation at once.
//!
//! Extraction then works through episodes ([`crate::queue`]): `Full` first, most salient first,
//! then `Light`; `Raw` episodes wait until one of their turns is recalled ([`Memory::promote`]).

use crate::{Memory, MemoryError, catalog, entity};
use chrono::{DateTime, Utc};
use orbit_formation::{
    detect_literals,
    salience::{self, Known, Thresholds, Tier, Weights},
    segment::{self, Params, Reason, SegTurn},
};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

const CONSUMER: &str = "episodes";
/// Feed entries read per round.
const BATCH: i64 = 2_000;

/// How conversations become episodes and tiers. The defaults are what Orbit runs with; the
/// switches exist so each mechanism can be measured against doing without it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Formation {
    pub params: Params,
    pub weights: Weights,
    pub thresholds: Thresholds,
    /// Spillover between neighbouring episodes of a conversation; 0 turns it off.
    pub spillover: f32,
    /// With `false`, every episode is `Full`: everything is extracted, salient first.
    pub gate: bool,
}

impl Default for Formation {
    fn default() -> Self {
        Self {
            params: Params::default(),
            weights: Weights::default(),
            thresholds: Thresholds::default(),
            spillover: 0.0,
            gate: true,
        }
    }
}

impl Formation {
    /// No topic or time boundaries: a conversation is cut every `max_len` turns, as extraction
    /// did before episodes existed.
    pub fn fixed_cuts(self) -> Self {
        Self {
            params: Params {
                gap_secs: i64::MAX,
                topic: false,
                ..self.params
            },
            ..self
        }
    }
}

/// Turns worth reading: what the user and assistants said, and files from the user's own
/// repositories (tool-read `user_artifact` evidence, from `orbit import artifact`) — not tool
/// activity inside a session or injected context.
pub(crate) const CONVERSATION: &str =
    "(e.author_role in ('user', 'assistant') and coalesce(e.author_ref, '') not like 'tool_use:%'
       and coalesce(e.author_ref, '') not in ('command_execution', 'client_context')
       or e.author_role = 'tool' and e.integrity = 'user_artifact')
     and e.content is not null and e.erased_at is null";

struct Row {
    evidence_id: Uuid,
    seq: i32,
    user: bool,
    at: DateTime<Utc>,
    text: Option<String>,
}

struct Existing {
    episode_id: Uuid,
    done_seq: Option<i32>,
    promoted_tier: Option<i16>,
}

impl Memory {
    /// Segments conversations that have new turns. Returns how many conversations were touched.
    pub async fn segment_once(&self) -> Result<usize, MemoryError> {
        let mut tx = self.begin().await?;
        let cursor: i64 = sqlx::query_scalar(
            "select coalesce((select last_seq from feed_cursor where tenant_id = $1 and consumer = $2), 0)",
        )
        .bind(self.tenant_id)
        .bind(CONSUMER)
        .fetch_one(&mut *tx)
        .await?;
        let feed: Vec<(i64, Option<Uuid>)> = sqlx::query_as(
            "select tenant_seq, (payload->>'source_id')::uuid from outbox
             where tenant_id = $1 and tenant_seq > $2 and topic = 'evidence.appended' order by tenant_seq limit $3",
        )
        .bind(self.tenant_id)
        .bind(cursor)
        .bind(BATCH)
        .fetch_all(&mut *tx)
        .await?;
        let Some(&(last, _)) = feed.last() else { return Ok(0) };
        let mut sources: Vec<Uuid> = feed.iter().filter_map(|(_, s)| *s).collect();
        sources.sort();
        sources.dedup();
        for source in &sources {
            self.resegment(&mut tx, *source, None).await?;
        }
        sqlx::query(
            "insert into feed_cursor (tenant_id, consumer, last_seq) values ($1, $2, $3)
             on conflict (tenant_id, consumer) do update set last_seq = excluded.last_seq",
        )
        .bind(self.tenant_id)
        .bind(CONSUMER)
        .bind(last)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(sources.len())
    }

    /// Segments until the feed is read to its end.
    pub async fn segment_pending(&self) -> Result<(), MemoryError> {
        while self.segment_once().await? > 0 {}
        Ok(())
    }

    /// Rebuilds a conversation's episodes from the start of the last automatically placed one at
    /// or before `touched` (by default its last episode) to its end.
    pub(crate) async fn resegment(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        source: Uuid,
        touched: Option<i32>,
    ) -> Result<(), MemoryError> {
        let f = &self.formation;
        let from: Option<i32> = sqlx::query_scalar(
            "select seq_from from episode where tenant_id = $1 and source_id = $2 and level = 'episode'
               and boundary <> 'reported' and seq_from <= coalesce($3, 2147483647)
             order by seq_from desc limit 1",
        )
        .bind(self.tenant_id)
        .bind(source)
        .bind(touched)
        .fetch_optional(&mut **tx)
        .await?;
        let from = from.unwrap_or(i32::MIN);

        type Raw = (Uuid, i32, String, DateTime<Utc>, Option<Vec<u8>>, bool);
        // A file the user controls counts as the user's for salience and boundaries: they keep it.
        let raw: Vec<Raw> = sqlx::query_as(&format!(
            "select e.evidence_id, e.seq,
                    case when e.integrity = 'user_artifact' then 'user' else e.author_role end,
                    e.occurred_at, e.content, ({CONVERSATION}) from evidence e
             where e.tenant_id = $1 and e.source_id = $2 and e.seq >= $3 order by e.seq"
        ))
        .bind(self.tenant_id)
        .bind(source)
        .bind(from)
        .fetch_all(&mut **tx)
        .await?;
        let rows: Vec<Row> = raw
            .into_iter()
            .map(|(evidence_id, seq, author, at, content, conversation)| Row {
                evidence_id,
                seq,
                user: author == "user",
                at,
                text: content
                    .filter(|_| conversation)
                    .map(|c| String::from_utf8_lossy(&c).into_owned()),
            })
            .collect();
        let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
            return Ok(());
        };
        let (first_seq, last_seq) = (first.seq, last.seq);
        let turns: Vec<&Row> = rows.iter().filter(|r| r.text.is_some()).collect();

        // Where episodes start.
        let vectors = self.turn_vectors(tx, &turns).await?;
        let seg: Vec<SegTurn> = turns
            .iter()
            .map(|r| SegTurn {
                at: r.at.timestamp(),
                user: r.user,
                terms: segment::terms(r.text.as_deref().unwrap_or_default()),
                vector: vectors.get(&r.evidence_id).cloned(),
            })
            .collect();
        let reported: Vec<i32> = sqlx::query_scalar(
            "select seq from episode_boundary where tenant_id = $1 and source_id = $2 and seq >= $3",
        )
        .bind(self.tenant_id)
        .bind(source)
        .bind(from)
        .fetch_all(&mut **tx)
        .await?;
        let reported: Vec<usize> = reported
            .iter()
            .filter_map(|seq| turns.iter().position(|r| r.seq == *seq))
            .collect();
        let starts = segment::boundaries(&seg, &reported, &f.params);

        // How much each turn matters.
        let scores = self.score_turns(tx, &turns).await?;

        // Episode ranges over every piece of evidence: tool activity stays with the turns before it.
        struct Range {
            from: i32,
            to: i32,
            reason: Reason,
            salience: f32,
            span: (DateTime<Utc>, DateTime<Utc>),
        }
        let mut ranges: Vec<Range> = Vec::new();
        let cuts: Vec<(i32, Reason)> = if starts.is_empty() {
            vec![(first_seq, Reason::Start)]
        } else {
            starts
                .iter()
                .enumerate()
                .map(|(k, b)| (if k == 0 { first_seq } else { turns[b.index].seq }, b.reason))
                .collect()
        };
        for (k, &(seq_from, reason)) in cuts.iter().enumerate() {
            let seq_to = cuts.get(k + 1).map_or(last_seq, |(next, _)| next - 1);
            let inside = |r: &&Row| r.seq >= seq_from && r.seq <= seq_to;
            let salience = turns
                .iter()
                .zip(&scores)
                .filter(|(r, _)| inside(r))
                .map(|(_, s)| s.0)
                .fold(0.0, f32::max);
            let times: Vec<DateTime<Utc>> = rows.iter().filter(inside).map(|r| r.at).collect();
            let span = (
                times.iter().min().copied().unwrap_or(first.at),
                times.iter().max().copied().unwrap_or(first.at),
            );
            ranges.push(Range {
                from: seq_from,
                to: seq_to,
                reason,
                salience,
                span,
            });
        }

        // Carry over what extraction has already processed.
        let existing: BTreeMap<i32, Existing> = sqlx::query_as::<_, (i32, Uuid, Option<i32>, Option<i16>)>(
            "select seq_from, episode_id, done_seq, promoted_tier from episode
             where tenant_id = $1 and source_id = $2 and level = 'episode' and seq_from >= $3",
        )
        .bind(self.tenant_id)
        .bind(source)
        .bind(from)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|(seq_from, episode_id, done_seq, promoted_tier)| {
            (
                seq_from,
                Existing {
                    episode_id,
                    done_seq,
                    promoted_tier,
                },
            )
        })
        .collect();
        let legacy: Option<i32> =
            sqlx::query_scalar("select done_seq from extraction_progress where tenant_id = $1 and source_id = $2")
                .bind(self.tenant_id)
                .bind(source)
                .fetch_optional(&mut **tx)
                .await?;
        let project: Option<Uuid> =
            sqlx::query_scalar("select project_id from source where tenant_id = $1 and source_id = $2")
                .bind(self.tenant_id)
                .bind(source)
                .fetch_one(&mut **tx)
                .await?;

        let mut kept: Vec<Uuid> = Vec::new();
        for range in &ranges {
            let owner = existing.range(..=range.from).next_back().map(|(_, e)| e);
            let prior = owner.and_then(|e| e.done_seq).or(legacy).unwrap_or(i32::MIN);
            let done = range.to.min(prior.max(range.from - 1));
            let same = existing.get(&range.from);
            let promoted = same.and_then(|e| e.promoted_tier);
            let tier = if f.gate {
                (f.thresholds.tier(range.salience) as i16).max(promoted.unwrap_or(0))
            } else {
                Tier::Full as i16
            };
            let id: Uuid =
                match same {
                    Some(e) => {
                        sqlx::query(
                            "update episode set seq_to = $3, span = tstzrange($4, $5, '[]'), salience = $6, tier = $7,
                           done_seq = $8, project_id = $9
                         where tenant_id = $1 and episode_id = $2",
                        )
                        .bind(self.tenant_id)
                        .bind(e.episode_id)
                        .bind(range.to)
                        .bind(range.span.0)
                        .bind(range.span.1)
                        .bind(range.salience)
                        .bind(tier)
                        .bind(done)
                        .bind(project)
                        .execute(&mut **tx)
                        .await?;
                        e.episode_id
                    }
                    None => sqlx::query_scalar(
                        "insert into episode (tenant_id, source_id, project_id, span, salience, tier, seq_from, seq_to,
                                              boundary, done_seq)
                         values ($1, $2, $3, tstzrange($4, $5, '[]'), $6, $7, $8, $9, $10, $11) returning episode_id",
                    )
                    .bind(self.tenant_id)
                    .bind(source)
                    .bind(project)
                    .bind(range.span.0)
                    .bind(range.span.1)
                    .bind(range.salience)
                    .bind(tier)
                    .bind(range.from)
                    .bind(range.to)
                    .bind(range.reason.as_str())
                    .bind(done)
                    .fetch_one(&mut **tx)
                    .await?,
                };
            sqlx::query(
                "update evidence set episode_id = $3
                 where tenant_id = $1 and source_id = $2 and seq between $4 and $5 and episode_id is distinct from $3",
            )
            .bind(self.tenant_id)
            .bind(source)
            .bind(id)
            .bind(range.from)
            .bind(range.to)
            .execute(&mut **tx)
            .await?;
            kept.push(id);
        }
        // An episode whose start is no longer a boundary (the settings changed) has no turns left.
        sqlx::query(
            "delete from episode where tenant_id = $1 and source_id = $2 and level = 'episode' and seq_from >= $3
               and episode_id <> all($4)",
        )
        .bind(self.tenant_id)
        .bind(source)
        .bind(from)
        .bind(&kept)
        .execute(&mut **tx)
        .await?;

        if f.gate && f.spillover > 0.0 {
            self.spill(tx, source).await?;
        }
        Ok(())
    }

    /// Lifts the tier of episodes next to a salient one in the same conversation.
    async fn spill(&self, tx: &mut Transaction<'static, Postgres>, source: Uuid) -> Result<(), MemoryError> {
        let f = &self.formation;
        let all: Vec<(Uuid, f32, i16)> = sqlx::query_as(
            "select episode_id, coalesce(salience, 0), tier from episode
             where tenant_id = $1 and source_id = $2 and level = 'episode' order by seq_from",
        )
        .bind(self.tenant_id)
        .bind(source)
        .fetch_all(&mut **tx)
        .await?;
        let raw: Vec<f32> = all.iter().map(|(_, s, _)| *s).collect();
        for ((id, _, tier), lifted) in all.iter().zip(salience::spill(&raw, f.spillover)) {
            let lifted_tier = f.thresholds.tier(lifted) as i16;
            if lifted_tier > *tier {
                sqlx::query("update episode set tier = $3 where tenant_id = $1 and episode_id = $2")
                    .bind(self.tenant_id)
                    .bind(id)
                    .bind(lifted_tier)
                    .execute(&mut **tx)
                    .await?;
            }
        }
        Ok(())
    }

    /// Embeddings of the turns' first chunks in the active space, where stored.
    async fn turn_vectors(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        turns: &[&Row],
    ) -> Result<HashMap<Uuid, Vec<f32>>, MemoryError> {
        let ids: Vec<Uuid> = turns.iter().map(|r| r.evidence_id).collect();
        let rows: Vec<(Uuid, Vec<f32>)> = sqlx::query_as(
            "select m.evidence_id, m.v::real[] from evidence_embedding m
             join embedding_space s on s.tenant_id = m.tenant_id and s.space_id = m.space_id and s.state = 'active'
             where m.tenant_id = $1 and m.chunk = 0 and m.evidence_id = any($2)",
        )
        .bind(self.tenant_id)
        .bind(&ids)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// Scores each turn and stores the score with the features behind it.
    async fn score_turns(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        turns: &[&Row],
    ) -> Result<Vec<(f32, Vec<&'static str>)>, MemoryError> {
        let aliases: Vec<(Uuid, String)> = sqlx::query_as(
            "select e.entity_id, a.norm from entity_alias a join entity e using (tenant_id, entity_id)
             where a.tenant_id = $1 and e.type <> $2",
        )
        .bind(self.tenant_id)
        .bind(entity::SELF_TYPE)
        .fetch_all(&mut **tx)
        .await?;
        let aliases: Vec<(Uuid, String)> = aliases
            .into_iter()
            .map(|(id, alias)| (id, format!(" {} ", entity::words(&alias))))
            .collect();

        let mut out = Vec::with_capacity(turns.len());
        let (mut ids, mut values, mut names): (Vec<Uuid>, Vec<f32>, Vec<Vec<String>>) = (vec![], vec![], vec![]);
        for row in turns {
            let text = row.text.as_deref().unwrap_or_default();
            let signals = salience::signals(text);
            let haystack = format!(" {} ", entity::words(text));
            let subjects: Vec<Uuid> = aliases
                .iter()
                .filter(|(_, alias)| haystack.contains(alias.as_str()))
                .map(|(id, _)| *id)
                .collect();
            let cued = catalog::cued(text);
            let differs = if subjects.is_empty() || cued.is_empty() {
                false
            } else {
                self.differs(tx, &subjects, &cued, text).await?
            };
            let known = Known {
                user: row.user,
                literals: !detect_literals(text).is_empty(),
                predicate_cue: !cued.is_empty(),
                entity: !subjects.is_empty(),
                differs,
            };
            let score = salience::score(&signals, &known, &self.formation.weights);
            let features: Vec<&'static str> = [
                (signals.intent, "intent"),
                (signals.decision, "decision"),
                (signals.correction, "correction"),
                (signals.statement, "statement"),
                (signals.question_only, "question_only"),
                (signals.first_person, "first_person"),
                (signals.named, "named"),
                (signals.long, "long"),
                (known.user, "user"),
                (known.literals, "literals"),
                (known.predicate_cue, "predicate_cue"),
                (known.entity, "entity"),
                (known.differs, "differs"),
            ]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect();
            ids.push(row.evidence_id);
            values.push(score);
            names.push(features.iter().map(|s| s.to_string()).collect());
            out.push((score, features));
        }
        let features: Vec<String> = names.iter().map(|n| n.join(",")).collect();
        sqlx::query(
            "insert into turn_salience (tenant_id, evidence_id, score, features)
             select $1, t.id, t.score, coalesce(string_to_array(nullif(t.features, ''), ','), '{}')
             from unnest($2::uuid[], $3::real[], $4::text[]) as t(id, score, features)
             on conflict (tenant_id, evidence_id) do update set score = excluded.score, features = excluded.features",
        )
        .bind(self.tenant_id)
        .bind(&ids)
        .bind(&values)
        .bind(&features)
        .execute(&mut **tx)
        .await?;
        Ok(out)
    }

    /// True when Orbit holds a current belief about one of `subjects` under one of `predicates`
    /// whose value the text does not repeat: the turn may be changing it.
    async fn differs(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        subjects: &[Uuid],
        predicates: &[&'static str],
        text: &str,
    ) -> Result<bool, MemoryError> {
        let predicates: Vec<String> = predicates.iter().map(|p| p.to_string()).collect();
        let values: Vec<Option<String>> = sqlx::query_scalar(
            "select coalesce(o.canonical_name, l.exact) from belief b
             left join entity o on o.tenant_id = b.tenant_id and o.entity_id = b.object_entity_id
             left join literal l on l.tenant_id = b.tenant_id and l.literal_id = b.object_literal_id
             where b.tenant_id = $1 and b.subject_id = any($2) and b.predicate = any($3)
               and b.lifecycle = 'current' and upper_inf(b.believed)",
        )
        .bind(self.tenant_id)
        .bind(subjects)
        .bind(&predicates)
        .fetch_all(&mut **tx)
        .await?;
        let lower = text.to_lowercase();
        Ok(values
            .iter()
            .flatten()
            .any(|value| !lower.contains(&value.to_lowercase())))
    }

    /// Recalled turns are worth full processing: their episodes move to the `Full` tier.
    /// Returns how many episodes were promoted.
    pub async fn promote(&self, evidence: &[Uuid]) -> Result<u64, MemoryError> {
        if evidence.is_empty() {
            return Ok(0);
        }
        let mut tx = self.begin().await?;
        let n = sqlx::query(
            "update episode p set tier = 2, promoted_tier = 2, promoted_at = now()
             where p.tenant_id = $1 and p.level = 'episode' and p.tier < 2 and p.done_seq < p.seq_to
               and p.episode_id in (select e.episode_id from evidence e
                                     where e.tenant_id = $1 and e.evidence_id = any($2))",
        )
        .bind(self.tenant_id)
        .bind(evidence)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(n)
    }

    /// A project being worked on: its `Raw` episodes become `Light`, so they are extracted after
    /// everything salient.
    pub async fn promote_project(&self, project: Uuid) -> Result<u64, MemoryError> {
        let mut tx = self.begin().await?;
        let n = sqlx::query(
            "update episode p set tier = 1, promoted_tier = 1, promoted_at = now()
             where p.tenant_id = $1 and p.level = 'episode' and p.tier = 0 and p.done_seq < p.seq_to
               and p.source_id in (select s.source_id from source s where s.tenant_id = $1 and s.project_id = $2)",
        )
        .bind(self.tenant_id)
        .bind(project)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok(n)
    }
}
