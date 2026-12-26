# 17 · Roadmap, risks and open questions

> **What this document decides:** the order of work, what "done" means for each phase, what could go wrong, and what is honestly not known.

## 1. Phases

See the [next feature plan](18-activity-plan.md) for the December product review, remaining Brain work and proposed releases for Mac and agent monitoring.

Priorities follow the brief: the brain, then connectivity, then the interface, then autonomy. Connectivity and a minimal interface start early because the brain cannot be evaluated without real use. Durations are rough estimates for one or two engineers.

```mermaid
flowchart LR
  P0[0 Floor and yardstick] --> P1[1 Claims and beliefs] --> P2[2 Association, consolidation, projects] --> P4[4 Self-hosted release] --> P5[5 Autonomy]
  P1 -. minimal UI .-> P3[3 Orbit UI and trust]
  P2 --> P3 --> P4
```

### Phase 0 — Floor and yardstick · ~6–8 weeks

Build the part that can never be wrong, and the means to measure everything after it.

| Build | Detail |
|---|---|
| Evidence ledger | Schema; admission with secret redaction and labels; idempotency; hash chain |
| Importers | The owner's own history: agent transcripts on disk, provider exports |
| Raw indexing | Lexical, dense, literal detection |
| Retrieval over evidence | `orbit_recall` and `orbit_exact` on a minimal single-user MCP server — this is Option C from [04](../research/04-architecture-options.md) |
| Evaluation harness | Invariants 1–3; OrbitBench generator at 100k and 1M tokens; LongMemEval-S under protocol; a first dogfood question set |

**Progress (2026-11-13):** ledger, admission, Claude Code and Codex importers, raw full-text and literal indexing, `orbit_recall` and `orbit_exact` over REST and MCP — done and run on the owner's real history. The dense channel is built: Qwen3-Embedding-8B at 4096 dimensions through OpenRouter, chosen by the embedding benchmark on the owner's history ([evals/embed-bench](../../evals/embed-bench/README.md)), stored in pgvector with a 1-bit copy for a two-stage scan, and fused with full-text search; checked live end to end on 2026-11-13. Measured gap: a new query's embedding through OpenRouter takes 1.0–2.0 s from the owner's laptop in India (median 1.37 s) even after racing two providers, against the 150 ms fast-path budget in [08](../architecture/08-retrieval.md); repeated queries come from a cache in ~10 ms. Most of the time is OpenRouter and provider time, not distance. Evaluation harness (2026-11-13): invariants 1–3 pass in their Phase 0 form (`evals/invariants`; INV-3 caught and fixed a look-alike literal being returned in place of the exact one); OrbitBench generates corpora with computed answers and records the Phase 0 baselines at 100k and 1M tokens ([evals/orbitbench](../../evals/orbitbench/README.md)). LongMemEval is deferred by the owner's decision. Open: the query-embedding latency (next test: a provider's own API, from the deployment region), the dogfood questions (only the owner can write them), and daily use.

**Exit:** ledger invariants pass · baseline numbers recorded on every suite · the token-flow figures in [16](16-cost-and-scale.md) replaced by measurements · the owner uses it daily.

### Phase 1 — Claims and beliefs · ~8–12 weeks

| Build | Detail |
|---|---|
| Formation | Segmentation; salience tiers; anchor-verified extraction; handle-locked rendering |
| Model | Entities with soft identity; bitemporal beliefs; justification graph |
| Revision | Scope-Before-Supersede; slot replay; computed confidence; fast path |
| Retrieval | Slot channel; fusion; grounding gate and verdicts |
| Interface | `orbit_context`, `orbit_remember`, `orbit_correct`, `orbit_timeline`; OAuth and grants v1; capture hooks for the two agents the owner uses most |
| Engine | Ledger, API and revision in Rust |
| UI (minimal) | Browse belief → claims → quotes; correct; review queue |

**Exit:** better than Phase 0 on the Update, Temporal, Scope, Correction and Epistemic suites · invariants 4, 5, 6, 8, 9 pass · zero literal corruption.

