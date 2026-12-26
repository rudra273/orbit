//! `orbitbench generate` writes a corpus; `orbitbench run` loads one into a fresh brain and scores
//! Orbit's recall on it.

use anyhow::Context;
use clap::{Parser, Subcommand, ValueEnum};
use orbit_embed::{Embedder, OpenRouter, Space, testing::WordHash};
use orbit_index::{DenseIndexer, RawIndexer};
use orbit_ledger::{Ledger, MIGRATOR};
use orbit_recall::Recall;
use orbitbench::{Corpus, load, score};

use std::{path::PathBuf, sync::Arc, time::Instant};
use uuid::Uuid;

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum Embed {
    /// No dense channel: lexical search only.
    None,
    /// The offline word-hash embedder: tests the plumbing, not meaning.
    WordHash,
    /// The configured hosted model (needs OPENROUTER_API_KEY).
    Openrouter,
}

#[derive(Clone, Copy, ValueEnum)]
enum Extract {
    /// No claims: raw recall only (the Phase 0 baseline).
    None,
    /// Gold claims from the world, through the extraction queue and verification.
    Oracle,
}

#[derive(Subcommand)]
enum Command {
    /// Offline paired graph recall benchmark with shared hubs and expired links.
    Associative,
    /// Write a corpus (world, conversations, questions) as JSON.
    Generate {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 100_000)]
        tokens: usize,
        #[arg(long)]
        out: PathBuf,
    },
    /// Generate a corpus, load it into a fresh database, and score recall.
    Run(RunArgs),
    /// Export real extraction tasks without gold answers for a connected AI.
    ExtractPrepare {
        #[arg(long, env = "ORBITBENCH_DATABASE_URL")]
        database_url: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 12)]
        sessions: usize,
        #[arg(long)]
        out: PathBuf,
    },
    /// Score Orbit's segmenter on an annotated dialogue set (SuperDialseg JSON, such as DialSeg711).
    SegmentEval {
        #[arg(long)]
        file: PathBuf,
        /// Override the word-overlap threshold below which the topic has shifted.
        #[arg(long)]
        lexical: Option<f32>,
        #[arg(long)]
        before: Option<usize>,
        #[arg(long)]
        after: Option<usize>,
        #[arg(long)]
        min_len: Option<usize>,
    },
    /// Submit saved AI proposals through the queue and compare with gold claims.
    ExtractEvaluate {
        #[arg(long, env = "ORBITBENCH_DATABASE_URL")]
        database_url: String,
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        responses: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(clap::Args)]
struct RunArgs {
    /// A database whose name starts with `orbitbench`; it is dropped and recreated.
    #[arg(long, env = "ORBITBENCH_DATABASE_URL")]
    database_url: String,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 100_000)]
    tokens: usize,
    #[arg(long, value_enum, default_value_t = Embed::None)]
    embed: Embed,
    #[arg(long, default_value = "qwen/qwen3-embedding-8b")]
    model: String,
    #[arg(long, default_value_t = 4096)]
    dims: usize,
    #[arg(long, default_value = "deepinfra,nebius", value_delimiter = ',')]
    providers: Vec<String>,
    #[arg(long, value_enum, default_value_t = Extract::None)]
    extract: Extract,
    /// Ablation: recall without spreading activation.
    #[arg(long)]
    no_spread: bool,
    /// How conversations become episodes and tiers.
    #[arg(long, value_enum, default_value_t = Forming::Default)]
    formation: Forming,
    /// Spillover between neighbouring episodes (0 is off).
    #[arg(long, default_value_t = 0.0)]
    spillover: f32,
}

#[derive(Clone, Copy, ValueEnum)]
enum Forming {
    /// Topic and time boundaries, with the salience gate.
    Default,
    /// Ablation: a cut every 24 turns, as before episodes; the gate stays.
    FixedCuts,
    /// Ablation: every episode is extracted (no gate).
    NoGate,
    /// Both ablations: what extraction did before segmentation and salience.
    Neither,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Args::parse().command {
        Command::Associative => {
            println!(
                "{}",
                serde_json::to_string_pretty(&orbitbench::associative::evaluate())?
            );
            Ok(())
        }
        Command::Generate { seed, tokens, out } => {
            let corpus = Corpus::generate(seed, tokens);
            std::fs::write(&out, serde_json::to_vec(&corpus)?)?;
            println!(
                "{} sessions, ~{} tokens, {} questions → {}",
                corpus.sessions.len(),
                corpus.tokens(),
                corpus.questions.len(),
                out.display()
            );
            Ok(())
        }
        Command::Run(args) => run(args).await,
        Command::SegmentEval {
            file,
            lexical,
            before,
            after,
            min_len,
        } => {
            let d = orbit_formation::segment::Params::default();
            let params = orbit_formation::segment::Params {
                lexical: lexical.unwrap_or(d.lexical),
                before: before.unwrap_or(d.before),
                after: after.unwrap_or(d.after),
                min_len: min_len.unwrap_or(d.min_len),
                ..d
            };
            let s = orbitbench::formation::score_dialogues(&std::fs::read(&file)?, &params)?;
            println!(
                "{} dialogues · {} gold boundaries, {} predicted · precision {:.3} · recall {:.3} · F1 {:.3} · Pk {:.3} · WindowDiff {:.3}",
                s.dialogues,
                s.gold_boundaries,
                s.predicted_boundaries,
                s.precision,
                s.recall,
                s.f1,
                s.pk,
                s.window_diff
            );
            Ok(())
        }
        Command::ExtractPrepare {
            database_url,
            seed,
            sessions,
            out,
        } => orbitbench::extraction::prepare(&database_url, seed, sessions, &out).await,
        Command::ExtractEvaluate {
            database_url,
            manifest,
            responses,
            out,
        } => orbitbench::extraction::evaluate(&database_url, &manifest, &responses, &out).await,
    }
}

