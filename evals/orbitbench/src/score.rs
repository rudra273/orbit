//! Scoring Orbit's recall against the computed answers.
//!
//! Phase 0 has no reader model, so answerable suites are scored on retrieval, with programmatic
//! ground truth only:
//! - **hit@5**: a turn that states a support fact is among the first five hits;
//! - **all@10**: every support fact is in the first ten (what multi-hop needs);
//! - **MRR** of the first support turn;
//! - **stale-first**: a turn stating a replaced value ranks above the current one — the
//!   retrieval form of the stale rate.
//!
//! Exact questions go to `orbit_exact` and pass only on byte equality with the answer.
//! Unanswerable suites (lure, ratification) count how often recall still reports `grounded`:
//! the retrieval form of the false-memory rate. Latency is measured per call, end to end in-process.
//!
//! From Phase 1, recall also returns beliefs, so two answer-level scores are computed without a
//! reader: **answer** — the top belief's value equals the computed answer (byte-exact for exact
//! questions) — and **stale answer** — it equals a replaced value instead. For unanswerable
//! questions, **abstained** is a status other than `grounded`.

use crate::{
    Corpus,
    questions::{Answer, Question, Suite},
};
use orbit_recall::{ExactRequest, Recall, SearchRequest, Verdict};
use std::{
    collections::{BTreeMap, HashMap},
    time::Instant,
};
use uuid::Uuid;

/// One question's outcome.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub hit5: f64,
    pub all10: f64,
    pub rr: f64,
    pub stale_first: Option<f64>,
    pub exact: Option<f64>,
    pub grounded: f64,
    pub not_found: f64,
    pub millis: f64,
    pub answer: Option<f64>,
    pub stale_answer: Option<f64>,
    pub abstained: Option<f64>,
}

fn parse_evidence(id: &str) -> Option<Uuid> {
    id.strip_prefix("ev_").and_then(|s| Uuid::parse_str(s).ok())
}

/// Runs every question and returns outcomes grouped by suite.
pub async fn run(
    recall: &Recall,
    corpus: &Corpus,
    ids: &HashMap<String, Uuid>,
) -> anyhow::Result<BTreeMap<Suite, Vec<Outcome>>> {
    let fact_turn = corpus.fact_turns();
    let fact_of: HashMap<Uuid, usize> = fact_turn
        .iter()
        .filter_map(|(fact, key)| ids.get(key).map(|id| (*id, *fact)))
        .collect();
    let mut by_suite: BTreeMap<Suite, Vec<Outcome>> = BTreeMap::new();
    for q in &corpus.questions {
        let outcome = if q.suite == Suite::Exact {
            exact(recall, q).await?
        } else {
            search(recall, corpus, q, &fact_of).await?
        };
        by_suite.entry(q.suite).or_default().push(outcome);
    }
    Ok(by_suite)
}

async fn search(
    recall: &Recall,
    corpus: &Corpus,
    q: &Question,
    fact_of: &HashMap<Uuid, usize>,
) -> anyhow::Result<Outcome> {
    let start = Instant::now();
    let result = recall
        .search(&SearchRequest {
            query: q.text.clone(),
            limit: 10,
            include_tool_activity: false,
            as_of: None,
        })
        .await?;
    let millis = start.elapsed().as_secs_f64() * 1e3;
    let facts: Vec<Option<usize>> = result
        .hits
        .iter()
        .map(|h| parse_evidence(&h.evidence_id).and_then(|id| fact_of.get(&id).copied()))
        .collect();
    let first = |set: &[usize]| facts.iter().position(|f| f.is_some_and(|f| set.contains(&f)));
    let support = first(&q.support);
    let stale_first = (!q.stale.is_empty() && q.suite.answerable()).then(|| match (first(&q.stale), support) {
        (Some(s), Some(c)) => f64::from(s < c),
        (Some(_), None) => 1.0,
        _ => 0.0,
    });
    let top = result.beliefs.first().map(|b| b.value.to_lowercase());
    let gold = match &q.answer {
        Answer::Value(v) | Answer::Exact(v) => Some(v.to_lowercase()),
        Answer::Abstain => None,
    };
    let stale_values: Vec<String> = q
        .stale
        .iter()
        .map(|f| corpus.world.facts[*f].value.to_lowercase())
        .collect();
    Ok(Outcome {
        answer: gold.as_ref().map(|g| f64::from(top.as_ref() == Some(g))),
        stale_answer: (!q.stale.is_empty() && q.suite.answerable())
            .then(|| f64::from(top.as_ref().is_some_and(|t| stale_values.contains(t)))),
        abstained: (!q.suite.answerable()).then(|| f64::from(result.status != Verdict::Grounded)),
        hit5: f64::from(support.is_some_and(|r| r < 5)),
        all10: f64::from(!q.support.is_empty() && q.support.iter().all(|f| facts.contains(&Some(*f)))),
        rr: support.map_or(0.0, |r| 1.0 / (r as f64 + 1.0)),
        stale_first,
        exact: None,
        grounded: f64::from(result.status == Verdict::Grounded),
        not_found: f64::from(result.status == Verdict::NotFound),
        millis,
    })
}

