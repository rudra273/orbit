# OrbitBench

A generated benchmark with computed answers ([docs/validation/15-evaluation.md §6](../../docs/validation/15-evaluation.md)).

- **World** (`src/world.rs`): projects with databases, languages, hosting, rate limits, deploy commands, pinned versions, leads and service dependencies, plus the owner's scoped preferences. Every fact is dated. Some facts change, some are stated wrongly and then corrected, and some are only proposed by an assistant.
- **Conversations** (`src/render.rs`): each fact is said in a session on its day, through Claude Code, Codex or ChatGPT; a correction always arrives through a different client from the mistake. Filler sessions, some naming the projects, pad the corpus to its target size. Templates make it deterministic and free.
- **Questions** (`src/questions.rs`): nine suites with answers computed from the world:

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

## Phase 1, oracle extraction (seed 1, 1M tokens, 2026-11-13)

Run with `--extract oracle`: gold claims go through the real extraction queue and verification. All 613 were accepted. **Answer** means the top belief's value equals the computed answer, byte for byte for Exact.

| Suite | n | Phase 0 best (hit@5, fused) | Phase 1 answer | Stale answer | Abstained |
|---|---:|---|---|---|---|
| Semantic | 134 | 0.52 | 1.00 | | |
| Update | 47 | 0.87 | 1.00 | 0.00 | |
| Correction | 35 | 1.00 | 1.00 | 0.00 | |
| Temporal | 47 | 0.45 | 1.00 | | |
| Scope | 2 | 0.00 | 1.00 | 0.00 | |
| MultiHop | 12 | 0.00 (all three) | 1.00 | | |
| Exact | 120 | 0.85 | 1.00 | | |
| Ratification | 24 | 0.00 abstained | | | 1.00 |
| Lure | 60 | 0.47 abstained | | | 1.00 |

Slot-path latency p95 is 12–120 ms by suite, lexical only and without the hosted embedding.

**What this does and does not show.** It shows that revision, the slot channel, scope selection, hops and the grounding gate do their job, given correct claims. It does not measure extraction by a real AI, or questions phrased in ways the predicate cues miss. The templated questions here use the cue words, so expect lower numbers on real use. Measuring both is the next evaluation step.
