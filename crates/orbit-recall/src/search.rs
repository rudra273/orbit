//! Recall: beliefs from the slot channel ([`crate::slot`]), and raw evidence from a dense
//! (meaning) channel and a lexical (words) channel, fused.
//!
//! **The grounding gate.** `grounded` means a stored belief answers the question, with the
//! quotes it rests on. Raw conversation alone is never `grounded`: without a reader it is
//! related material, so it is `partial`, together with the gaps that say what is missing.
//!
//! Fusion is reciprocal-rank (k = 60) with the lexical channel at 0.1 of the dense weight: on the
//! owner's history, equal weights lowered accuracy and 0.1 matched or beat dense alone
//! (evals/embed-bench). The lower weight applies only where both channels could see the evidence:
//! text that is never embedded (labelled `sensitive`, very short, tool activity) is ranked by the
//! lexical channel alone at full weight, or it would sink below every match by meaning. Without
//! an embedder or an active embedding space, or when the provider fails, search is lexical only
//! and says so in `channels`.

use crate::{Recall, RecallError, Verdict, text::clip};
use chrono::{DateTime, Utc};
use orbit_embed::{Role, Space};
use pgvector::HalfVector;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

const MAX_LIMIT: i64 = 50;
const MAX_HIT_BYTES: usize = 1_500;
/// Candidates each channel contributes to fusion.
const CANDIDATES: i64 = 50;
/// Chunks read from the dense channel; several may belong to one piece of evidence.
const DENSE_CHUNKS: i64 = 200;
/// Chunks the 1-bit scan passes on to be re-ranked with full vectors.
const BINARY_CANDIDATES: i64 = 1_000;
const RRF_K: f64 = 60.0;
/// Rows counted when judging how rare a word is; a word in more turns than this is common.
const RARITY_CAP: i64 = 200_000;
/// Connected items returned beside the matches.
const RELATED: usize = 5;
const LEXICAL_WEIGHT: f64 = 0.1;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct SearchRequest {
    /// What to look for, in plain words. A self-contained question works best: name the project
    /// or topic instead of "it" or "that".
    pub query: String,
    /// How many results, at most 50.
    #[serde(default = "default_limit")]
    pub limit: i64,
    /// Also search tool calls and tool output, which are excluded by default (lexical only).
    #[serde(default)]
    pub include_tool_activity: bool,
    /// Answer as things stood at this time (RFC 3339), instead of now.
    #[serde(default)]
    pub as_of: Option<DateTime<Utc>>,
}

