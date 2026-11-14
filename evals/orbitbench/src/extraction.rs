//! Reproducible connected-AI extraction trials. The model sees only real queue tasks;
//! a separate manifest holds gold proposals. Orbit never calls a model or holds its key.

use crate::{Corpus, database, load, oracle};
use anyhow::{Context, bail, ensure};
use orbit_memory::{ClaimProposal, Memory};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct GoldTask {
    task_id: String,
    claims: Vec<ClaimProposal>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    tenant: Uuid,
    seed: u64,
    client: String,
    tasks: Vec<GoldTask>,
    #[serde(default)]
    sample: Option<Sample>,
}

#[derive(Serialize, Deserialize)]
struct Sample {
    sessions: usize,
    ids: HashMap<String, Uuid>,
}

#[derive(Serialize)]
struct RecallComparison {
    eligible_questions: usize,
    excluded_questions: usize,
    oracle: String,
    connected_ai: String,
}

/// File supplied by the connected AI. Every exported task needs an entry, even if empty.
#[derive(Serialize, Deserialize)]
pub struct Responses {
    pub extractor: String,
    pub notes: String,
    pub tasks: Vec<Response>,
}

#[derive(Serialize, Deserialize)]
pub struct Response {
    pub task_id: String,
    pub claims: Vec<ClaimProposal>,
}

#[derive(Default, Debug, Serialize)]
pub struct Counts {
    pub gold: usize,
    pub proposed: usize,
    pub correct: usize,
    pub accepted: usize,
    pub accepted_correct: usize,
    pub rejected: usize,
}

#[derive(Serialize)]
struct Report {
    seed: u64,
    extractor: String,
    notes: String,
    complete: bool,
    counts: Counts,
    precision: Option<f64>,
    recall: Option<f64>,
    accepted_precision: Option<f64>,
    accepted_recall: Option<f64>,
    tasks: Vec<serde_json::Value>,
    recall_comparison: Option<RecallComparison>,
}

/// Sample whole conversations, without exposing fact IDs or oracle labels to the extractor.
pub async fn prepare(url: &str, seed: u64, sessions: usize, out: &Path) -> anyhow::Result<()> {
    ensure!(sessions > 0, "sessions must be positive");
    database::options(url)?;
    ensure!(!out.exists(), "output directory already exists; choose a new directory");
    let corpus = sample_corpus(seed, sessions)?;
    std::fs::create_dir_all(out)?;
    let pool = database::fresh_database(url).await?;
    orbit_ledger::MIGRATOR.run(&pool).await?;
    let tenant = Uuid::now_v7();
    let ids = load::load(&orbit_ledger::Ledger::new(pool.clone(), tenant), &corpus).await?;
    let facts_by_id: HashMap<_, _> = corpus
        .sessions
        .iter()
        .flat_map(|s| &s.turns)
        .filter_map(|t| t.fact.map(|f| (format!("ev_{}", ids[&t.key].simple()), f)))
        .collect();
    let memory = trial_memory(pool, tenant);
    let client = "orbitbench-connected-ai";
    let mut tasks = Vec::new();
    let mut gold = Vec::new();
    while let Some(task) = memory.next_task(client).await? {
        let claims = task
            .turns
            .iter()
            .filter_map(|t| {
                facts_by_id
                    .get(&t.evidence_id)
                    .map(|f| oracle::propose(&corpus, &corpus.world.facts[*f], &t.evidence_id, &t.text))
            })
            .collect();
        gold.push(GoldTask {
            task_id: task.task_id.clone(),
            claims,
        });
        tasks.push(task);
    }
    std::fs::write(out.join("tasks.json"), serde_json::to_vec_pretty(&tasks)?)?;
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&Manifest {
            version: 1,
            tenant,
            seed,
            client: client.into(),
            tasks: gold,
            sample: Some(Sample { sessions, ids }),
        })?,
    )?;
    println!(
        "Exported {} tasks to {}. Give only tasks.json to the extractor; keep manifest.json private.",
        tasks.len(),
        out.display()
    );
    Ok(())
}

/// A trial measures extraction, not what Orbit chooses to send: every conversation is handed out
/// whole, with no salience gate and no topic cuts, in both arms.
fn trial_memory(pool: sqlx::PgPool, tenant: Uuid) -> Memory {
    Memory::new(pool, tenant).with_formation(
        orbit_memory::Formation {
            gate: false,
            ..Default::default()
        }
        .fixed_cuts(),
    )
}

fn sample_corpus(seed: u64, sessions: usize) -> anyhow::Result<Corpus> {
    let mut corpus = Corpus::generate(seed, 100_000);
    // Epistemic assumed-subject cases intentionally contain an ungrounded oracle association;
    // those are pipeline fixtures, not valid gold for a real extractor.
    corpus.sessions.retain(|s| !s.id.starts_with("epistemic-"));
    let mut rng = evalkit::Rng::new(seed).fork("extraction-sample");
    rng.shuffle(&mut corpus.sessions);
    ensure!(
        sessions <= corpus.sessions.len(),
        "requested more sessions than the corpus contains"
    );
    corpus.sessions.truncate(sessions);
    corpus.sessions.sort_by(|a, b| a.day.cmp(&b.day).then(a.id.cmp(&b.id)));
    Ok(corpus)
}