async fn run(args: RunArgs) -> anyhow::Result<()> {
    let RunArgs {
        database_url,
        seed,
        tokens,
        embed,
        model,
        dims,
        providers,
        extract,
        no_spread,
        formation,
        spillover,
    } = args;
    let formation = {
        let f = orbit_memory::Formation {
            spillover,
            ..Default::default()
        };
        match formation {
            Forming::Default => f,
            Forming::FixedCuts => f.fixed_cuts(),
            Forming::NoGate => orbit_memory::Formation { gate: false, ..f },
            Forming::Neither => orbit_memory::Formation { gate: false, ..f }.fixed_cuts(),
        }
    };
    let model = model.as_str();
    let pool = orbitbench::database::fresh_database(&database_url).await?;
    MIGRATOR.run(&pool).await?;
    let tenant = Uuid::from_u128(0x0b_be_4c_00 + u128::from(seed));

    let corpus = Corpus::generate(seed, tokens);
    println!(
        "OrbitBench · seed {seed} · {} sessions · ~{} tokens · {} questions · embed {}",
        corpus.sessions.len(),
        corpus.tokens(),
        corpus.questions.len(),
        match embed {
            Embed::None => "none".to_string(),
            Embed::WordHash => "word-hash (offline)".to_string(),
            Embed::Openrouter => format!("{model}@{dims}"),
        }
    );

    let t = Instant::now();
    let ids = load::load(&Ledger::new(pool.clone(), tenant), &corpus).await?;
    let raw = RawIndexer::new(pool.clone(), tenant);
    while raw.run_once(1_000).await? > 0 {}
    println!("loaded and indexed lexically in {:.1}s", t.elapsed().as_secs_f64());

    let embedder: Option<Arc<dyn Embedder>> = match embed {
        Embed::None => None,
        Embed::WordHash => Some(Arc::new(WordHash)),
        Embed::Openrouter => {
            let key = std::env::var("OPENROUTER_API_KEY").context("OPENROUTER_API_KEY is not set")?;
            Some(Arc::new(OpenRouter::new(key, providers)?))
        }
    };
    if let Some(embedder) = &embedder {
        let space = match embed {
            Embed::WordHash => Space::hosted("test/word-hash", 1024),
            _ => Space::hosted(model, dims),
        };
        let t = Instant::now();
        let dense = DenseIndexer::new(pool.clone(), tenant, space, embedder.clone());
        dense.register().await?;
        let mut chunks = 0;
        loop {
            let n = dense.run_once(500).await?;
            if n == 0 {
                break;
            }
            chunks += n;
        }
        dense.run_once(500).await?;
        println!("embedded {chunks} chunks in {:.1}s", t.elapsed().as_secs_f64());
    }

    let memory = orbit_memory::Memory::new(pool.clone(), tenant).with_formation(formation);
    let t = Instant::now();
    memory.segment_pending().await?;
    let formed = orbitbench::formation::report(&pool, tenant, &corpus, &ids).await?;
    println!("segmented in {:.1}s\n{}", t.elapsed().as_secs_f64(), formed.table());
    for text in &formed.missed {
        println!("  fact left raw: {text}");
    }

    if let Extract::Oracle = extract {
        let t = Instant::now();
        let report = orbitbench::oracle::extract(&memory, &corpus, &ids).await?;
        println!(
            "oracle extraction: {} tasks, {} claims proposed, {} accepted, {} rejected in {:.1}s",
            report.tasks,
            report.proposed,
            report.accepted,
            report.rejected.len(),
            t.elapsed().as_secs_f64()
        );
        for reason in report.rejected.iter().take(5) {
            println!("  rejected: {reason}");
        }
        let t = Instant::now();
        let report = orbitbench::oracle::consolidate(&memory, &corpus).await?;
        println!(
            "oracle consolidation: {} tasks, {} patterns, {} coincidences, {} rejected in {:.1}s",
            report.tasks,
            report.patterns,
            report.coincidences,
            report.rejected.len(),
            t.elapsed().as_secs_f64()
        );
        for reason in report.rejected.iter().take(5) {
            println!("  rejected: {reason}");
        }
    }

    let recall = Recall::new(pool.clone(), tenant, embedder);
    let recall = if no_spread { recall.without_spreading() } else { recall };
    let by_suite = score::run(&recall, &corpus, &ids).await?;
    println!("\n{}", score::table(&by_suite));
    if let Extract::Oracle = extract {
        let briefs = score::project_briefs(&orbit_memory::Memory::new(pool.clone(), tenant), &corpus).await?;
        let coverage: Vec<f64> = briefs.iter().map(|b| b.0).collect();
        let stale: Vec<f64> = briefs.iter().map(|b| b.1).collect();
        println!(
            "Project briefs ({} projects): coverage of current facts {}, replaced values shown {}",
            briefs.len(),
            evalkit::stats::fmt_ci(&coverage),
            evalkit::stats::fmt_ci(&stale)
        );
    }
    Ok(())
}
