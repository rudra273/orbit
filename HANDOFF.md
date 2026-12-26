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
- `orbit-core`: ids, labels, scope, anchors, hash chain; `Access` (a request's view: owner or a grant's mask) and, with the `db` feature, transactions that apply it.
- `orbit-auth`: OAuth 2.1 and grants — scopes, grants, profiles, client registration, opaque tokens, PKCE, `AuthStore`, `Principal`.
- `orbit-ledger`: admission, secret redaction, append, `verify`.
- `orbit-import`: Claude Code and Codex transcripts.
- `orbit-index`: raw and dense indexers.
- `orbit-embed`: spaces, the OpenRouter client with a provider race, the query cache.
- `orbit-formation`: literal detection, handle templates, anchor verification.
- `orbit-revision`: pure revision.
- `orbit-memory`:
  - `api`: the tool-shaped compositions (context, timeline, project) REST and MCP share;
  - `compartment`: which project a write lands in, checked against the writer's grant;
  - claims and beliefs: intake, revise, query;
  - the extraction queue;
  - remember and correct;
  - projects and the brief;
  - checkpoints and intentions;
  - consolidation, the echo guard, the weaver;
  - induction: `inferred` tendencies from repeated choices (`induce`).
- `orbit-graph`: graph projection and spreading.
- `orbit-recall`: search, slot channel, exact, related.
- `orbit-server` (library and binary): axum REST for the owner, rmcp MCP at `/mcp` for clients under grants, the OAuth endpoints and consent page.
- `orbit-cli`: the `orbit` binary (import, hook, project bind, export agents-md, import agents-md, import artifact, grant create/list/revoke).
- `evals/`: `evalkit`, `orbitbench`, `invariants`, `embed-bench`.

Migrations live in `migrations/` (0001–0014; 0012 is grants: the `orbit_client` role, the mask policies, and the OAuth tables; 0013 is episodes and salience; 0014 is inferred claims and their supports).

## MCP tools now
Every MCP call runs under the caller's grant (OAuth access token or static token); the owner key is for REST only. See `docs/architecture/10-interop-mcp-apis.md` §6.1 and `11-security-privacy.md` §4.4.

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
- **Phase 1 (claims and beliefs):** built, including OAuth and grants v1, the minimal UI (`/ui`)
  and a blind extraction trial (2026-11-15). Whether Phase 1 is closed is the owner's call; see
  the last continuation for what the trial shows and what remains open.
- **Phase 2 (association, consolidation, projects):** built:
  - spreading, and its ablation;
  - rationale (`chose_because`, `rejected_option`);
  - project bindings, brief, `AGENTS.md` export and import;
  - checkpoints and intentions;
  - consolidation by the connected AI (associate and entity passes);
  - the echo guard, for assistants;
  - the weaver in `orbit_context`;
  - the secret-canary, poisoning and grant-leak security suites.
- **Results:** with oracle extraction at 1M tokens, every suite answers at 1.00, with abstention 1.00 on unanswerable questions. Without spreading, Evolution drops to 0.00. These measure the memory layers given correct claims, **not** real extraction or freely phrased questions.

## Next candidates (the owner picks; ask if unclear)
1. **Abstraction pass (N3):** summaries and induced procedures or traits, done by the connected AI as tasks like consolidation. Thresholds are in `docs/architecture/07-consolidation.md` §9–10.
2. **Associative suite** in OrbitBench: measure spreading's cross-project job.
3. **Weaver in `orbit_recall`,** and an end-to-end `orbit_context` test through the server.
4. **Echo guard for users** merely repeating served content.
5. **Injection suite** (needs a reference agent). Grants and the grant-leak suite are built.
6. **Measure real extraction:** run a connected AI over a sample OrbitBench corpus through the tools, and compare against oracle extraction.
7. **Question understanding:** predicates are matched by cue words; free-form questions will miss. Consider matching predicate descriptions by embedding.

## Known limits to keep in mind
- **Query latency:** query embedding through OpenRouter takes about 1.1–2 s (it was measured from India); repeats are cached. The slot path alone is under 160 ms.
- **Subject naming:** the subject must be named somewhere in the task's turns for a claim to count as explicit.
- **Graph rebuilds:** the graph is rebuilt whenever a change token moves; incremental updates come later.

## Continuation: Epistemic suite (2026-11-13)

Owner selected the Phase 1 Epistemic suite. Implemented in
`evals/orbitbench/src/epistemic.rs`, appended to generated corpora and scored in the standard
runner. Basis match requires the correct answer and exact label; epistemic violations audit
answers, path and related beliefs against source facts. Scorer tests cover promotion,
demotion, missing answers, incorrect values and missing provenance. No production memory
behavior changed. Observed and inferred cases remain unsupported by the extraction API and
are explicitly outside this suite's current coverage.

