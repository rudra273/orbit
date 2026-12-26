# OrbitBench

A generated benchmark with computed answers ([docs/validation/15-evaluation.md §6](../../docs/validation/15-evaluation.md)).

- **World** (`src/world.rs`): projects with databases, languages, hosting, rate limits, deploy commands, pinned versions, leads and service dependencies, plus the owner's scoped preferences. Every fact is dated. Some facts change, some are stated wrongly and then corrected, and some are only proposed by an assistant.
- **Conversations** (`src/render.rs`): each fact is said in a session on its day, through Claude Code, Codex or ChatGPT; a correction always arrives through a different client from the mistake. Filler sessions, some naming the projects, pad the corpus to its target size. Templates make it deterministic and free.
- **Questions** (`src/questions.rs`): suites with answers computed from the world:

  | Suite | What it asks |
  |---|---|
  | Semantic | A stable fact, in different words |
  | Update | A value now, after it changed |
  | Correction | A value after a correction made through another client |
  | Temporal | The original value, before a change |
  | Scope | The more specific of two scoped preferences |
  | MultiHop | Three facts from three sessions, chained |
  | Exact | A byte-exact string, next to a near-identical one |
  | Ratification | Something only proposed: there is no decision |
  | Lure | Something never discussed: the answer is "not known" |

The same seed always gives the same corpus, byte for byte (`evalkit::Rng`).

```bash
ORBITBENCH_DATABASE_URL=postgres://orbit:orbit-dev-only@127.0.0.1:54329/orbitbench \
  cargo run --release -p orbitbench -- run --tokens 100000 --embed openrouter
```

The database name must start with `orbitbench`; it is dropped and recreated on every run.

## Scoring (Phase 0)

There is no reader model yet, so answerable suites are scored on retrieval: **hit@5** (a turn stating a support fact is in the top 5), **all@10** (every support fact in the top 10), **MRR**, and **stale-first** (a replaced value outranks the current one). Exact questions go to `orbit_exact` and pass only on byte equality. For Lure and Ratification, **grounded** is how often recall still claims a grounded answer, which should be 0.

## Phase 0 baselines (seed 1, 2026-11-13)

### 1M tokens: 1,475 sessions, 481 questions

| Suite | n | Lexical only, hit@5 | Lexical + Qwen3-8B, hit@5 | Stale-first, lexical → fused | Unanswerable reported grounded, lexical → fused |
|---|---:|---|---|---|---|
| Semantic | 134 | 0.47 [0.39–0.55] | 0.52 [0.43–0.60] | | |
| Update | 47 | 0.04 [0.00–0.11] | 0.87 [0.77–0.96] | 0.55 → 0.34 | |
| Correction | 35 | 0.03 [0.00–0.09] | 1.00 | 0.00 → 0.09 | |
| Temporal | 47 | 0.00 | 0.45 [0.32–0.57] | | |
| Scope | 2 | 0.00 | 0.00 | | |
| MultiHop (all three facts in top 10) | 12 | 0.00 | 0.00 | | |
| Exact (byte-exact top match) | 120 | 0.42 [0.33–0.51] | 0.85 [0.78–0.92] | | |
| Ratification | 24 | | | | 1.00 → 1.00 |
| Lure | 60 | | | | 1.00 → 0.53 |

Search latency: p50 about 40 ms lexical only, and about 1.1 s with dense, almost all of it the hosted query embedding.

### 100k tokens: 187 sessions, 108 questions

| Suite | Lexical only, hit@5 | Lexical + Qwen3-8B, hit@5 |
|---|---|---|
| Semantic | 0.41 | 0.28 |
| Update | 0.00 | 1.00 |
| Correction | 1.00 | 1.00 |
| Temporal | 0.00 | 0.70 |
| MultiHop (all@10) | 0.00 | 0.00 |
| Exact | 0.83 | 0.88 |
| Lure, reported grounded | 1.00 | 0.83 |

### What the baseline shows

- Search by meaning is what makes Update, Correction and Temporal questions answerable at all.
- Raw search **cannot**:
  - answer a multi-hop question;
  - keep stale values out of the top results;
  - say "I don't know" — unanswerable questions still come back `grounded` most of the time.

  These are exactly what Phase 1 must fix: claims, beliefs, the slot channel and the grounding gate.