**Progress (2026-11-13).** Extraction is done by the **connected AI**, not by a model Orbit calls (owner's decision): `orbit_extract_next` hands out unprocessed conversation, `orbit_extract_submit` takes claims back, and every quote is verified byte for byte before anything is stored (`crates/orbit-memory`). Built and tested:
- **Claims and beliefs:** anchor-verified intake with Orbit-written statements; bitemporal belief versions through Scope-Before-Supersede replay; the integrity floors; the review queue.
- **Recall:** the slot channel and grounding gate in `orbit_recall`, and believed values first in `orbit_exact`.
- **New tools:** `orbit_timeline`, `orbit_remember` and `orbit_correct`.
- **Invariants:** INV-4, 5, 6, 8 and 9 pass (`evals/invariants`).

On OrbitBench at 1M tokens with **oracle extraction** (gold claims through the real queue and verification), every answerable suite answers correctly (Semantic, Update, Correction, Temporal, Scope, MultiHop, Exact), with no stale answers, and every lure and unratified suggestion is abstained on, against the Phase 0 floor in [evals/orbitbench](../../evals/orbitbench/README.md). That measures the memory layers, not extraction or question understanding. Templated questions match the predicate cues; real questions will not always.

A live check with an AI doing the extraction through the tools found and fixed one flaw (a change was scored implicit because the turn did not repeat the project's name).

Not built yet:
- a Codex capture hook: its transcripts are imported instead. (`orbit_context` is built, in `crates/orbit-server/src/mcp.rs`, and so is the Claude Code hook, `orbit hook claude-code` in `crates/orbit-cli`; an earlier version of this note said otherwise.)
- (built 2026-11-15) the minimal UI and a blind extraction trial: see below.

**OAuth and grants v1 (2026-11-13).** Orbit is its own OAuth 2.1 authorization server for the MCP endpoint, written against the 2026-07-28 authorization specification ([10 §6.1](../architecture/10-interop-mcp-apis.md#61-as-built-2026-11-13)): discovery, Client ID Metadata Documents and pre-registration (no Dynamic Client Registration), PKCE S256, audience-bound opaque tokens with rotating refresh tokens, `iss` on redirects, revocation, a consent page approved with the owner key, and static tokens for clients without OAuth (`orbit grant create`). A grant's scopes gate tools; its mask (projects, general memory, sensitivity ceiling) is enforced by PostgreSQL row-level security under a restricted role, so every read path — including the graph walk — sees only the granted brain; writes are kept inside the grant ([11 §4.4](../architecture/11-security-privacy.md#44-as-built-grants-v1-2026-11-13)). New crate `orbit-auth`; migration 0012. Verified: database tests for issuing, using, expiring and revoking grants and tokens; an end-to-end test through the real router (discovery, consent, exchange, MCP under the grant, scope challenge, revocation); and the grant-leak suite — 0 leaks in 138 probes, non-interference on 32. Not verified: a real OAuth client (Claude Code, Codex) completing the flow; whether those clients offer a Client ID Metadata Document or need Dynamic Client Registration. Known residual: revision is not per grant, so a hidden supersession shows that a visible version changed and when.

**Segmentation and salience (2026-11-14).** Conversations are cut into episodes where the topic changes (a time gap, a drop in word or embedding overlap before a user turn, a length cap), and a connected AI can report a boundary the signals missed in its extraction answer. Each turn gets a salience from features Orbit reads without a model; an episode takes its best turn's score and one of three tiers. Extraction now works through episodes: `Full` first, most salient first, then `Light`; `Raw` episodes wait until recall returns one of their turns, or their project comes up in `orbit_context`. Pure logic in `orbit-formation` (`segment`, `salience`), the worker in `orbit-memory` (`episode`), migration 0013. Measured on OrbitBench at 1M tokens: every fact-stating turn is still reached, 66.5% of the text is sent to extraction instead of 100%, and every suite still answers 1.00; boundary F1 0.63 on the corpus's topics, and 0.62 (Pk 0.30) on the public DialSeg711 set with words alone. Ablations: the gate without topic boundaries saves only 8%; spillover between neighbouring episodes sends more and gains nothing on this corpus, so it is off ([OrbitBench](../../evals/orbitbench/README.md#segmentation-and-salience-seed-1-2026-11-14)). Not built: episode summaries (left to the abstraction pass), general events and periods, the nDCG salience metric against human labels, and weights fitted to such labels. Not measured: the embedding boundary signal with a real model, and anything on real coding sessions.

Two findings from this work. An older claim extracted after a newer one left the newer belief without its link to the version it replaced (a version whose only change was its links was not rewritten); fixed, with a regression test. And raw lexical search ranked poorly once filler shared words with the questions, because full-text ranking does not weigh rare words. Lexical matches are now ranked by the summed rarity of the query words they contain; at 1M tokens raw hit@5 went from 0.21 to 0.46 on Semantic and from 0.00 to 1.00 on Rationale, at the same latency ([numbers](../../evals/orbitbench/README.md#segmentation-and-salience-seed-1-2026-11-14)). The fused numbers with embeddings have not been rerun.

**Epistemic progress (2026-11-13):** OrbitBench now checks `stated`, `reported`, and
`assumed` bases through the extraction queue and recall, including path and related beliefs.
Seed 1 with oracle extraction: basis match 1.00 and zero violations on 36 cases at 100k
and 180 cases at 1M; raw retrieval at 100k has basis match 0.00. Missing answers cannot pass
basis match. These are templated oracle tests; `observed`, `inferred`, and real extraction
quality remain unmeasured. See [OrbitBench](../../evals/orbitbench/README.md#epistemic-suite-2026-11-13).

**Epistemic coverage complete (2026-11-15):** every basis now has a production path and
OrbitBench cases. `observed`: `orbit import artifact` stores files from the user's repository
as tool-read `user_artifact` evidence, extraction tasks include them as speaker `tool`, and the
claims are `observed` ([10 §5](../architecture/10-interop-mcp-apis.md#5-writes-from-ai-clients)).
`inferred`: a third consolidation task kind, `induce`, turns a stack choice repeated for three
things over two days into Orbit's own `system` claim, which waits in the review queue and never
grounds an answer until confirmed ([07 §9](../architecture/07-consolidation.md#9-identity-stable-traits-passing-states));
migration 0014. Seed 1 with oracle extraction and oracle consolidation: basis match 1.00 and zero
violations on 49 cases at 100k and 241 at 1M. Still templated oracle tests: real
extraction from files, and how a real AI judges patterns, are unmeasured.

**Minimal UI (2026-11-15).** `/ui` in `orbit-server` (`ui`): server-rendered pages with no scripts.
- **Brain page (2026-11-15, at the owner's request):** `/ui/brain` draws the current beliefs as a
  graph laid out on the server, with the brain's numbers and high-level points beside it.
- **Sign-in:** the owner key once, then an in-memory session cookie (`HttpOnly`,
  `SameSite=Strict`, `Secure` over HTTPS, 12 h); a CSRF token on every form.
- **Pages:** the owner and their projects; recall as a search page; a belief's labels,
  history, claims and the quoted turns; the review queue.
- **Actions:** confirm, correct and retract go through `Memory::correct_as_owner` as `user_direct`
  evidence, and settle the belief's open reviews. Dismissing a review leaves memory unchanged.
- **Consent page:** now shares the UI's layout and headers.
- **Verified:** two router tests (sign-in, CSRF, escaping, the inference path to `stated` and
  `confirmed`, correction, sign-out) and a manual check in a browser against the 100k benchmark
  brain.
- **Not built:** editing grants in the UI (`orbit grant` and the REST API do that), choosing a
  side of a dispute directly, and a per-client disclosure view.

**Blind extraction trial (2026-11-15).** 40 conversations (seed 20261115) were extracted by a fresh
Claude Sonnet 5.5 agent that saw only the exported tasks and the wire format. All 35 proposals
passed verification. Strict agreement with the oracle was precision 0.46 and recall 0.48 (16 of
35, against 33 gold claims), but no subject, predicate, speaker or polarity was wrong and no
fact was missed. The 19 differences: speech act only (12), a unit copied into the rate-limit
value (5), and 2 true facts the gold lacks. Ignoring the act, 0.80 and 0.85. Recall after this
extraction matched oracle extraction on 28 of 30 eligible questions; the two misses are the
unit issue, now addressed in the predicate's description but not re-measured
([details](../../evals/orbitbench/results/extraction-blind-2026-11-15/README.md)). Synthetic,
templated conversations and one model: this measures the pipeline with a real extractor, not
quality on the owner's own history.

**Extraction evaluation progress (2026-11-13):** `orbitbench extract-prepare` exports actual
queue tasks with gold kept separate; `extract-evaluate` scores AI-written proposals and
accepted claims against that gold. A non-blind Codex-session pilot on eight conversations
proposed six claims, all accepted, with five strict matches. The sixth differs only in
speech act (`assert` versus oracle `decide`). This is a harness and a small pilot, not a
validated extraction-quality estimate. Larger blind trials and resulting recall quality
remain open. [Pilot evidence](../../evals/orbitbench/results/extraction-pilot-2026-11-13/README.md).

### Phase 2 — Association, consolidation, projects · ~8–12 weeks

| Build | Detail |
|---|---|
| Graph | Projection; Typed Spreading Activation; episode completion |
| Consolidation | Sleep cycles N1–N3, then REM; views; Echo Guard; reconsolidation |
| Projects | Bindings; briefs and delta briefing; task packs; `AGENTS.md` import and export |
| Working and prospective memory | Workspace; `orbit_checkpoint`; intentions with triggers |
| Context | Budgeted weaver; resolution selection |
| Reach | LLM gateway; more connectors |
| Security | Firewall hardening; injection, poisoning and grant-leak suites |

**Exit:** better than Phase 1 on Multi-hop, Cross-client, Project and Rationale suites · each mechanism justified by its ablation or removed · security gates pass.

**Progress (2026-11-13).** Typed Spreading Activation is built (`crates/orbit-graph`):
- **Graph:** a per-brain graph of entities, believed versions and conversation turns, projected from PostgreSQL and rebuilt when the brain changes.
- **Walk:** push-method spreading with the intent weights of [08 §5.3](../architecture/08-retrieval.md#53-initial-weights), the fan effect, stop nodes, validity at the reference time, and lateral inhibition.
- **Recall:** `orbit_recall` returns what is connected to its matches as `related`, with the intent it used. An evolution question brings replaced versions along, and a test checks it.

Rationale is built: the predicates `chose_because` and `rejected_option` are scoped to the decision they explain (`about`), linked in the graph by `rationale_for` / `alternative_to`, and answered by the slot channel. OrbitBench has a Rationale suite and an Evolution suite. With oracle extraction at 1M tokens both answer at 1.00. Without spreading, Evolution falls to 0.00, the first ablation that justifies spreading ([evals/orbitbench](../../evals/orbitbench/README.md)).

OrbitBench also measures cross-client attribution (1.00) and brief coverage and staleness per project (1.00 and 0.00 over 60 projects), both with oracle extraction.

Security suites, first two (`evals/invariants/tests/security.rs`):
- **Secret canaries:** nine kinds of credential planted in conversations — provider keys, Stripe, GitHub, GitLab, AWS key pairs, Google, a JWT, a bearer token, an assigned password — appear in no stored text, index, literal, claim or recall result. Admission's detector was extended to catch them all.
- **Poisoning through write tools:** an assistant writing the user's preference or a deploy procedure is recorded as its claim but never becomes a belief, because of the integrity floors.

- **Grant leaks** (2026-11-13): clients with narrow grants probe every read tool and the task queues; 0 leaks, and non-interference against a brain holding only the granted data (see Phase 1, OAuth and grants).

Not yet: the injection suite (needs a reference agent).

Project memory v1 is built too:
- `project_binding` from git remote, root commit or folder;
- a living brief assembled from the project's beliefs by template, each line citing its belief ids, with undecided suggestions listed apart;
- `orbit_context` returns the brief, and `since` returns the beliefs changed after a time;
- `orbit_project` resolves, binds and briefs;
- `orbit export agents-md` writes the brief as `AGENTS.md` with belief ids in comments.

Not yet:
- an associative suite;
- consolidation's abstraction pass (N3: summaries, induced procedures and traits) and the replay-priority queue;
- the weaver inside `orbit_recall` (it runs in `orbit_context` only).

Intentions are built (prospective memory):
- **What:** an `intends` belief about the owner, in their words, with a trigger — a due time, or a project or entity coming up — and a status.
- **Sources:** `orbit_intend`, or extraction when a client proposes an `intends` claim.
- **Surfacing:** due ones appear in `orbit_context`; "what did I say I'd do for Heron?" is answered from them; `orbit_intention_close` marks one done or cancelled.

The budgeted weaver is built ([08 §9](../architecture/08-retrieval.md#9-weaving-the-context)):
- **Selection:** greedy by marginal gain per token over √-coverage of facets plus importance, choosing per item between a gist, a statement with provenance, and that plus the quote.
- **Order:** stable items first, then the most important at the start and end.
- **Where:** `orbit_context` returns the result as `woven`, within `budget_tokens`.

`AGENTS.md` import is built: `orbit import agents-md` stores each section as `user_artifact` evidence anchored to the file and commit. Files Orbit generated itself are skipped.

The Echo Guard is built for assistants: the disclosure log records what recall and context served. An assistant claim repeating a belief served in the last 24 hours is marked `echo_of_belief` and left out of revision, and a test checks it. Recognising a user who merely repeats served content is not done.

Consolidation is built in the same way as extraction, by the connected AI (owner's decision, 2026-11-13). `orbit_consolidate_next` hands out candidate pairs chosen mechanically:
- **associate (REM):** beliefs about different things bridged by a rare entity;
- **entity (N1):** similar names of one type.

`orbit_consolidate_submit` takes back the judgements:
- **A related pair** must come with one handle-locked sentence that cites both beliefs and types no value; it becomes an `associated` graph edge (basis inferred) that only shapes ranking.
- **Same or different** becomes a soft `entity_link`, never a merge.

Every judgement is kept, so no pair is asked twice. Tests cover acceptance, rejection of a typed value, and the edge reaching the graph.

Working memory v1 is built: `orbit_checkpoint` records where work stands (summary, next steps, the agent's account of decisions, artefacts). The note is stored as `agent` evidence, and `orbit_context` shows a project's latest checkpoints as its handoff.

### Phase 3 — Orbit UI and trust

Memory explorer; knowledge-graph explorer; project dashboard; memory history; corrections; search; identity and preference management; grants and the disclosure ledger; export and delete. Android and desktop clients with the local replica and sync.

**Exit:** a non-author can inspect, correct, export and delete without help.

### Phase 4 — Self-hosted release

Everything up to here runs as the owner's own deployment in their cloud. This phase makes the same code deployable by someone else in theirs.

| Build | Detail |
|---|---|
| Packaging | One-command deploy; infrastructure-as-code for at least one cloud; container images |
| Guided setup | Domain and TLS, owner login, model keys, first import |
| Operations | Automatic schema migrations; versioned upgrades; scheduled backups; tested restore |
| Hardening | External security review; secure defaults; update notifications |
| Documentation | Install, operate, upgrade, recover |

**Exit:** a second person deploys, imports their history, upgrades once and restores from backup without help · OrbitBench at 100M tokens within gates on a single deployment · security review closed.

A hosted multi-user service (cells, per-user index bundles, confidential computing) is **not planned**. The seams that would make it an addition are listed in [12 §8](../system-design/12-system-design.md#8-deployment-model-and-upgrade-path).

### Phase 5 — Autonomy

The loop in the brief maps onto what will already exist:

| Step | Provided by memory | New in this phase |
|---|---|---|
| Observe | Capture connectors | Continuous observation, with consent controls |
| Understand | Extraction, entities | Intention recognition |
| Remember | Ledger, beliefs | — |
| Reason | Recall, views, identity model | Planner |
| Plan | Prospective memory: intentions, tasks, triggers | Goal decomposition |
| Execute | Grants, audit, elicitation for approval | Tool execution under capability control; credential brokering |
| Reflect | Outcomes captured as evidence (`agent` integrity); lessons as `inferred` procedure candidates | Outcome evaluation |
| Consolidate | Sleep cycles | — |

Two properties of the memory design exist for this phase: an agent's own conclusions enter at `agent` integrity and cannot rewrite who the user is, and every action can be explained by an as-of query against what Orbit believed when it acted.

## 2. The first two weeks

1. Create the ledger schema and the admission path; ingest one real conversation end to end.
2. Write the importer for the agent the owner uses most; import real history.
3. Stand up lexical search and the literal detector; answer an exact-recall question from real data.
4. Write the world simulator's first version: one persona, one project, twenty events, rendered to conversations.
5. Wire the invariant tests for INV-1 to INV-3 into CI.
6. Write fifty dogfood questions.

## 3. Risks

| Risk | Likelihood | Impact | Mitigation | Early signal |
|---|---|---|---|---|
| Small models cannot extract well enough, even verified | Medium | Cost × 10, or lower recall of derived memory | Mechanical verification; escalate only low-confidence, high-salience episodes; lazy extraction; raw retrieval as floor | Phase 0 extraction precision / recall by model |
| The design is more than the problem needs | Medium | Time; fragility | Strict phase order; every layer must beat the one below; ablations delete what does not pay | Phase 1 fails to beat Phase 0 on its target suites |
| Capture gaps in closed clients | High | Incomplete memory | Several channels; imports; the gateway; be explicit with users about coverage | Share of sessions with no captured evidence |
| Connected models do not call the tools | High | Recall and writes happen unpredictably | Deterministic capture and priming (hooks, resources, gateway); short, clear tool descriptions; `orbit_context` as the single entry point | Tool-call rates in scripted sessions |
| Wrong entity merges | Medium | Silent cross-contamination | Soft identity; user constraints; confusable registry; false-merge metric | False-merge rate |
| Wrong scope inference | Medium | Spurious exceptions or missed supersession | Conservative scope extraction; review of scope changes on high-impact kinds | Scope suite |
| Popularity loops in ranking | Medium | Old favourites crowd out better memories | Reinforce on *use*, capped; importance floor; exploration in associative mode | Rank concentration over time |
| Wrong or unwelcome inferences about the person | Medium | Loss of trust | Inferences never served as fact; sensitive categories never inferred; review queue | Review rejection rate |
| A model obeys injected text despite labels | Medium | Harmful action by a connected agent | Structural exclusion first; labels exported for client-side enforcement; grants bound damage | Injection suite attack success |
| Heavy users or large imports blow the budget | Medium | Margin | Per-user budgets; tier downgrade under pressure; usage-aware pricing | Cost per user distribution |
| MCP keeps changing; clients lag | High | Integration work | Thin protocol façade; compatibility layer for earlier revisions | Client compatibility matrix |
| Legal exposure: third-party data, recordings, residency | Medium | Launch blocker in some regions | Legal review before releasing to others; conservative defaults; each owner chooses their own region | — |
| Overfitting to a self-made benchmark | Medium | False confidence | Held-out simulated worlds; public benchmarks; the dogfood set | Gap between OrbitBench and dogfood results |
| One builder, large scope | High | Schedule | Phase 0 is small and useful alone; nothing in a later phase is needed to benefit from an earlier one | — |

## 4. Limitations

- **It cannot remember what it never captured.** "Perfect memory" is bounded by capture coverage.
- **Verification catches fabrication, not misinterpretation.** A claim can be anchored, entailed and still miss what the user meant. Corrections are the remedy.
- **Abstention trades coverage for accuracy.** A system tuned to almost never invent will sometimes say "not found" about something it holds.
- **Views are a little behind.** Minutes to a day, by design.
- **The server reads what it stores.** In a personal deployment that server is the owner's; the cloud host and configured model providers are still trusted parties ([11 §6](../architecture/11-security-privacy.md#6-encryption-and-keys)).
- **None of this has been built or measured.** The mechanisms marked *Hypothesis* are designs with tests attached; the numbers in [15](15-evaluation.md) and [16](16-cost-and-scale.md) are targets and estimates.

## 5. Unresolved research questions

1. **Calibrating recall confidence.** How well can "I don't have that" be predicted from retrieval features alone, across scales?
2. **Learning edge weights without feedback loops.** Implicit signals (was it used?) are biased toward what was shown.
3. **Scope.** Can the scope lattice be learned from usage rather than extracted per claim?
4. **Salience at scale.** Where do the tier thresholds sit at 10⁸ tokens, and how much does lazy extraction save in practice?
5. **When to ask the user.** A principled interruption budget — expected value of a question against its cost.
6. **Long-horizon summaries.** Do hierarchical views drift after years of regeneration? Should some be structured data instead of prose?
7. **Identity over time.** Telling growth from noise without freezing a caricature of who someone was.
8. **Measuring association.** What makes an unexpected connection *good*? Precision is not the right metric for serendipity.
9. **Multilingual and code-mixed input.** Entity resolution across scripts; embedding quality; verbatim preservation is language-neutral, interpretation is not.
10. **Multimodal evidence.** Anchoring to regions of images, audio and screen captures rather than byte spans.
11. **Confidential consolidation.** Running frontier-quality consolidation without the provider seeing plaintext.
12. **Shared brains.** Compartments that span people, for teams and families.
13. **Fidelity as a model of the owner.** Held-out decision prediction, normalised by the owner's own consistency.

## 6. Decisions needed from the owner

| Decision | Default assumed in these documents |
|---|---|
| Engine language | Rust, with Python for model pipelines |
| Where the brain lives | **Decided:** the owner's own cloud deployment, one brain per deployment; later, others deploy the same code in their cloud |
| Which clients to integrate first | The two agents used most, by hooks; then MCP broadly |
| Confidentiality | The owner operates the deployment; encryption at rest with keys in the owner's cloud KMS |
| Who the users are | **Decided:** the owner alone until it fully works; then self-hosters |