async fn exact(recall: &Recall, q: &Question) -> anyhow::Result<Outcome> {
    let Answer::Exact(gold) = &q.answer else {
        anyhow::bail!("exact question without an exact answer")
    };
    let start = Instant::now();
    let result = recall
        .exact(&ExactRequest {
            what: q.text.clone(),
            kind: None,
            role: None,
            limit: 5,
        })
        .await?;
    let millis = start.elapsed().as_secs_f64() * 1e3;
    let top = result.matches.first().map(|m| m.exact.as_str());
    Ok(Outcome {
        answer: Some(f64::from(top == Some(gold.as_str()))),
        exact: Some(f64::from(top == Some(gold.as_str()))),
        hit5: f64::from(result.matches.iter().any(|m| m.exact == *gold)),
        grounded: f64::from(result.status == Verdict::Grounded),
        not_found: f64::from(result.status == Verdict::NotFound),
        millis,
        ..Default::default()
    })
}

/// A Markdown table: one row per suite.
pub fn table(by_suite: &BTreeMap<Suite, Vec<Outcome>>) -> String {
    use evalkit::stats::{fmt_ci, percentile};
    let col = |os: &[Outcome], f: &dyn Fn(&Outcome) -> Option<f64>| -> Vec<f64> { os.iter().filter_map(f).collect() };
    let mut out = String::from(
        "| suite | n | answer | stale answer | abstained | hit@5 | all@10 | MRR | stale-first | grounded | p50 ms | p95 ms |\n|---|---:|---|---|---|---|---|---:|---|---:|---:|---:|\n",
    );
    for (suite, os) in by_suite {
        let answerable = suite.answerable();
        let cell = |v: Vec<f64>| if v.is_empty() { "–".to_string() } else { fmt_ci(&v) };
        let mean = |v: Vec<f64>| {
            if v.is_empty() {
                "–".to_string()
            } else {
                format!("{:.3}", v.iter().sum::<f64>() / v.len() as f64)
            }
        };
        let ms = col(os, &|o| Some(o.millis));
        let exact = *suite == Suite::Exact;
        out += &format!(
            "| {suite:?} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {:.0} | {:.0} |\n",
            os.len(),
            cell(col(os, &|o| o.answer)),
            cell(col(os, &|o| o.stale_answer)),
            cell(col(os, &|o| o.abstained)),
            if answerable {
                cell(col(os, &|o| Some(o.hit5)))
            } else {
                "–".into()
            },
            if answerable && !exact {
                cell(col(os, &|o| Some(o.all10)))
            } else {
                "–".into()
            },
            if answerable && !exact {
                mean(col(os, &|o| Some(o.rr)))
            } else {
                "–".into()
            },
            cell(col(os, &|o| o.stale_first)),
            mean(col(os, &|o| Some(o.grounded))),
            percentile(&ms, 50.0),
            percentile(&ms, 95.0),
        );
    }
    out
}