Verified: `make check`; free lexical OrbitBench at 100k tokens with no extraction (36 cases,
basis match 0.00) and with oracle extraction (36/36 correct bases, zero violations), then
1M with oracle extraction (180/180 correct bases, zero violations). All 885 claims accepted
at 1M; existing suites still answer/abstain at 1.00. Only `orbitbench_epistemic*` databases
were used. No commits or hosted-model calls. Separate ignored database tests were not rerun.

## Continuation: connected-AI extraction pilot (2026-11-13)

Added `orbitbench extract-prepare` and `extract-evaluate` in `src/extraction.rs`. Preparation
samples complete conversations from a 100k corpus and exports production queue tasks,
keeping gold in a separate manifest. Evaluation submits AI proposals through `complete_task`
and measures strict structured precision/recall before and after admission. No LLM keys or
calls are added. Database-name validation is shared with the existing runner.

A non-blind Codex-session pilot on seed 42, eight conversations: six proposals, all accepted,
five exact structured matches (0.8333 precision/recall). The remaining claim uses `assert`
where the oracle prescribes `decide`; all other structure agrees. Preserve that result rather
than presenting it as a semantic extraction failure. Synthetic tasks, gold, responses, report
and limitations are in `evals/orbitbench/results/extraction-pilot-2026-11-13/`.

Next evaluation work: larger blind connected-client trial, speech-act gold review, and recall
after real extraction. This pilot used the production queue through the CLI, not MCP
transport, and does not close the real-extraction Phase 1 exit criterion.

Verified for this continuation: `make check` and the ignored OrbitBench extraction integration
test in `orbitbench_extraction_test`. The integration test injects an invalid quote, checks
one-to-one matching after rejection, rejects missing tasks before admission, and rejects
reusing consumed tasks. The pilot used `orbitbench_extraction_pilot`; the owner's database
was not used. No commits or paid provider calls. The remaining workspace database tests
were not rerun. PostgreSQL was stopped after verification, preserving its volume.

## Continuation: paired recall evaluation (2026-11-13)

New extraction trials score recall after both submitted and oracle extraction, using the
same sampled conversations and lexical indexing in separate benchmark tenants. Eligibility
requires all annotated supporting and stale facts to be present. Legacy manifests still
score extraction. Replayed the original pilot with only its task and evidence IDs remapped.
Both arms answered 2/2 and abstained on 13/13, with 155 questions excluded. The paired
report is beside the original pilot. A larger blind trial with broader question coverage
remains open. Verified with make check and the targeted PostgreSQL integration test.

## Continuation: OAuth and grants v1 (2026-11-13)

Owner-approved design: grants enforced both in PostgreSQL (row-level security under a restricted
role) and inside recall (masked graph, caches keyed by policy); opaque hashed tokens; access 1 h,
refresh 30 d rotating, grants 90 d by default; Client ID Metadata Documents plus pre-registration,
no Dynamic Client Registration; the owner key (`ORBIT_TOKEN`) for REST, the CLI, hooks and the
consent page only; static tokens for clients without OAuth; general memory included by default;
profiles coding agent, read-only, full; `orbit:learn` for task tools; a server-rendered consent
page until the minimal UI replaces it. Design and residuals: `docs/architecture/11-security-privacy.md`
§4.4 and `10-interop-mcp-apis.md` §6.1.

**Interfaces to build on (the minimal UI, and anything else that needs auth):**
- **Who is calling:** `orbit_auth::Principal` (`Owner` | `Client { grant, client_name }`), put in
  request extensions by `orbit_server::auth::{require_owner, require_client}`. `principal.access()`
  gives the `orbit_core::Access` to read with; `principal.allows(Scope)` gates tools.
- **Reading as someone:** `Memory::with_access(access)` and `Recall::with_access(access)`. Every read
  then sees only what the access admits; never filter results by hand. New SQL in a read path needs
  nothing extra. New tables with row-level security need a `grant_mask` policy (the invariant
  `the_database_hides_rows_outside_the_grant` fails until they have one) and, if read under a
  grant, `select` for `orbit_client`.
- **Writing as a client:** decide the project with `Memory::write_target` / `check_writable`
  (`orbit-memory` `compartment`) before storing anything; label sources with
  `Ledger::upsert_source_in(spec, project)`.