/// Compare on questions whose support and competing values are present in both arms.
async fn compare_recall(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    seed: u64,
    sample: &Sample,
) -> anyhow::Result<RecallComparison> {
    let mut corpus = sample_corpus(seed, sample.sessions)?;
    let total = corpus.questions.len();
    let facts = corpus.fact_turns();
    corpus
        .questions
        .retain(|q| q.support.iter().chain(&q.stale).all(|f| facts.contains_key(f)));

    let oracle_tenant = Uuid::now_v7();
    let ids = load::load(&orbit_ledger::Ledger::new(pool.clone(), oracle_tenant), &corpus).await?;
    let oracle_report = oracle::extract(&trial_memory(pool.clone(), oracle_tenant), &corpus, &ids).await?;
    ensure!(
        oracle_report.rejected.is_empty(),
        "oracle claims rejected: {:?}",
        oracle_report.rejected
    );

    for tenant in [tenant, oracle_tenant] {
        let index = orbit_index::RawIndexer::new(pool.clone(), tenant);
        while index.run_once(1_000).await? > 0 {}
    }
    let ai = orbit_recall::Recall::new(pool.clone(), tenant, None);
    let oracle = orbit_recall::Recall::new(pool.clone(), oracle_tenant, None);
    Ok(RecallComparison {
        eligible_questions: corpus.questions.len(),
        excluded_questions: total - corpus.questions.len(),
        oracle: crate::score::table(&crate::score::run(&oracle, &corpus, &ids).await?),
        connected_ai: crate::score::table(&crate::score::run(&ai, &corpus, &sample.ids).await?),
    })
}

fn validate(manifest: &Manifest, responses: &Responses) -> anyhow::Result<()> {
    ensure!(manifest.version == 1, "unsupported manifest version");
    ensure!(!responses.extractor.trim().is_empty(), "extractor identity is required");
    let expected: HashSet<_> = manifest.tasks.iter().map(|t| t.task_id.as_str()).collect();
    let mut seen = HashSet::new();
    for task in &responses.tasks {
        ensure!(
            expected.contains(task.task_id.as_str()),
            "unknown task {}",
            task.task_id
        );
        ensure!(seen.insert(task.task_id.as_str()), "duplicate task {}", task.task_id);
    }
    ensure!(
        seen == expected,
        "responses must include every exported task (use empty claims for no extraction)"
    );
    Ok(())
}

/// Compare canonical structure and evidence attribution. Quote text is checked independently
/// by production admission; exact spans can differ while still supporting the same claim.
fn same_claim(proposed: &ClaimProposal, gold: &ClaimProposal) -> bool {
    proposed.speaker == gold.speaker
        && proposed.act == gold.act
        && proposed.subject == gold.subject
        && proposed.predicate == gold.predicate
        && proposed.object == gold.object
        && proposed.negated == gold.negated
        && proposed.scope == gold.scope
        && gold
            .quotes
            .iter()
            .all(|g| proposed.quotes.iter().any(|p| p.evidence_id == g.evidence_id))
}

/// Match each gold claim at most once, so repeating a correct claim lowers precision.
fn matches(proposals: &[ClaimProposal], gold: &[ClaimProposal]) -> Vec<bool> {
    let mut used = vec![false; gold.len()];
    proposals
        .iter()
        .map(|p| {
            if let Some(i) = gold.iter().enumerate().position(|(i, g)| !used[i] && same_claim(p, g)) {
                used[i] = true;
                true
            } else {
                false
            }
        })
        .collect()
}

fn ratio(n: usize, d: usize) -> Option<f64> {
    (d > 0).then(|| n as f64 / d as f64)
}