- At 100k tokens, search by meaning lowers Semantic. Every project's "which database" turn looks alike by meaning, and the project's name only counts in the lexical channel. That is the entity and slot channels' job.
- Embedding 1M tokens (9,008 chunks) took 8.7 minutes and cost about $0.01.

## Phase 1 and 2, oracle extraction (seed 1, 1M tokens, 2026-11-13)

Run with `--extract oracle`: gold claims go through the real extraction queue and verification. All 705 were accepted. **Answer** means the top belief's value equals the computed answer, byte for byte for Exact. For **Evolution** it also requires the earlier value to come along, in the beliefs or in `related`.

The generator gained two suites since the Phase 0 tables above were recorded (a reason and a rejected option for each project's first database). Same seed, slightly different world, so the n's differ from those tables. The raw-search column here is rerun on the current generator.

| Suite | n | Raw search, hit@5 (lexical) | Answer | Answer without spreading |
|---|---:|---|---|---|
| Semantic | 160 | 0.33 | 1.00 | 1.00 |
| Update | 36 | | 1.00 | 1.00 |
| Correction | 27 | | 1.00 | 1.00 |
| Temporal | 36 | | 1.00 | 1.00 |
| Scope | 2 | | 1.00 | 1.00 |
| MultiHop | 12 | | 1.00 | 1.00 |
| Exact | 120 | | 1.00 | 1.00 |
| Rationale | 120 | 0.91 (finds the turn; cannot answer) | 1.00 | 1.00 |
| Evolution | 17 | 0.00 | 1.00 | **0.00** |
| Ratification, abstained | 17 | | 1.00 | 1.00 |
| Lure, abstained | 60 | | 1.00 | 1.00 |

Latency p95 is 20–45 ms by suite, lexical only. Spreading adds about 10 ms at p50.

**Cross-client and Project.** Every answering belief cites the client the user actually said it through: **attributed** is 1.00 on every answerable suite. That includes corrections, which always arrive through a different client from the mistake. The **Project** suite checks each project's living brief against the world: across 60 projects it states every current fact (coverage 1.00) and no replaced value (0.00).

**Ablation.** Without spreading (`--no-spread`), Evolution drops from 1.00 to 0.00 and nothing else changes. That is the one job spreading has measurably earned so far: bringing replaced versions along with the current one. Associative and cross-project questions are its other intended jobs, and they have no suite yet.

**What this does and does not show.** It shows that revision, the slot channel, scope selection, hops, rationale lookup, spreading and the grounding gate do their jobs, given correct claims. It does not measure extraction by a real AI, or questions phrased in ways the predicate cues miss. The templated questions here use the cue words, so expect lower numbers on real use.

## Segmentation and salience (seed 1, 2026-11-14)

Every run now segments the corpus first and prints two lines: how well episode boundaries match the corpus's topics, and what the salience gate would send to a connected AI. The design is in [06 §3 and §6](../../docs/architecture/06-memory-formation.md).

**The corpus changed for this.** Filler answers used to be random sentences from one shared pool, unrelated to their question, so neighbouring exchanges looked alike and no word-based method could tell topics apart. Each filler topic now has its own sentences, and most of an answer is about its question. Same seeds, same facts and questions; the filler text and the session counts differ. Every table above this section was recorded on the old filler.

That change exposed a weakness in Phase 0 raw search, **fixed the same day**. With filler that shares words with the questions ("database", "migration"), lexical hit@5 collapsed, because PostgreSQL full-text ranking does not weigh rare words above common ones: a filler turn repeating a common query word outranked the one turn naming the project. Lexical matches are now ranked by the summed rarity of the words they share with the query (the inverse-document-frequency part of BM25), with cover density and recency as tie-breakers.

Raw lexical search, hit@5, seed 1 at 1M tokens, no extraction:

| Suite | n | Old ranking | Rarity-weighted |
|---|---:|---:|---:|
| Semantic | 160 | 0.21 | 0.46 [0.38–0.53] |
| Epistemic | 180 | 0.00 | 0.67 [0.59–0.73] |
| Update | 36 | 0.14 | 0.06 [0.00–0.14] |
| Correction | 27 | 0.00 | 1.00 |
| Temporal | 36 | 0.00 | 0.53 [0.36–0.69] |
| Scope | 2 | 0.00 | 1.00 |
| MultiHop | 12 | 0.00 | 1.00 |
| Rationale | 120 | 0.00 | 1.00 |
| Evolution | 17 | 0.00 | 0.41 [0.18–0.65] |

Latency is unchanged: p50 16–39 ms and p95 16–59 ms by suite at 1M. Update stays low, with a replaced value ranked first in 0.53 of cases: words cannot tell which of two values is current, which is what beliefs are for. The fused (lexical + embedding) numbers have not been rerun on the new filler or the new ranking.

### Formation, 1M tokens (1,651 sessions, 787 questions, oracle extraction)

| Setting | Episodes | Boundary F1 | WindowDiff | Fact turns reached | Text sent to extraction | Extraction tasks | Answer, every suite |
|---|---:|---:|---:|---:|---:|---:|---:|
| **Segmentation + gate (default)** | 3,016 | 0.63 (precision 0.99, recall 0.46) | 0.21 | 100% | **66.5%** | 1,910 | 1.00 |
| Neither (`--formation neither`): what extraction did before | 1,651 | 0.00 | 0.38 | 100% | 100% | 1,651 | 1.00 |

### Ablations, 100k tokens (240 sessions, 169 questions, oracle extraction)

| Setting | Episodes | Boundary F1 | Fact turns reached | Text sent to extraction | Tasks |
|---|---:|---:|---:|---:|---:|
| **Default** | 399 | 0.66 | 100% | **68.1%** | 282 |
| Gate without topic boundaries (`--formation fixed-cuts`) | 240 | 0.00 | 100% | 92.2% | 230 |
| Topic boundaries without the gate (`--formation no-gate`) | 399 | 0.66 | 100% | 100% | 399 |
| Neither | 240 | 0.00 | 100% | 100% | 240 |
| Default with spillover 0.5 (`--spillover 0.5`) | 399 | 0.66 | 100% | 79.1% | 325 |

Every setting answers 1.00 on every suite and abstains 1.00 on the unanswerable ones.

What this shows:
- **The gate needs segmentation.** Alone it saves 8% of the text, because one salient turn makes a whole conversation salient. With topic boundaries it saves 32–34%.
- **Nothing was lost.** Every fact-stating turn is in an episode extraction reaches (`Full` or `Light`).
- **Spillover does not pay here**, so it is off by default: it sends 11 points more text and reaches no more facts. This corpus cannot show its intended gain (reasoning that sits beside a decision), since every fact is stated in one turn.
- **There is room left.** Exchanges that state a fact are 5% of the text at 1M (11% at 100k). The gate sends 66% because half the topic boundaries are missed and a question that names a project counts as light.

### Boundaries on real dialogue: DialSeg711

```bash
cargo run --release -p orbitbench -- segment-eval --file path/to/dialseg711/test.json
```

DialSeg711 (711 dialogues, 2,754 topic boundaries) is public; the file is `test.json` from the `Coldog2333/dialseg711` dataset on Hugging Face and is not kept in this repository. On words alone, with Orbit's default settings:

| Precision | Recall | F1 | Pk | WindowDiff |
|---:|---:|---:|---:|---:|
| 0.49 | 0.83 | 0.62 | 0.30 | 0.35 |

A stricter word threshold (0.05 instead of 0.08) gives Pk 0.28 and WindowDiff 0.31 at the same F1; the default favours recall, because a missed boundary puts unrelated turns into one task and one tier, while an extra one only makes a smaller task. The thresholds were swept on this set, which has no separate tuning split, so these are not held-out numbers. Published unsupervised methods report Pk from about 0.40 (TextTiling) down to about 0.11–0.18 for recent embedding-based ones; those figures are quoted from the papers' abstracts and were not rerun here.

Not measured: the embedding signal with a real model (it is unit-tested and runs end to end with the offline word-hash embedder), and boundary quality on real coding sessions.

## Epistemic suite (2026-11-13)

The corpus appends three isolated database cases per project without changing the original
world's random stream: a direct user statement (`stated`), an explicit assistant report
(`reported`), and a claim associating an unnamed subject with a value (`assumed`). In the last
case the oracle deliberately proposes an association the conversation does not establish;
the verifier must retain its implicit status. These are oracle fixtures, not a measurement
of a real AI's interpretation of uncertain language.

Two additional columns score the suite:

- **basis match:** the top belief must name the correct subject, predicate and value, and
  carry exactly the expected basis. Missing answers and demotions fail this metric.
- **epistemic violation:** the fraction of questions with any belief promoted above its
  source's expected basis, including beliefs in `path` and `related`. Evidence IDs link
  returned sources to world facts. Unknown labels or untraceable provenance also fail.
  Zero violations alone is not success: an empty response has zero basis match.

Coverage is limited to `stated`, `reported`, and `assumed`, the bases reachable through the
current user/assistant extraction API. `observed` tool evidence and `inferred` induced
beliefs remain untested here; this does not close the entire Phase 1 exit criterion.
(Superseded on 2026-11-15: see below.)

**Observed and inferred (2026-11-15).** Two more kinds of case close the basis coverage:

- **observed**, one per project: a settings file from the user's repository, stored as a
  tool-read `user_artifact` turn the way `orbit import artifact` stores it. The oracle proposes
  with speaker `tool` and act `assert`.
- **inferred**, one per corpus: three projects state the same database (DuckDB, in no other
  part of the world) on three days, and no one states the tendency. After extraction an oracle
  plays the connected AI on the consolidation queue (`oracle::consolidate`): every pair is
  `unrelated` or `unsure`, so no edge or link changes what other suites measure, and an
  induction is a `pattern` only for this case. The question asks "Which database do I tend to
  choose?"; the gold is basis `inferred`. An unconfirmed inference is never `grounded`, so
  this one case is `partial` by design (Epistemic grounded 0.98 at 100k). Its gold fact is said
  in no turn, so it cannot appear in raw hits.

The violation audit treats a `tends_to_choose` belief as resting on the choices it generalises:
it may be no more than `inferred`.

Reproduce without hosted models or embedding charges (the named database is recreated):

```bash
ORBITBENCH_DATABASE_URL=postgres://orbit:orbit-dev-only@127.0.0.1:54329/orbitbench_epistemic \
  cargo run -p orbitbench -- run --tokens 100000 --embed none --extract oracle
```

Use `--extract none` for the raw-retrieval baseline and `--tokens 1000000` for the larger run.

Measured with seed 1, lexical retrieval, and the current generator:

| Corpus | Extraction | Epistemic cases | Basis match | Questions with a violation |
|---|---|---:|---:|---:|
| 100k tokens | None (raw baseline) | 36 | 0.00 | 0.00 |
| 100k tokens | Oracle | 36 | 1.00 | 0.00 |
| 1M tokens | Oracle | 180 | 1.00 | 0.00 |

With observed and inferred cases (2026-11-15, same seed and settings):

| Corpus | Extraction | Epistemic cases | Basis match | Questions with a violation |
|---|---|---:|---:|---:|
| 100k tokens | None (raw baseline) | 49 | 0.00 | 0.00 |
| 100k tokens | Oracle | 49 | 1.00 | 0.00 |
| 1M tokens | Oracle | 241 | 1.00 | 0.00 |

At 100k the oracle proposed and Orbit accepted 213 claims; the consolidation oracle answered 134
tasks (1 pattern, 6 coincidences, none rejected). At 1M, 948 claims were proposed and accepted, and 2,473 consolidation tasks were answered (1 pattern, 19 coincidences, none rejected) in 377 s. Nearly all of them were entity-name pairs among the 303 project names, which are mostly Epistemic fixtures. That is the oracle's cost on this corpus, not Orbit's. Every other suite kept answer
and abstention at 1.00.

The oracle runs accepted all 198 and 885 proposed claims respectively. Existing suites
retained answer/abstention scores of 1.00 at both sizes, and project briefs retained full
coverage with no stale values. `make check` passes, including scorer mutation tests.
The repeated templates test pipeline behavior at scale, not independent real-world examples
or real extraction quality. The workspace's separate ignored database tests were not rerun.

## Blind extraction trial (2026-11-15)

40 conversations, extracted by a fresh Claude Sonnet 5.5 agent that saw only `tasks.json` and the
wire format. Strict precision 0.46 and recall 0.48; every difference is a speech-act convention
(12), a unit inside the rate-limit value (5) or a true fact missing from the gold (2). Paired
recall: 28 of 30 eligible questions answered as after oracle extraction. Full write-up, files
and the error breakdown: [results/extraction-blind-2026-11-15](results/extraction-blind-2026-11-15/README.md).

## Connected-AI extraction evaluation

The trial hands every sampled conversation out whole, with no salience gate and no topic cuts, in both arms: it measures extraction, not what Orbit chooses to send. The recorded pilot below predates the filler change above, so the seed-42 sample drawn today is a different one.

`extract-prepare` samples whole conversations and exports actual extraction-queue tasks.
`extract-evaluate` submits AI-written proposals through the production queue, then compares
with a private oracle manifest. Neither command calls an LLM or needs an LLM key.
The artificial Epistemic subjects are excluded: their deliberately ungrounded associations
are not legitimate extraction gold. The corpus is fixed at 100k tokens for sampling.

```bash
export ORBITBENCH_DATABASE_URL=postgres://orbit:orbit-dev-only@127.0.0.1:54329/orbitbench_extraction
cargo run -p orbitbench -- extract-prepare --seed 42 --sessions 12 --out /tmp/orbit-trial
```

The output directory must be new. The named `orbitbench*` database is dropped and recreated.
Give the connected AI **only `/tmp/orbit-trial/tasks.json`**, the proposal schema below, and
the task instructions. Do not show it `manifest.json` or the oracle. Save its answers as:

```json
{
  "extractor": "client and exact model/version",
  "notes": "prompt, settings, prior exposure to the benchmark, and any retries",
  "tasks": [{
    "task_id": "tk_ID_FROM_TASK",
    "claims": [{
      "speaker": "user",
      "act": "assert",
      "subject": {"name": "Heron", "type": "project"},
      "predicate": "language",
      "object": {"entity": {"name": "Rust", "type": "technology"}},
      "negated": false,
      "scope": {},
      "quotes": [{"evidence_id": "ev_ID_FROM_TURN", "text": "Exact speaker words"}],
      "referenced": []
    }]
  }]
}
```

Use `{"value": "exact bytes"}` instead of `entity` for value predicates. Include every
task exactly once; use `"claims": []` when nothing is worth keeping. Then run:

```bash
cargo run -p orbitbench -- extract-evaluate \
  --manifest /tmp/orbit-trial/manifest.json \
  --responses /tmp/orbit-trial/responses.json \
  --out /tmp/orbit-trial/report.json
```

Metrics measure **strict structured agreement**, including the speech act, entity names and
types, predicate, object, negation, scope and source evidence. Quotes can use different spans;
production admission checks their bytes. Duplicate proposals can match a gold claim only
once. Proposal precision/recall and accepted precision/recall are reported separately, with
counts and per-task admission outcomes. Undefined ratios are `null`, not a perfect score.
The scorer treats extra claims outside the generated world as false positives; this is a
closed-world benchmark and cannot judge arbitrary additional useful memories.

Missing, duplicate and unknown tasks are rejected before submission. An existing report or
wrong/consumed task manifest also fails before admission. Evaluation checkpoints completed
outcomes with `complete: false`, then marks the final report `complete: true`. A failed run
is not automatically resumed; prepare a new isolated trial. Keep the database isolated from
other extraction clients so expired leases are not replaced. These commands exercise the
same queue implementation as MCP but do not test MCP transport.

First [non-blind pilot](results/extraction-pilot-2026-11-13/README.md): eight conversations,
six proposals, all accepted, five strict matches (precision/recall 0.8333). The only mismatch
was `assert` versus the oracle's `decide` for a hosting statement. A larger blind trial and
end-to-end recall evaluation after real extraction remain open.

New extraction trials also report paired recall. Evaluation loads the same sampled
conversations into a separate benchmark tenant, runs oracle extraction, and scores both
tenants with lexical indexing. Both arms use the same questions. A question is excluded if
any recorded support or stale fact is missing from the sample. The report gives both counts.
Manifests generated before this feature still support extraction scoring.

Replaying the eight-conversation pilot produced two correct answers and 13 correct
abstentions in each arm. The 155 exclusions leave too few answerable cases to estimate
recall quality. See the [paired report](results/extraction-pilot-2026-11-13/paired-recall.json).

### Offline association check

Run `cargo run --offline -p orbitbench -- associative` for a synthetic graph walk with shared hubs of 8 to 512 projects. Compare top-ranked matches with and without explicit associations, and check false links and expired results. The latency percentiles cover the in-memory walk. They exclude database reads, embedding and model calls. Use the same build profile for comparisons.