- **Managing grants:** `orbit_auth::AuthStore` (`register_client`, `create_grant`, `grants`,
  `revoke_grant`, `issue_code`, `exchange_code`, `refresh`, `issue_static_token`, `revoke_token`,
  `authenticate`). Over REST with the owner key: `GET/POST /v1/grants`, `DELETE /v1/grants/{id}`,
  `GET/POST /v1/clients`, `GET /v1/projects`. The consent page posts the form fields read by
  `orbit_server::oauth::decide` (`profile`, repeated `project`, `all_projects`, `include_general`,
  `ceiling`, `days`, `owner_key`, `decision`, plus the original authorization parameters); a UI
  replacing it should post the same fields or call `AuthStore` directly.
- **Testing against the real router:** `orbit_server::{AppState::new, routes::router}` with
  `tower::ServiceExt::oneshot`, as in `crates/orbit-server/tests/oauth.rs`. MCP requests need the
  `Mcp-Method`/`Mcp-Name` headers and `_meta` protocol fields that rmcp 3.9 requires.

**Verified:** `make check`; every workspace database test with `--ignored` (the OrbitBench
extraction test needs `ORBITBENCH_DATABASE_URL`, and passed with it); auth database tests (issue,
use, refresh rotation and reuse, code checks, expiry of codes, tokens and grants, revocation,
static tokens, audit events); the end-to-end OAuth and MCP test; the grant-leak suite (0 leaks in
138 probes, non-interference on 32, write containment, the database mask, every table masked);
OrbitBench 100k with oracle extraction unchanged (every suite 1.00, abstention 1.00; database
`orbitbench_grants_check`). No paid calls; the owner's database was not used.

**Not verified / open:**
- No real OAuth client (Claude Code, Codex, ChatGPT) has completed the flow. If one only supports
  Dynamic Client Registration, it needs a static token or DCR added (the owner's call).
- Existing MCP client configurations that send `ORBIT_TOKEN` to `/mcp` now get `401`; they need
  `orbit grant create` tokens.
- Revision is not per grant: a hidden claim superseding a visible version reveals that it changed
  and when (pinned by a test). Fixing it needs per-grant slot replay.
- The mask costs a function call per row: 35 ms versus 1.7 ms for full scans on a 100k-token brain.
  Denormalised label columns are the likely fix before large brains.
- No sensitivity classifier: only evidence admitted above `work` by its caller is personal or
  sensitive. Conversations are a project's only once their folder is bound (binding backfills
  unbound sources from that folder).
- Not built: budgets, per-client disclosure view, step-up confirmation, memory-kind filters in
  grants, `tools/list` filtered by scope, a Codex capture hook.

## Continuation: segmentation and salience (2026-11-14)

Owner-approved design: boundaries from deterministic signals, with the connected AI reporting
missed topic changes inside its extraction answer (no extra calls); a salience gate with promotion;
episode summaries deferred to the abstraction pass; an outside check on DialSeg711. As built:
`docs/architecture/06-memory-formation.md` §3.1 and §6, data model in `13` §3.

**Where it lives:**
- `orbit-formation` `segment` and `salience`: pure functions, no database, unit-tested.
- `orbit-memory` `episode`: `Memory::segment_once` / `segment_pending` (follows the change feed),
  `resegment`, `promote` (recalled turns → `Full`), `promote_project` (`Raw` → `Light`), and
  `Formation` (settings; `Memory::with_formation` for ablations).
- `orbit-memory` `queue`: a task is one episode; `next_task` segments first, then picks by tier,
  salience, age; `complete_task(task, client, proposals, topic_changes)`.
- `orbit-server` `indexing::episodes` runs the worker; `orbit-recall` promotes the episodes of raw
  hits when no belief answered; `orbit_context` promotes the active project's raw episodes.
- Migration 0013: episode columns, `turn_salience`, `episode_boundary`, with grant masks.

**Rules to keep:**
- A new read path over episodes needs nothing extra; a new table needs a `grant_mask` policy.
- Anything that calls `next_task` in a loop without completing tasks gets one task per
  conversation: only one lease per conversation is out at a time.
- The extraction trial harness (`evals/orbitbench/src/extraction.rs`) deliberately runs ungated
  with fixed cuts (`trial_memory`): it measures extraction, not what Orbit sends.
- Salience weights and thresholds are hand-set in `orbit-formation` `salience`; `turn_salience`
  keeps each turn's features so they can be fitted to labels later.

**Verified:** `make check`; every workspace database test with `--ignored`, including four new
episode tests (`crates/orbit-memory/tests/episodes.rs`), a late-claim regression test and a
promotion-on-recall test; OrbitBench at 100k and 1M with oracle extraction (every suite 1.00,
abstention 1.00, every fact turn reached, 66.5% of text sent at 1M); the ablations at 100k;
DialSeg711 with words alone (F1 0.62, Pk 0.30). Only `orbitbench_*` databases were used. No paid
calls. Numbers and caveats: `evals/orbitbench/README.md`.