fn default_limit() -> i64 {
    8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// Stored beliefs, by subject and predicate.
    Slot,
    /// Close in meaning (embeddings).
    Dense,
    /// Shares words with the query (full-text search).
    Lexical,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Hit {
    pub evidence_id: String,
    /// The recorded words, cut to a readable length when long (see `truncated`). For a match by
    /// meaning, the passage that matched.
    pub text: String,
    pub truncated: bool,
    /// user | assistant | tool | system
    pub author: String,
    pub at: DateTime<Utc>,
    /// The client it came through, such as claude-desktop.
    pub via: Option<String>,
    pub conversation: Option<String>,
    pub integrity: String,
    /// Which channels found it.
    pub matched_by: Vec<Channel>,
    pub score: f32,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SearchResult {
    /// `grounded`: a stored belief answers the question (see `beliefs`). `conflicting`: stored
    /// beliefs disagree and the owner has not settled it. `partial`: only related conversation
    /// was found, something was discussed but not decided, or the only answer is an unconfirmed
    /// `inferred` belief (see `gaps`, `undecided`).
    /// `not_found`: nothing at all. Never present a `partial` result as settled.
    pub status: Verdict,
    /// The channels that ran.
    pub channels: Vec<Channel>,
    /// Beliefs that answer the question, best first, each with the exact words it rests on.
    pub beliefs: Vec<orbit_memory::BeliefItem>,
    /// For a question that chains facts: the beliefs linking what was named to the answer.
    pub path: Vec<orbit_memory::BeliefItem>,
    /// Suggestions that were discussed but never agreed to.
    pub undecided: Vec<crate::slot::Undecided>,
    /// What the question asks about that Orbit holds nothing for.
    pub gaps: Vec<String>,
    /// Raw conversation turns related to the question.
    pub hits: Vec<Hit>,
    /// What is connected to the matches in the memory graph: earlier versions, the turns around
    /// a decision, beliefs about the same things. Context, not answers.
    pub related: Vec<Related>,
    /// The intent the graph walk used: fact, episode, evolution, rationale, associative or project.
    pub intent: orbit_graph::Intent,
    /// A compact evidence preview. Full records above remain authoritative.
    pub woven: String,
    pub omitted: usize,
}

/// Something connected to the matches, found by spreading activation.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Related {
    pub activation: f32,
    pub belief: Option<orbit_memory::BeliefItem>,
    pub turn: Option<Hit>,
}

/// A candidate from the dense channel: the best-matching chunk of one piece of evidence.
struct DenseHit {
    start: usize,
    end: usize,
}

/// What the dense channel returned, and from which space.
struct DenseRun {
    hits: Vec<(Uuid, DenseHit)>,
    space_id: String,
}

/// Rank only records already visible to this caller. Keep provenance at every resolution.
fn preview(slot: &crate::slot::SlotAnswer, hits: &[Hit], budget: usize) -> orbit_memory::weave::Woven {
    use orbit_memory::weave::{Piece, weave};
    let mut pieces = vec![];
    for b in slot.beliefs.iter().chain(&slot.path).take(50) {
        let tag = format!("[{} · {} · {} · {}]", b.id, b.basis, b.standing, b.lifecycle);
        let statement = format!("{tag} {}", b.text);
        let source = b
            .sources
            .first()
            .map(|s| format!(" · {} · {}", s.evidence_id, s.quote))
            .unwrap_or_default();
        pieces.push(Piece {
            id: b.id.clone(),
            facets: vec![b.subject.clone(), b.predicate.clone()],
            importance: 1.,
            stable: true,
            renderings: [
                format!("{tag} {}", clip(&b.text, 200).0),
                statement.clone(),
                statement + &source,
            ],
        });
    }
    for (i, h) in hits.iter().enumerate() {
        let tag = format!("[raw · {} · {} · {}]", h.author, h.at.date_naive(), h.evidence_id);
        pieces.push(Piece {
            id: h.evidence_id.clone(),
            facets: vec![h.conversation.clone().unwrap_or_else(|| h.evidence_id.clone())],
            importance: 0.55 / (i + 1) as f32,
            stable: false,
            renderings: [120, 400, 1500].map(|n| format!("{tag} {}", clip(&h.text, n).0)),
        });
    }
    weave(&pieces, budget)
}

impl Recall {
    /// Ranked search: by meaning when an embedding space is active, and by words, fused.
    pub async fn search(&self, request: &SearchRequest) -> Result<SearchResult, RecallError> {
        let limit = request.limit.clamp(1, MAX_LIMIT) as usize;
        let (lexical, dense) = tokio::try_join!(self.lexical(request), self.dense(&request.query))?;
        let embedded = match &dense {
            Some(run) => self.embedded(&run.space_id, &lexical).await?,
            None => Default::default(),
        };
        let dense = dense.map(|run| run.hits);

        let mut channels = Vec::new();
        let mut fused: HashMap<Uuid, f64> = HashMap::new();
        if let Some(dense) = &dense {
            channels.push(Channel::Dense);
            for (rank, (id, _)) in dense.iter().enumerate() {
                *fused.entry(*id).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
            }
        }
        channels.push(Channel::Lexical);
        for (rank, id) in lexical.iter().enumerate() {
            let weight = if embedded.contains(id) { LEXICAL_WEIGHT } else { 1.0 };
            *fused.entry(*id).or_default() += weight / (RRF_K + rank as f64 + 1.0);
        }
        let mut ranked: Vec<(Uuid, f64)> = fused.into_iter().collect();
        // On a tie, a hit that shares the query's words (grounded) goes first.
        ranked.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then(lexical.contains(&b.0).cmp(&lexical.contains(&a.0)))
                .then(a.0.cmp(&b.0))
        });
        ranked.truncate(limit);

        let dense_hits: HashMap<Uuid, DenseHit> = dense.unwrap_or_default().into_iter().collect();
        let hits = self.hits(&ranked, &lexical, &dense_hits).await?;

        let slot = crate::slot::answer(&self.memory, &request.query, request.as_of).await?;
        if slot.understood {
            channels.insert(0, Channel::Slot);
        }
        let mut slot = slot;
        let status = if !slot.beliefs.is_empty() {
            if slot.beliefs.iter().any(|b| b.standing == "disputed") {
                Verdict::Conflicting
            } else if slot.beliefs.iter().any(|b| b.servable()) {
                Verdict::Grounded
            } else {
                // Only Orbit's own inferences answer: shown, labelled, never settled.
                slot.gaps
                    .push("Orbit inferred this from the user's repeated choices; the user has not confirmed it".into());
                Verdict::Partial
            }
        } else if hits.is_empty() && slot.undecided.is_empty() {
            Verdict::NotFound
        } else {
            Verdict::Partial
        };
        let served: Vec<String> = slot.beliefs.iter().chain(&slot.path).map(|b| b.id.clone()).collect();
        self.memory.disclosed(&served).await?;
        // Raw turns answered where no belief could: their episodes have earned extraction.
        if status == Verdict::Partial {
            let recalled: Vec<Uuid> = hits
                .iter()
                .filter_map(|h| h.evidence_id.strip_prefix("ev_").and_then(|s| Uuid::parse_str(s).ok()))
                .collect();
            self.memory.promote(&recalled).await?;
        }
        let intent = orbit_graph::intent_in(&request.query);
        let related = self
            .related(&request.query, &slot, &hits, intent, request.as_of)
            .await?;
        let preview = preview(&slot, &hits, 1200);
        Ok(SearchResult {
            woven: preview.text,
            omitted: preview.omitted,
            status,
            channels,
            beliefs: slot.beliefs,
            path: slot.path,
            undecided: slot.undecided,
            gaps: slot.gaps,
            hits,
            related,
            intent,
        })
    }

    /// Spreads from the beliefs, turns and entities that matched, and returns the best connected
    /// nodes that were not already returned.
    async fn related(
        &self,
        query: &str,
        slot: &crate::slot::SlotAnswer,
        hits: &[Hit],
        intent: orbit_graph::Intent,
        as_of: Option<DateTime<Utc>>,
    ) -> Result<Vec<Related>, RecallError> {
        if !self.spreading {
            return Ok(Vec::new());
        }
        let graph = self.graph.get(self.memory.access()).await?;
        let parse = |prefix: &str, id: &str| id.strip_prefix(prefix).and_then(|s| Uuid::parse_str(s).ok());
        let mut seeds: Vec<(u32, f32)> = Vec::new();
        let mut returned: std::collections::HashSet<Uuid> = std::collections::HashSet::new();
        for b in slot.beliefs.iter().chain(&slot.path) {
            if let Some(id) = parse("bl_", &b.id) {
                returned.insert(id);
                seeds.extend(graph.get(id).map(|n| (n, 1.0)));
            }
        }
        for (rank, h) in hits.iter().enumerate() {
            if let Some(id) = parse("ev_", &h.evidence_id) {
                returned.insert(id);
                seeds.extend(graph.get(id).map(|n| (n, 0.5 / (rank as f32 + 1.0))));
            }
        }
        for m in self.memory.mentioned(query).await? {
            seeds.extend(graph.get(m.entity_id).map(|n| (n, 0.5)));
        }
        let activation = orbit_graph::spread(&graph, &seeds, intent, as_of.unwrap_or_else(Utc::now));
        let mut ranked: Vec<(u32, f32)> = activation
            .into_iter()
            .filter(|(n, _)| {
                let node = &graph.nodes[*n as usize];
                node.kind != orbit_graph::NodeKind::Entity && !returned.contains(&node.id)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.truncate(RELATED);

        let mut out = Vec::new();
        let beliefs: Vec<Uuid> = ranked
            .iter()
            .filter(|(n, _)| graph.nodes[*n as usize].kind == orbit_graph::NodeKind::Belief)
            .map(|(n, _)| graph.nodes[*n as usize].id)
            .collect();
        let items = self.memory.beliefs_by_id(&beliefs).await?;
        let turns: Vec<(Uuid, f64)> = ranked
            .iter()
            .filter(|(n, _)| graph.nodes[*n as usize].kind == orbit_graph::NodeKind::Evidence)
            .map(|(n, a)| (graph.nodes[*n as usize].id, f64::from(*a)))
            .collect();
        let turn_hits = self.hits(&turns, &[], &HashMap::new()).await?;
        for (n, a) in &ranked {
            let id = graph.nodes[*n as usize].id;
            let belief = items.iter().find(|b| parse("bl_", &b.id) == Some(id)).cloned();
            let turn = turn_hits
                .iter()
                .find(|h| parse("ev_", &h.evidence_id) == Some(id))
                .cloned();
            if belief.is_some() || turn.is_some() {
                out.push(Related {
                    activation: *a,
                    belief,
                    turn,
                });
            }
        }
        Ok(out)
    }

    /// Evidence ids ranked by full-text match. Any query word may match; rarer and denser matches rank higher.
    async fn lexical(&self, request: &SearchRequest) -> Result<Vec<Uuid>, RecallError> {
        let mut tx = self.begin().await?;
        // A turn matches when it has any of the query's words. Matches are ranked by the summed
        // rarity of the words they share with the query (the inverse-document-frequency part of
        // BM25), so the one turn naming a project outranks many turns repeating a common word;
        // cover density, then recency, break ties. Counts stop at `RARITY_CAP`: beyond it a word
        // is simply common. The word weights are materialised: computed once, not per match.
        let ids = sqlx::query_scalar(
            "with q as (select nullif(replace(plainto_tsquery('english', $2)::text, '&', '|'), '')::tsquery as q),
                  n as materialized (select count(*)::float8 as n from
                          (select 1 from evidence_search where tenant_id = $1 limit $5) s),
                  w as materialized (select t.q, ln(1 + (n.n - d.df + 0.5) / (d.df + 0.5)) as rarity
                        from n, unnest(tsvector_to_array(to_tsvector('english', $2))) as l(lexeme),
                             lateral (select quote_literal(l.lexeme)::tsquery as q) t,
                             lateral (select count(*)::float8 as df from
                                        (select 1 from evidence_search s
                                          where s.tenant_id = $1 and s.tsv @@ t.q limit $5) c) d)
             select e.evidence_id
             from q, evidence_search x
             join evidence e using (tenant_id, evidence_id),
             lateral (select coalesce(sum(w.rarity), 0) as score from w where x.tsv @@ w.q) r
             where x.tenant_id = $1 and q.q is not null and x.tsv @@ q.q and e.erased_at is null and e.content is not null
               and ($4 or (e.author_role in ('user', 'assistant') and coalesce(e.author_ref, '') not like 'tool_use:%'
                           and coalesce(e.author_ref, '') <> 'command_execution'))
             order by r.score desc, ts_rank_cd(x.tsv, q.q) desc, e.occurred_at desc
             limit $3",
        )
        .bind(self.tenant_id)
        .bind(&request.query)
        .bind(CANDIDATES)
        .bind(request.include_tool_activity)
        .bind(RARITY_CAP)
        .fetch_all(&mut *tx)
        .await?;
        Ok(ids)
    }

    /// Which of `ids` the dense channel can see in a space.
    async fn embedded(&self, space_id: &str, ids: &[Uuid]) -> Result<std::collections::HashSet<Uuid>, RecallError> {
        let mut tx = self.begin().await?;
        let rows: Vec<Uuid> = sqlx::query_scalar(
            "select distinct evidence_id from evidence_embedding
             where tenant_id = $1 and space_id = $2 and evidence_id = any($3)",
        )
        .bind(self.tenant_id)
        .bind(space_id)
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// Evidence ranked by meaning, each with its best chunk, and the space searched; `None` when
    /// the channel cannot run.
    async fn dense(&self, query: &str) -> Result<Option<DenseRun>, RecallError> {
        let Some(embedder) = &self.embedder else {
            return Ok(None);
        };
        let Some(space) = self.active_space().await? else {
            return Ok(None);
        };
        let vector = match embedder.embed(&space, Role::Query, &[query.to_string()]).await {
            Ok(mut v) if v.len() == 1 && v[0].len() == space.dims => v.remove(0),
            Err(orbit_embed::EmbedError::Disabled) => return Ok(None),
            Ok(_) => {
                tracing::warn!(space = %space.id, "embedder returned the wrong shape; searching by words only");
                return Ok(None);
            }
            Err(error) => {
                tracing::warn!(%error, "query embedding failed; searching by words only");
                return Ok(None);
            }
        };

        let mut tx = self.begin().await?;
        // Every chunk is compared by its 1-bit copy; the nearest are re-ranked with the full vectors
        // (see migrations/0005_dense.sql for the measurements). No ANN index at this scale.
        let rows: Vec<(Uuid, i32, i32)> = sqlx::query_as(
            "with q as (select $3::halfvec as v),
             near as (
               select x.evidence_id, x.byte_start, x.byte_end, x.v
               from q, evidence_embedding x
               where x.tenant_id = $1 and x.space_id = $2
               order by x.bits <~> binary_quantize(q.v)
               limit $5)
             select near.evidence_id, near.byte_start, near.byte_end
             from q, near join evidence e on e.tenant_id = $1 and e.evidence_id = near.evidence_id
             where e.erased_at is null and e.content is not null
             order by near.v <=> q.v
             limit $4",
        )
        .bind(self.tenant_id)
        .bind(&space.id)
        .bind(HalfVector::from_f32_slice(&vector))
        .bind(DENSE_CHUNKS)
        .bind(BINARY_CANDIDATES)
        .fetch_all(&mut *tx)
        .await?;

        let mut seen = std::collections::HashSet::new();
        let ranked = rows
            .into_iter()
            .filter(|(id, ..)| seen.insert(*id))
            .take(CANDIDATES as usize)
            .map(|(id, start, end)| {
                (
                    id,
                    DenseHit {
                        start: start as usize,
                        end: end as usize,
                    },
                )
            })
            .collect();
        Ok(Some(DenseRun {
            hits: ranked,
            space_id: space.id,
        }))
    }

    async fn active_space(&self) -> Result<Option<Space>, RecallError> {
        let mut tx = self.begin().await?;
        let row: Option<(String, String, i32, String, String, bool)> = sqlx::query_as(
            "select space_id, model, dims, query_prefix, doc_prefix, hosted from embedding_space
             where tenant_id = $1 and state = 'active'",
        )
        .bind(self.tenant_id)
        .fetch_optional(&mut *tx)
        .await?;
        Ok(row.map(|(id, model, dims, query_prefix, doc_prefix, hosted)| Space {
            id,
            model,
            dims: dims as usize,
            query_prefix,
            doc_prefix,
            hosted,
        }))
    }

    async fn hits(
        &self,
        ranked: &[(Uuid, f64)],
        lexical: &[Uuid],
        dense: &HashMap<Uuid, DenseHit>,
    ) -> Result<Vec<Hit>, RecallError> {
        let ids: Vec<Uuid> = ranked.iter().map(|(id, _)| *id).collect();
        let mut tx = self.begin().await?;
        type Row = (
            Uuid,
            Vec<u8>,
            String,
            DateTime<Utc>,
            Option<String>,
            Option<String>,
            String,
        );
        let rows: Vec<Row> = sqlx::query_as(
            "select e.evidence_id, e.content, e.author_role, e.occurred_at, s.app, s.title, e.integrity::text
             from evidence e join source s using (tenant_id, source_id)
             where e.tenant_id = $1 and e.evidence_id = any($2) and e.content is not null",
        )
        .bind(self.tenant_id)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
        let mut rows: HashMap<Uuid, Row> = rows.into_iter().map(|r| (r.0, r)).collect();

        Ok(ranked
            .iter()
            .filter_map(|(id, score)| {
                let (_, content, author, at, via, conversation, integrity) = rows.remove(id)?;
                let text = String::from_utf8_lossy(&content);
                let passage = dense.get(id).and_then(|d| text.get(d.start..d.end)).unwrap_or(&text);
                let (text, truncated) = clip(passage, MAX_HIT_BYTES);
                let mut matched_by = Vec::new();
                if dense.contains_key(id) {
                    matched_by.push(Channel::Dense);
                }
                if lexical.contains(id) {
                    matched_by.push(Channel::Lexical);
                }
                Some(Hit {
                    evidence_id: format!("ev_{}", id.simple()),
                    text,
                    truncated: truncated || passage.len() < content.len(),
                    author,
                    at,
                    via,
                    conversation,
                    integrity,
                    matched_by,
                    score: *score as f32,
                })
            })
            .collect())
    }
}
