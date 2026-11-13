# Handoff prompt: continuing Orbit

Paste everything below the line into the next AI session, opened in this repository.

---

You are continuing work on **Orbit**, in this repository. Orbit is a persistent memory that belongs to one person and is shared by every AI they use (Claude Code, Codex, ChatGPT, local models) over MCP. It is one brain per deployment, running in its owner's own cloud. The memory comes first: connectivity, UI and autonomy come after it.

## Read first
1. `README.md` — status, layout, how to run, the MCP tools.
2. `docs/README.md` — the design index. Mechanisms marked *Hypothesis* are unproven.
3. `docs/validation/17-roadmap-risks.md` — phases, exit criteria, and dated **Progress** notes listing what is built and what is not.
4. `evals/orbitbench/README.md` — the benchmark and the latest numbers.

## The owner's working rules (follow exactly)
- **Code:** modular, standard architecture, small doc comments, a standard high-level folder structure — no loose scripts.
- **No workarounds:** research or test when unsure, and ask the owner about design choices that are theirs to make.
- **Phases:** finish them in order; don't start a later phase while an earlier one has open items unless the owner says so.
- **Model and keys:** Orbit holds **no server-side LLM key**. Extraction and consolidation are done by the **connected AI** through MCP tools, and Orbit verifies every answer mechanically. MCP sampling is deprecated in the 2026-07-28 spec.
- **Spending:** ask before any run expected to cost more than **$1** (embeddings go through OpenRouter, and the key is in `.env`).
- **LongMemEval:** deferred by the owner.
- **The owner's brain:** database `orbit` stays **empty**, with no backfill of their history unless they ask. Benchmarks use databases named `orbitbench*`, which the runner drops and recreates.
- **Secrets:** never print or paste `.env` values.
- **Git:** never commit unless asked; the owner commits.
- **When done:** report plainly what is verified and what isn't.

## Architecture in one paragraph
**Storage.** PostgreSQL 18 with pgvector (Docker image `pgvector/pgvector:pg18-trixie`, which matches the volume's glibc) is the system of record. It holds:
- an append-only evidence ledger with a hash chain;
- raw indexes: full-text, literals, and embeddings (Qwen3-Embedding-8B, 4096-d halfvec plus a 1-bit copy, two-stage scan);
- claims anchored to exact byte spans;
- bitemporal belief versions, revised by Scope-Before-Supersede replay.

**Recall.** A slot channel over beliefs with a grounding gate (`grounded` only when a belief answers), lexical and dense search over evidence, and Typed Spreading Activation over a graph projected into memory (`crates/orbit-graph`).

**Statements.** Orbit writes every statement from handles, so a model never types an exact value.

## Crates
- `orbit-core`: ids, labels, scope, anchors, hash chain.
- `orbit-ledger`: admission, secret redaction, append, `verify`.
- `orbit-import`: Claude Code and Codex transcripts.
- `orbit-index`: raw and dense indexers.
- `orbit-embed`: spaces, the OpenRouter client with a provider race, the query cache.
- `orbit-formation`: literal detection, handle templates, anchor verification.
- `orbit-revision`: pure revision.
- `orbit-memory`:
  - claims and beliefs: intake, revise, query;
  - the extraction queue;
  - remember and correct;
  - projects and the brief;
  - checkpoints and intentions;
  - consolidation, the echo guard, the weaver.
- `orbit-graph`: graph projection and spreading.
- `orbit-recall`: search, slot channel, exact, related.
- `orbit-server`: axum REST, plus rmcp MCP at `/mcp`.
- `orbit-cli`: the `orbit` binary (import, hook, project bind, export agents-md, import agents-md).
- `evals/`: `evalkit`, `orbitbench`, `invariants`, `embed-bench`.

Migrations live in `migrations/` (0001–0011).

## MCP tools now
- **Read:** `orbit_context` (returns a budgeted `woven` block), `orbit_recall`, `orbit_exact`, `orbit_timeline`.
- **Write:** `orbit_remember`, `orbit_correct`, `orbit_project`, `orbit_checkpoint`, `orbit_intend`, `orbit_intention_close`.
- **Learning:** `orbit_extract_next` / `_submit`, `orbit_consolidate_next` / `_submit`.

## How to run and check
```bash
make db                      # start PostgreSQL
make check                   # fmt, clippy -D warnings, unit tests (CI's checks minus the database)
set -a && . ./.env && set +a && cargo test --workspace -- --ignored   # database tests
ORBITBENCH_DATABASE_URL=postgres://orbit:orbit-dev-only@127.0.0.1:54329/orbitbench_1m \
  cargo run --release -p orbitbench -- run --tokens 1000000 --embed none --extract oracle   # benchmark, free
make db-down
```
All of the above passed at handoff (2026-11-13).

## Where things stand
- **Phase 0 (floor and yardstick):** built, with invariants INV-1 to INV-3 and the OrbitBench baselines. Still the owner's: the dogfood question set and daily use.
- **Phase 1 (claims and beliefs):** built. Not yet:
  - OAuth and grants;
  - the minimal UI;
  - segmentation and salience;
  - an Epistemic suite;
  - measuring real AI extraction quality.
- **Phase 2 (association, consolidation, projects):** built:
  - spreading, and its ablation;
  - rationale (`chose_because`, `rejected_option`);
  - project bindings, brief, `AGENTS.md` export and import;
  - checkpoints and intentions;
  - consolidation by the connected AI (associate and entity passes);
  - the echo guard, for assistants;
  - the weaver in `orbit_context`;
  - the secret-canary and poisoning security suites.
- **Results:** with oracle extraction at 1M tokens, every suite answers at 1.00, with abstention 1.00 on unanswerable questions. Without spreading, Evolution drops to 0.00. These measure the memory layers given correct claims, **not** real extraction or freely phrased questions.

## Next candidates (the owner picks; ask if unclear)
1. **Abstraction pass (N3):** summaries and induced procedures or traits, done by the connected AI as tasks like consolidation. Thresholds are in `docs/architecture/07-consolidation.md` §9–10.
2. **Associative suite** in OrbitBench: measure spreading's cross-project job.
3. **Weaver in `orbit_recall`,** and an end-to-end `orbit_context` test through the server.
4. **Echo guard for users** merely repeating served content.
5. **Injection suite** (needs a reference agent), and grants with a grant-leak suite.
6. **Measure real extraction:** run a connected AI over a sample OrbitBench corpus through the tools, and compare against oracle extraction.
7. **Question understanding:** predicates are matched by cue words; free-form questions will miss. Consider matching predicate descriptions by embedding.

## Known limits to keep in mind
- **Query latency:** query embedding through OpenRouter takes about 1.1–2 s (it was measured from India); repeats are cached. The slot path alone is under 160 ms.
- **Subject naming:** the subject must be named somewhere in the task's turns for a claim to count as explicit.
- **Graph rebuilds:** the graph is rebuilt whenever a change token moves; incremental updates come later.