**Also changed, and why:**
- `orbit-memory` `revise`: a belief version whose only change is its links is now rewritten. An
  older claim extracted after a newer one used to leave the newer belief without its
  `supersedes` link (Evolution answers lost the earlier version). Out-of-order extraction is now
  normal, since the queue goes by salience.
- OrbitBench filler answers are now about their question (per-topic sentences). Phase 0 baseline
  tables in the README predate this.

**Not verified / open:**
- The embedding boundary signal with a real model (unit-tested; runs with the offline embedder).
- Boundary and salience quality on real coding sessions; the weights are untuned on real data.
- OrbitBench boundary recall is 0.46: half the topic changes inside a session are missed.
- Spillover is off (no gain on OrbitBench, which cannot test its purpose).
- **Phase 0 finding, fixed:** raw lexical search ranked poorly when filler shared words with the
  question, because PostgreSQL full-text ranking has no rare-word weighting. `orbit-recall`
  `search::lexical` now ranks matches by the summed rarity of the query words they contain
  (capped counts, weights materialised once per query). At 1M: Semantic hit@5 0.21 → 0.46,
  Rationale 0.00 → 1.00, same latency; regression test in `tests/raw_recall.rs`. The fused numbers
  with real embeddings have not been rerun on the new filler or ranking (a paid run, well under $1).
- Not built: episode summaries, general events and periods, a per-turn project-switch signal,
  salience weights fitted to labels.

## Continuation: observed and inferred bases (2026-11-15)

Owner-approved design (asked this session): `observed` comes from a CLI import of repository files
that the connected AI then extracts; `inferred` comes from a minimal induce task now, which the
abstraction pass (N3) can build on. This closes Phase 1's Epistemic coverage item.

**Observed.**
- `orbit import artifact <paths…>` (`crates/orbit-cli` `artifact`) stores a file as `user_artifact`
  evidence authored by `tool`, cut into pieces of at most 60 lines near blank lines or headers,
  anchored to path and commit. `meta.cwd` is the git top level, so a bound folder puts the file
  in its project. Files above 512 KiB are refused, not cut. `import agents-md` is unchanged:
  prose the user wrote stays `stated`.
- `orbit-memory`: `Speaker::Tool` in proposals. Only `assert` is accepted, and verification
  already requires the quoted turn's author to match. The episode `CONVERSATION` filter now also
  admits `tool` + `user_artifact` turns, and they count as the user's for salience. Tool output
  inside agent sessions (`agent` integrity) is still excluded from extraction; if quoted, it
  would be `reported`.
- `orbit-revision` `assess`: a `system` claim is `inferred`. The `tool` + `user_artifact` → `observed`
  rule already existed.

**Inferred** (`orbit-memory` `induce`, wired into `consolidate` as task kind `induce`):
- Candidates are a `project.stack` predicate (database, language, hosting) with one entity value
  across at least 3 subjects, 3 independence groups and 2 days. Each support is a current
  `stated`/`observed` belief backed by an explicit, non-echo claim from the user (`user_direct` or
  `user_artifact`) or from a tool (`user_artifact`).