/// Consume exported tasks once using the same queue submission path as the MCP tools.
/// Validate the complete response set and pending tasks before admitting any claims.
pub async fn evaluate(url: &str, manifest: &Path, responses: &Path, out: &Path) -> anyhow::Result<()> {
    let options = database::options(url)?;
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(manifest)?)?;
    let responses: Responses = serde_json::from_slice(&std::fs::read(responses)?)?;
    validate(&manifest, &responses)?;
    ensure!(!out.exists(), "report already exists; choose a new path");
    let pool = sqlx::PgPool::connect_with(options).await?;
    for task in &manifest.tasks {
        let id = Uuid::parse_str(task.task_id.strip_prefix("tk_").context("invalid task id")?)?;
        let exists: bool = sqlx::query_scalar(
            "select exists(select 1 from extraction_progress where tenant_id = $1 and task_id = $2)",
        )
        .bind(manifest.tenant)
        .bind(id)
        .fetch_one(&pool)
        .await?;
        if !exists {
            bail!(
                "task {} is missing or already consumed; prepare a new trial",
                task.task_id
            );
        }
    }
    let memory = trial_memory(pool.clone(), manifest.tenant);
    // Reserve a writable report before consuming tasks, then checkpoint every outcome.
    let mut output = std::fs::OpenOptions::new().write(true).create_new(true).open(out)?;
    let mut report = Report {
        seed: manifest.seed,
        extractor: responses.extractor.clone(),
        notes: responses.notes.clone(),
        complete: false,
        counts: Counts::default(),
        tasks: Vec::new(),
        recall_comparison: None,
        precision: None,
        recall: None,
        accepted_precision: None,
        accepted_recall: None,
    };
    save_report(&mut output, &report)?;
    for gold in &manifest.tasks {
        let response = responses
            .tasks
            .iter()
            .find(|t| t.task_id == gold.task_id)
            .expect("validated");
        let correct = matches(&response.claims, &gold.claims);
        let result = memory
            .complete_task(&gold.task_id, &manifest.client, &response.claims, &[])
            .await?;
        let accepted: Vec<_> = response
            .claims
            .iter()
            .zip(&result.outcomes)
            .filter(|(_, o)| o.status == "accepted")
            .map(|(p, _)| p.clone())
            .collect();
        let counts = &mut report.counts;
        counts.gold += gold.claims.len();
        counts.proposed += response.claims.len();
        counts.correct += correct.iter().filter(|m| **m).count();
        counts.accepted += result.accepted;
        counts.rejected += result.rejected;
        counts.accepted_correct += matches(&accepted, &gold.claims).iter().filter(|m| **m).count();
        report.precision = ratio(counts.correct, counts.proposed);
        report.recall = ratio(counts.correct, counts.gold);
        report.accepted_precision = ratio(counts.accepted_correct, counts.accepted);
        report.accepted_recall = ratio(counts.accepted_correct, counts.gold);
        report.tasks.push(serde_json::json!({"task_id": gold.task_id, "gold": gold.claims.len(), "matched": correct, "result": result}));
        save_report(&mut output, &report)?;
    }
    if let Some(sample) = &manifest.sample {
        let comparison = compare_recall(&pool, manifest.tenant, manifest.seed, sample).await?;
        println!(
            "Recall on {} shared questions ({} excluded)\n\nOracle\n{}\nConnected AI\n{}",
            comparison.eligible_questions, comparison.excluded_questions, comparison.oracle, comparison.connected_ai
        );
        report.recall_comparison = Some(comparison);
    }
    report.complete = true;
    save_report(&mut output, &report)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "counts": report.counts, "precision": report.precision, "recall": report.recall,
            "accepted_precision": report.accepted_precision, "accepted_recall": report.accepted_recall,
        }))?
    );
    Ok(())
}

fn save_report(file: &mut std::fs::File, report: &Report) -> anyhow::Result<()> {
    use std::io::{Seek, Write};
    let bytes = serde_json::to_vec_pretty(report)?;
    file.rewind()?;
    file.write_all(&bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim() -> ClaimProposal {
        serde_json::from_value(serde_json::json!({
            "speaker":"user", "act":"decide", "subject":{"name":"Heron","type":"project"},
            "predicate":"database", "object":{"entity":{"name":"SQLite","type":"technology"}},
            "negated":false,"scope":{},"quotes":[{"evidence_id":"ev_test","text":"Heron uses SQLite."}],
            "referenced":[]
        }))
        .unwrap()
    }

    #[test]
    fn strict_matching_detects_structure_and_source_errors_and_duplicates() {
        let gold = claim();
        assert_eq!(
            matches(&[gold.clone(), gold.clone()], std::slice::from_ref(&gold)),
            vec![true, false]
        );
        let mut wrong = gold.clone();
        wrong.act = orbit_memory::Act::Propose;
        assert!(!same_claim(&wrong, &gold));
        wrong = gold.clone();
        wrong.speaker = orbit_memory::Speaker::Assistant;
        assert!(!same_claim(&wrong, &gold));
        wrong = gold.clone();
        wrong.quotes[0].evidence_id = "ev_other".into();
        assert!(!same_claim(&wrong, &gold));
        wrong = gold.clone();
        wrong.scope.insert("environment".into(), "production".into());
        assert!(!same_claim(&wrong, &gold));
        assert_eq!(matches(&[], &[gold]), Vec::<bool>::new());
        assert_eq!(ratio(0, 0), None);
        assert_eq!(ratio(0, 1), Some(0.0));
    }

    #[test]
    fn missing_duplicate_and_unknown_tasks_are_rejected_before_submission() {
        let manifest = Manifest {
            version: 1,
            tenant: Uuid::nil(),
            seed: 1,
            client: "test".into(),
            sample: None,
            tasks: vec![GoldTask {
                task_id: "tk_one".into(),
                claims: vec![claim()],
            }],
        };
        let mut responses = Responses {
            extractor: "test".into(),
            notes: String::new(),
            tasks: vec![],
        };
        assert!(validate(&manifest, &responses).is_err());
        responses.tasks.push(Response {
            task_id: "tk_wrong".into(),
            claims: vec![],
        });
        assert!(validate(&manifest, &responses).is_err());
        responses.tasks[0].task_id = "tk_one".into();
        assert!(validate(&manifest, &responses).is_ok());
        responses.tasks.push(Response {
            task_id: "tk_one".into(),
            claims: vec![],
        });
        assert!(validate(&manifest, &responses).is_err());
    }
}