- The AI answers `pattern` or `coincidence` and types nothing. Orbit recomputes the supports under
  the caller's grant, then writes a `system`/`evaluate` claim on `(self, tends_to_choose,
  {about: <predicate>})`. It copies the supports' content anchors, records `claim_support`, and
  opens a review item (reason `inference`).
- `BeliefItem::servable()` is false for an unconfirmed `inferred` belief. Recall then returns
  `partial` with a gap, not `grounded`, and `orbit_context` leaves the belief out.
  `orbit_correct` confirm makes it `reported` (relayed words); confirmation in a future UI as
  `user_direct` would make it `stated` and `confirmed`.
- `refresh_inferences` runs at the start of every `next_consolidation`, and is also public. It
  syncs supports, or retracts the claim and deletes its `induction` row when support drops below
  the bar.
- Grants (migration 0014): `orbit_claim_admitted`, the claim policy for `system` claims, and
  `orbit_belief_compartments` follow `claim_support`. An inference over three projects is hidden
  from a grant missing any one of them. `induction` is masked `false`.
- `Source.role` now reads the evidence author rather than the claim speaker, so an inferred
  belief's sources show `user`. This is unchanged for every other claim, because a content quote's
  author always equals the speaker.

**OrbitBench:** `Speaker::Tool` turns are loaded as `tool`/`user_artifact` evidence (source kind
`repo_file`). `Origin::Observed` and `Origin::Inferred` are new. Each project gets one observed
case, and each corpus one inferred case: three DuckDB projects on days 360/362/364, with the
question "Which database do I tend to choose?". `oracle::consolidate` runs after oracle
extraction. It answers every pair `unrelated`/`unsure`, so no graph edge or entity link changes,
and an induction is a `pattern` only for the world's inferred fact. The extraction-trial test's
excluded-question count went from 156 to 169 (13 new Epistemic questions, all excluded).

**Verified:**
- `make check`.
- Every workspace database test with `--ignored --no-fail-fast`, including the new tests:
  - `crates/orbit-memory/tests/epistemic.rs`, 4 tests: observed; the inferred lifecycle and its
    retraction; the same-day burst and coincidence; grant hiding.
  - `crates/orbit-recall/tests/inferred_recall.rs`: partial, then grounded after confirmation.
- The invariants, including the check that every table has a grant mask.
- OrbitBench, seed 1, with oracle extraction:
  - 100k: Epistemic 49 cases, basis match 1.00, 0 violations; every other suite 1.00.
  - 100k raw baseline: basis match 0.00.
  - 1M: Epistemic 241 cases, basis match 1.00, 0 violations; every other suite 1.00 (abstention 1.00); 948/948 claims accepted. Oracle consolidation took 2,473 tasks in 377 s, mostly entity-name pairs.
- Databases used: only `orbitbench_bases_*` and the test databases. No paid calls, no commits.

**Not verified / open:**
- No real AI has extracted from an imported file, or judged a pattern.
- Real lockfiles have not been tried. A 60-line piece may separate a value from its section
  header; the pieces cut at headers when one is near.
- Imported files are not in the dense index or default raw search: those still filter to
  user/assistant turns.
- Inference re-checks happen only on `next_consolidation` or `refresh_inferences`. A support
  retracted in between leaves the inference standing until then.
- Only stack choices are induced. Traits, procedures and stability classes remain N3. A
  coincidence verdict is never asked again, even if the pattern grows.
- `sources` for an inferred belief list every support's quote. Recall clients see three quotes,
  not one.

## Continuation: minimal UI and blind extraction trial (2026-11-15)

Owner-approved choices (asked this session): server-rendered UI with no JS; the owner key once,
then a cookie; a fresh Sonnet subagent as the blind extractor; 40 conversations.

**UI** (`crates/orbit-server/src/ui/`: `mod.rs` pages and router, `session.rs`, `page.rs` layout,
escaping and headers; the consent page now uses `page`):
- Routes: `/ui`, `/ui/login`, `/ui/logout`, `/ui/search?q=`, `/ui/about/{entity}`,
  `/ui/belief/{bl_…}` (GET; POST confirm | correct | retract), `/ui/review`, and
  `POST /ui/review/{id}` (dismiss).
- Sessions live only in memory (`AppState.ui`), so a restart signs the owner out. Cookies are
  `orb_ui_…` tokens, hashed; the CSRF token is per session. The CSP adds `form-action 'self'`.
- `orbit-memory`:
  - `Memory::correct_as_owner` (`user_direct`, owner only; settles the belief's open reviews);
  - `review` module: `reviews`, `resolve_review`, `belief_detail` (claims, roles, quotes with
    context, open reviews, history);
  - `query::render` is now `pub(crate)`.
- The home page lists unconfirmed inferences apart, under "Orbit's guesses about you".
- To look at it: `.claude/launch.json` has `orbit-ui-demo`, which serves the
  `orbitbench_bases_100k` benchmark brain on port 8799 with a demo owner key (not the owner's).
  It needs that benchmark database to exist; rerun the 100k OrbitBench into it if not.

**Blind trial** (`evals/orbitbench/results/extraction-blind-2026-11-15/`, with a README):
- Strict precision 0.46 and recall 0.48. All 35 proposals were accepted.
- Errors: speech act 12 (assert vs decide; report vs assert), rate-limit values with their
  unit 5, true facts missing from the gold 2.
- Paired recall: 28 of 30, against 30 of 30 for the oracle; the two Correction misses are the
  unit issue.
- Fixed after the trial: the `rate_limit` description now says "the number only … without its
  unit". The trial ran on the old wording, so the fix is unmeasured.

**Verified:**
- `make check`.
- Every workspace database test with `--ignored --no-fail-fast`, including
  `crates/orbit-server/tests/ui.rs` (2 tests).
- A manual browser check of sign-in, home, a belief page and search against the 100k
  benchmark brain.
- The owner's database was not used. No paid calls; the subagent's usage was only this
  session's own.

**Open, for the owner:**
- Speech-act convention: the oracle says `decide` for "we run X on Y" and for pins, while the
  AI said `assert`. Pick one, then align the oracle or the instructions. Until then, strict
  numbers understate agreement.
- Re-measuring with the new `rate_limit` wording needs another blind run, with a new extractor
  that has not seen this one.
- The UI has no grant management, no direct choice of a side in a dispute, and no rate limit on
  sign-in. The owner key is long and random, so sign-in is not easy to guess.
- The extractor's blindness rests on its instructions and its own report; its transcript was
  not audited.


## Continuation: brain graph page (2026-11-15)

Asked for by the owner directly: "the brain graph … with all memories" plus "high-level points
about my memory". It extends the Phase 1 minimal UI; a fuller Orbit UI is still Phase 3.

- `GET /ui/brain?focus=<entity>&basis=<basis>`; a "Brain" link in the nav and on home.
- `orbit-memory/src/graph.rs`, read under the reader's grant:
  - `Memory::brain(limit, focus)`: current beliefs as edges, from subject to object entity, or to
    a leaf holding the literal value. The user's own come first, then the best-connected
    subjects; at most 400 are drawn, and `omitted` counts the rest. With a focus, the graph keeps
    the beliefs touching that entity plus those about its neighbours; a hub's other links are
    left out. Handles are resolved in batches.
  - `Memory::overview()`: counts (beliefs, things, projects, sources, turns, span), counts by
    basis, standing, kind and month, the hubs, changed versions and open reviews.
- `orbit-server/src/ui/brain.rs`:
  - Layout: a deterministic force-directed pass on the server (Fruchterman–Reingold: FNV-seeded
    start, the user pinned at the centre, values pulled close to their owner), drawn as inline
    SVG.
  - Still no scripts. Hover text comes from SVG `<title>` elements and CSS effects; nodes link
    to `?focus=`, links to `/ui/belief/…`.
  - Labels are placed greedily, skipping any that collide, and the rest appear on hover.
    Inferred links are dashed and move; disputed links are red and pulse. Motion is turned off
    under `prefers-reduced-motion`.
  - The page also shows plain-sentence "high-level points" and cards: where memories come from,
    what they are about, the most connected things, how settled they are, and growth by month.
- Tests:
  - 3 unit tests in `brain.rs`: the layout is deterministic and stays on the canvas; names are
    escaped and inferences marked; an empty brain says so.
  - `the_brain_draws_every_belief_and_sums_it_up` in `crates/orbit-server/tests/ui.rs` covers
    the graph, focus, overview numbers, a grant that admits nothing seeing an empty brain, the
    page, the filter and focus.
- Verified:
  - `make check`, and the orbit-server and orbit-memory database tests.
  - In the browser against the 100k benchmark brain (`orbit-ui-demo`) at desktop and phone
    widths. The demo found a handle-format bug, now fixed and covered by the test.
- Not done:
  - no pan or zoom (that would need a script; the owner chose none);
  - past 400 beliefs, the whole-brain view is a sample, and focus is the way in;
  - the layout is O(n²) per pass, with passes scaled down as n grows. It was not timed on a
    large real brain.


## Continuation: Agents workspaces (2026-12-26)

Asked for by the owner: three independent tabs (Codex, Claude Code, Antigravity) for following
and continuing, from a phone, work started anywhere on the Mac. README "Continue existing
conversations" describes the behaviour. Nothing is committed.

- `orbit-server/src/ui/agents/`:
  - `discover.rs`: read-only scan, cached. Evidence per provider: Claude's
    `~/.claude/sessions/<pid>.json` checked against the process start time; Codex's held
    `thread-writer-locks` plus the rollout's last turn record; Antigravity's held `presence`
    locks plus its summaries database. The `.key` files beside Claude's registry are credentials
    and are never opened.
  - `workspace.rs`: `GET/POST /ui/agents/live`, closing a Claude session, and the `send` guard
    that every follow-up (text or image) passes through.
  - `background.rs`: Claude turns on `claude --bg`, followed through the transcript and the
    process registry. `gate.rs`: the private socket that Claude's `PermissionRequest` hook posts
    to. No answer from Orbit means Claude asks on the Mac; silence never approves.
  - `interactive.rs`: now Antigravity only. `filed` creates an empty conversation in the app's
    project (`agy --project … -p=` with empty input), because ACP cannot choose a project.
  - `workspace.js`: the tabs. `history.rs`: recent lists, previews and transcript sync.
- `mac/companion.swift`: new `identity <pid>`; `stop` needs that full identity (start time and
  executable), not `birth`.
- Findings that shaped it:
  - resuming a Claude session that is open in another process silently loses turns;
  - Codex refuses a second writer, but `thread/queue/add` (experimental) hands the message to the
    process holding the thread;
  - Antigravity's CLI refuses conversations that belong to the desktop app;
  - the Claude app hides `claude -p` sessions and lists `claude --bg` ones;
  - a background session wakes with its saved options. It is copied under a new ID when given
    others, or when its old process has not exited. So `background.rs` waits for the exit, then
    `claude rm`s the entry and passes the options again. `claude rm` also deletes a worktree the
    session owns, so it is never used when the project is a linked worktree;
  - `claude --bg` refuses folders the owner has not trusted. Orbit reports it and never accepts.
- Verified: fmt, clippy and workspace tests; the 16 UI tests on PostgreSQL; the 16 JavaScript
  tests. Live through a demo Orbit: new chat and follow-up on all three; Claude decline, stop,
  and a message to an idle open background session; an Antigravity chat filed under the right
  project. Claude images were tested through the runner. A Claude task finished after Orbit was
  stopped mid-turn.
- Not verified: **Approve** on a live Claude request (a unit test sends one through the real hook
  command); continuing a conversation that is open in the Claude app itself; Antigravity
  approvals and stop since chats are filed by project; the new page wording in a browser.
- Limits: a Codex turn waiting for approval in another app looks like a working one; Orbit can
  stop an outside session only for Claude.

## Continuation: mobile access is remembered (2026-12-26)

The owner asked to verify once instead of after every restart. `orbit-server/src/tailscale.rs`
saves the choice in `~/.config/orbit/mobile-<tenant>.json` when mobile access starts, and `keep`
restores the tunnel every 20 seconds if it is down. **Stop mobile access** deletes the file. The
five-minute sign-in check on starting is unchanged. Skipped when `ORBIT_PUBLIC_URL` is HTTPS.

- Verified: unit test for save, reload, retry and stop; UI test for the not-connected state; all
  workspace, UI and JavaScript tests, fmt and clippy.
- Fixed with it: verifying your identity always ended on the home page, so mobile access looked
  started when it was not. `security::landing` now returns to the page that asked.
- Verified live: after a restart of the installed service, the tailnet address answered again in
  about a second, with no new sign-in on the Mac. Not verified: a Tailscale outage or a reboot.

## Continuation: UI redesign, stages 1 and 2 (2026-12-26)

The plan is `docs/system-design/19-ui-redesign.md`. The owner approved stages 1 and 2 and reviews
them on their phone before stage 3 starts. Nothing is committed.

Where things are, under `crates/orbit-server/src/ui/`:
- `shell.rs`: five destinations and the app bar. Every signed-in page renders through `Screen`.
- `page.rs`: one document builder. A page names its `Script`; `assets.rs` serves styles and scripts
  at addresses that change with their content.
- `kit.rs` with `styles/kit.css`: shared components. `styles/tokens.css` holds every colour and type
  size. A test refuses raw values in redesigned styles; `components`, `pages` and `brain` are exempt
  until stage 3.
- `home.rs`, `approvals.rs`, `agents/overview.rs`: "Needs you" across agents, Codex hooks and memory.
  Answers go through the same checks as before.
- `memory/`, `settings.rs`: split out of `mod.rs`. Alerts moved from Agents to Settings.

Home now runs one script, to refresh requests. Its test checks for exactly one external script
bound to the page's nonce. Memory pages still have none.

Not done: stages 3 to 5. Not verified: a real phone, real push delivery, and answering a live
agent's request from Home (covered by tests with simulated agents). Roboto and Material Symbols are
not bundled; the system font and the existing icons are used.

## Continuation: UI redesign, stage 3 (2026-12-26)

Memory, Mac, Screen, Chat, sign-in, pairing, consent and Settings now use the same design. Server
checks, form fields and addresses are unchanged. Nothing is committed.

- **Styles:** `components.css` is rewritten; `pages.css` and `brain.css` are replaced by `memory`,
  `chat`, `mac` and `access`. The Screen page's styles moved into the shared file. The token test
  now covers every stylesheet except `tokens.css`.
- **Memory:** `components::basis_word` holds the plain names ("You said this", "Orbit's guess").
  Review shows one question at a time (`?item=` picks one). `belief::Answers` draws Correct, Edit and
  Not true for both the review and belief pages. These pages still run no script.
- **Map:** `brain::svg` draws it with zoom as radio buttons read by CSS. A short animation of
  `scroll-snap-type` centres the chosen item after zooming, then releases it. `brain::around` lists
  the same memories below, for screen readers and small screens.
- **Mac:** requests use the shared `approvals::Ask`; `sheet(csrf, home)` decides where the answer
  returns. Keep awake and Closed-lid mode are rows that open sheets (`power::Panel`).
- **Chat:** model and project moved into one options sheet. The note under the composer says where the
  message goes and follows the selected model. Fixed: the bottom bar stayed visible after the first
  message, because the script did not update the body's class.
- `page::card` draws every one-decision page outside the shell.

Checked in a browser at 360, 390, 412, 768, 1024 and 1440 px in light and dark, 28 pages with their
sheets: no sideways scroll, small touch targets or low contrast. One chat ran against local Ollama.
On a phone held sideways, Screen's buttons are 44 px high instead of 48 to leave room for the picture.

Not verified: a real phone, a live Screen session, a real Codex request, passkeys and QR pairing on a
device, and how the limited phone session's Mac page looks (its behaviour is tested). Stages 4 and 5
are not started.

## Continuation: UI redesign, stage 4 (2026-12-26)

First run, home-screen install, offline page and plainer wording. No pinch zoom on the map, by the
owner's choice. Nothing is committed.

- **Checklist:** `first_run.rs` draws it on Home. Whether a step is done is read from Orbit (grants,
  agent folders, a signed-in phone). Skipped steps are saved in
  `~/.config/orbit/setup-<tenant>.json`; once nothing is open the list stays gone.
- **Phone guide:** `/ui/settings/phone`, opened from Settings and after pairing a phone.
- **Install:** `install.rs` and `install/` hold the manifest, icons and offline page. `make icons`
  redraws the PNGs from `icon.svg` with macOS `sips`.
- **Offline:** `/ui/worker.js` covers `/ui`; `/ui/agent-worker.js` adds the same part to the alerts
  worker, because Agents pages have their own scope. They keep only `/ui/offline` and the
  stylesheet. Sign-in, pairing and OAuth addresses are never intercepted. Home's policy still
  forbids workers, so registration happens on the phone guide and Notifications pages.
- **Wording:** "grants" are "Apps with access", "tokens" are "keys", "mobile access" is "phone
  access", "embeddings" are "search by meaning". Exact OAuth scopes moved under "Exact permissions".

Checked: 30 pages at six widths in light and dark, and offline and recovery in a separate Chrome.
In the app's built-in browser pane the worker could not reach a demo server started from a shell,
though pages could; the cause was not confirmed, so test offline in a real browser. Not verified: a real phone, installing on iOS or Android, the alert icons, and
the offline page over Tailscale.

## Continuation: UI redesign, stage 5 (2026-12-27)

Three independent read-only reviews (security, accessibility, code), then fixes. Nothing is
committed.

- **Memory questions:** in a dispute or a relayed correction, the text shown is the new claim but
  `belief_id` is the older belief it challenges. Answer buttons there changed the wrong memory. They
  now appear only for Orbit's own guesses (`memory::answerable`). Others open the belief's page.
- **Approvals:** "Full request" opens by itself when a request holds more than its summary: extra
  permissions, network access, or write access to a whole folder. `approvals.rs` and
  `agents/live.js` hold the same rule; change both together.
- **Focus and announcements:** sheets take focus. The task list, task feed, chat and Activity keep
  focus and reading position when redrawn. New approvals, finished tasks and answers are announced.
- **Also fixed:** Stop asks first in the task list, a failed read no longer ends the setup
  checklist, the folder scan no longer holds the agents lock, and the review count passes 200.

Left as they are: a Codex request still expires after 90 seconds, set by the hook. The offline page
reloads every 30 seconds. Exact OAuth scopes sit behind "Exact permissions". Not verified: a real
phone, a screen reader, high-contrast mode, and the Screen page's focus changes on a live session.

## Navigation (2026-12-27)

The owner could not find Prompt Pad after the redesign. The nav holds Home, Agents, Memory, Chat and
Mac, then the two major tools (`TOOLS` in `shell.rs`): Prompt Pad and Orbit Live ("Screen" before).
They show in the rail from 600 px and behind **More** on phones. The owner wants nothing else there
that repeats Memory or Settings. Home has quick links to the same two on phones only; Activity is
only in Mac.

The logo is a filled "O" that is an orbit, with one moon (Apple's app icon guidance: few solid shapes,
plain gradient, no effects). `install/icon.svg` is the source for `make icons`; `icons::BRAND_SVG`
holds the same shapes for pages, so change both together. It shows in the rail from 600 px and in the
app bar on phones. The Orbit Live Mac app has no icon of its own yet.

Settings → Appearance chooses System, Light or Dark per device (`ui/theme.rs`): a cookie read by one
middleware, then `data-theme` on `<html>`. Dark values live once, in `styles/dark.css`. The offline
page always follows the device, because its copy cannot be updated later.
