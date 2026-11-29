# Orbit

Orbit is a personal second brain you own. Use it to revisit what you’ve learned and decided, and share that context with the AI tools you choose. Each deployment runs one brain for its owner.

**Product Milestone 2** adds direct chat with Orbit. Orbit will act as an assistant that can draw on your memories, decisions, and project context.

The design is in [docs/](docs/README.md).

## Status

**Phase 0 (floor and yardstick):** built, with its evaluation harness (invariants and OrbitBench baselines). What remains needs the owner: the dogfood questions and daily use.

**Phase 1 (claims and beliefs), in progress.** Connected AIs extract claims through Orbit's tools, and Orbit verifies every quote before storing anything. Beliefs are versioned in time, and `orbit_recall` answers from them first. See `docs/validation/17-roadmap-risks.md` for what is built and what is not.

## Layout

| Path | What it is |
|---|---|
| `crates/orbit-core` | Shared types: typed ids, labels (integrity, basis, speech act…), scope, byte anchors, the ledger hash chain |
| `crates/orbit-ledger` | Admission (validation, secret redaction, labels) and the append-only evidence ledger; owns the migrations |
| `crates/orbit-import` | Parsers for agent transcripts on disk: Claude Code and Codex |
| `crates/orbit-embed` | Embedding spaces and providers (OpenRouter); the only crate that knows a model's name |
| `crates/orbit-index` | Raw indexing of new evidence: full-text vectors, literals (commands, paths, URLs, versions, code) and embeddings |
| `crates/orbit-memory` | Claims and beliefs: episodes and salience tiers, the extraction queue for connected AIs, verified intake, bitemporal revision, belief lookup, remember and correct |
| `crates/orbit-graph` | The per-brain graph, projected from PostgreSQL into memory, and Typed Spreading Activation over it |
| `crates/orbit-recall` | Recall: the slot channel over beliefs with the grounding gate; search by meaning and by words over raw evidence; byte-exact literal lookup |
| `crates/orbit-auth` | OAuth 2.1 and grants: scopes, grants and their data mask, client registration (Client ID Metadata Documents, pre-registration), opaque tokens, PKCE, the token store |
| `crates/orbit-server` | The engine: REST for the owner, MCP for clients under their grants, the OAuth authorization server and consent page, background indexing |
| `crates/orbit-cli` | The `orbit` command: import, capture hooks, project binding, `AGENTS.md` export, `orbit grant` |
| `crates/orbit-formation` | Phase 1: deterministic formation logic (segmentation, salience, literals, handle templates, anchor-verified claims) |
| `crates/orbit-revision` | Phase 1: belief revision (Scope-Before-Supersede, slot replay, assessment) |
| `migrations/` | PostgreSQL schema, applied at start-up |
| `evals/` | The embedding benchmark; the evaluation harness goes here |

## Run it

Needs Rust and Docker.

```bash
make db
```

```bash
cp .env.example .env
```

Fill in `ORBIT_TENANT_ID` (`uuidgen`) and `ORBIT_TOKEN` (`openssl rand -hex 32`, the owner key) in `.env`. Beyond localhost, set `ORBIT_PUBLIC_URL` to the HTTPS origin clients use: it is the OAuth issuer, and tokens are bound to `<ORBIT_PUBLIC_URL>/mcp`. For search by meaning, also set `OPENROUTER_API_KEY`; without it, search is by words only. Then:

```bash
make run
```

## Back up or move your brain

Sign in and open **Backups → Download backup** to save a PostgreSQL archive. You can take a backup during normal use. The archive contains private memory. Store it securely and keep the displayed `ORBIT_TENANT_ID` alongside it. Store deployment secrets separately. `make run` uses the PostgreSQL tools in the local Compose service. Other deployments need `pg_dump` on the server and a database login that can dump all Orbit tables.

For a move, select **Pause writes** before taking your final backup. Orbit lets in-flight memory changes finish, then pauses new changes and indexing while browsing and search remain available. The pause survives a restart on the source. **Resume writes** turns ingestion and indexing back on. Retry any imports or capture that failed during the pause.

Restore the downloaded archive into an empty PostgreSQL 18 database with pgvector while the destination Orbit server is stopped. On a new PostgreSQL cluster, create the restricted role with `CREATE ROLE orbit_client NOLOGIN NOBYPASSRLS;`, then grant membership to the destination Orbit database login, for example `GRANT orbit_client TO orbit;`. Restore as the destination database owner to keep the archive’s table privileges, using `pg_restore --exit-on-error --single-transaction --no-owner --dbname=orbit orbit-backup.dump` with the destination connection settings. Start Orbit with the saved tenant ID. The restored instance starts with writes active. If the public URL changes, reconnect your MCP clients to the new address.

## Import your history

With the server running, in another terminal:

```bash
make import
```

This reads `~/.claude/projects` and `~/.codex/sessions`. Re-running it only adds what is new. What is left out is reported, never dropped silently:

- **subagent transcripts:** assistant-to-assistant work, not your conversation;
- **tool output over 16 KiB:** skipped rather than cut, because evidence is never truncated;
- **non-conversation records:** settings, usage, reasoning.

Who said what is kept:

- **Your typed words:** marked `user_direct`.
- **Assistant text and tool calls:** marked `agent`.
- **Client-injected text:** stored as `system`, not as yours. In Codex, only the first block of a user message counts as typed; the rest is client context.

## Capture sessions live

Instead of re-running the import, Claude Code can send each turn as it finishes. Add a `Stop` hook to `~/.claude/settings.json` that runs `orbit hook claude-code`, with `ORBIT_URL` and `ORBIT_TOKEN` in its environment:

```json
{ "hooks": { "Stop": [ { "hooks": [ { "type": "command", "command": "orbit hook claude-code" } ] } ] } }
```

The hook reads the transcript Claude Code names and stores only new turns. A failure is printed and never blocks the agent. For Codex, run `make import` on a schedule for now.

## Projects

In a repository, bind it once, then write its brief as `AGENTS.md` whenever you like:

```bash
orbit project bind Orbit
```

```bash
orbit export agents-md
```

The file is generated from Orbit's beliefs, with their ids in comments. Orbit stays the record: correct a memory through Orbit, not by editing the file.

To go the other way, import a hand-written `AGENTS.md` or `CLAUDE.md` as your own artefact, to be learned from like a conversation:

```bash
orbit import agents-md CLAUDE.md
```

Other files in a repository you control — a manifest, a lockfile, a config — are imported as what the repository shows rather than what you said. Beliefs from them carry the basis `observed`:

```bash
orbit import artifact Cargo.toml docker-compose.yml
```

## Your memory in the browser

With the server running, open `/ui` (locally <http://127.0.0.1:8787/ui>) and sign in once with the owner key. From there you can:
- see what Orbit holds about you and each project;
- ask it a question and see what recall answers;
- open any belief down to the claims behind it and the exact words they quote;
- confirm, correct or retract a belief;
- work the review queue, where inferences wait for you.
- open **Brain** (`/ui/brain`): every current memory drawn as a graph (things as nodes, beliefs as links coloured by where they came from), with the high-level points about your memory beside it. Hover a link to read it, click it to open the belief, click a node to see everything around it, and filter by basis.

What you write there is stored as your own words (`user_direct`), so it outranks anything an AI relayed, and confirming an inference makes it `stated`. The pages run no scripts. The session cookie lasts 12 hours and ends when the server restarts.

Open **Settings → Embeddings** to pick a model and vector size, or choose **Off** for keyword and exact lookup. Orbit builds each model-and-size combination in its own pgvector space. Keyword and exact lookup stay available during indexing, and switching back can reuse an earlier index. Your selection survives a restart. OpenRouter requires an API key in the server configuration.

For fully local embeddings, place `tokenizer.json` and `onnx/model_quantized.onnx` with its `onnx/model_quantized.onnx_data` weights from the [EmbeddingGemma 2 ONNX export](https://huggingface.co/onnx-community/embeddinggemma-2-ONNX/tree/main) under `models/embeddinggemma-2`, or set `ORBIT_GEMMA_DIR` to an absolute model directory. Orbit loads the text encoder on demand. With the files installed, Gemma at 768 dimensions is the default for a brain with no saved embedding preference. The settings page also offers 512, 256, and 128 dimensions.

## Connect an AI client

The MCP endpoint is `http://127.0.0.1:8787/mcp` (or `ORBIT_PUBLIC_URL` + `/mcp`). Every client connects under a **grant**: which tools it may call (scopes), which projects it may see, whether it sees memory that belongs to no project, a sensitivity ceiling, and an expiry. The owner key (`ORBIT_TOKEN`) is for REST, the CLI and hooks; MCP refuses it.

If you started Orbit with `make run`, sign in at [Orbit](http://127.0.0.1:8787/ui) and open **Connected clients**. Choose your clients, review the configuration files, and apply setup. You can also see and revoke active grants from this screen.

Browser setup writes configuration on the machine running Orbit. It is available when Orbit listens on loopback, the browser opens that same origin, and the server has an absolute `ORBIT_SETUP_BIN` path to the local Orbit CLI. `make run` supplies that path. On a remote deployment, the screen generates a command to run on the client machine.

From a terminal, `make setup` opens the client selection. Restart the selected clients after setup. For a remote deployment, set `ORBIT_URL` to its configured `ORBIT_PUBLIC_URL` before running setup.

Setup registers Claude Code and Codex as OAuth clients. Choose **Authenticate** for Orbit in the client's MCP settings when prompted, then approve the grant in your browser. On the command line, use `claude mcp login orbit` or `codex mcp login orbit`.

Claude Desktop, Cursor, Gemini CLI, Antigravity, OpenCode, VS Code, and Copilot CLI each get their own static token. By default these grants have read-only access to general memory up to work sensitivity. Claude Desktop launches the Orbit CLI at the path used to run setup, so use an installed binary if you intend to remove the build directory.

With `ORBIT_TOKEN` in the environment, you can also select clients explicitly. `--dry-run` previews changes without contacting the server. To apply without a prompt, replace it with `--yes`.

```bash
orbit setup --client claude-code --client codex --dry-run
orbit setup --client cursor --profile coding-agent --project Orbit --yes
```

Static grants expire after 90 days by default. To replace one, revoke it with `orbit grant revoke`, remove the client's `orbit` entry, and rerun setup. Setup preserves other MCP entries and refuses to replace an existing Orbit entry with different settings.

### Manual setup

**Clients that can do OAuth** find Orbit's authorization server from the `401` challenge, and the owner approves them on Orbit's consent page with the owner key. Orbit accepts clients that publish a Client ID Metadata Document (an `https` `client_id`), and clients the owner registers by hand:

```bash
curl -H "Authorization: Bearer $ORBIT_TOKEN" -H "Content-Type: application/json" \
  -d '{"client_id":"my-client","client_name":"My client","redirect_uris":["http://127.0.0.1/callback"]}' \
  http://127.0.0.1:8787/v1/clients
```

**Clients that cannot do OAuth** get a static token. For Claude Code working on one project:

```bash
orbit grant create claude-code --profile coding-agent --project Orbit
```

```bash
claude mcp add --transport http orbit http://127.0.0.1:8787/mcp --header "Authorization: Bearer <token>"
```

`orbit grant list` shows every grant; `orbit grant revoke gr_…` ends one at once. Profiles: `coding-agent` (all tools; the chosen projects and general memory up to `work`), `read-only` (context, recall, exact, project), `full` (everything, every project, up to `sensitive`).

Tools:

Read:
- **`orbit_context`:** start here. Your standing preferences, the project's living brief (from its git remote, root commit, folder or name), the last handoff, due intentions, and the current beliefs about what the task names. It also returns `woven`: all of that, chosen to fit `budget_tokens`, ready to place in a prompt. Pass `since` to get only what changed.
- **`orbit_recall`:** beliefs that answer the question, with your words behind each, then related conversation. Status `grounded` means a stored belief answers it; `partial` means only related conversation was found, or something was discussed but never decided.
- **`orbit_exact`:** a command, path, URL, version or code block, byte for byte, or `not_found`.
- **`orbit_timeline`:** every version of the beliefs about something, oldest first.

Write (additive; nothing a client can call deletes anything):
- **`orbit_remember`** and **`orbit_correct`**.
- **`orbit_project`:** resolve or bind a repository to a project, or get its brief as `AGENTS.md`.
- **`orbit_checkpoint`:** record where work stands. The next agent on the project sees it in `orbit_context`.
- **`orbit_intend`** and **`orbit_intention_close`:** something you said you'd do, brought up when its project, person or due time comes up.
- **`orbit_extract_next`** and **`orbit_extract_submit`:** the connected AI reads one unprocessed episode (the most salient waiting one first) and proposes claims, and Orbit verifies every quote byte for byte before storing them. It can also report where the topic changed.
- **`orbit_consolidate_next`** and **`orbit_consolidate_submit`:** the connected AI judges which memories connect, which names mean the same thing, and whether a choice you keep making is a tendency. Validated links only shape ranking; a tendency becomes an `inferred` belief that waits in the review queue and is never served as fact until you confirm it.

REST equivalents live under `/v1/` (`context`, `recall`, `recall/exact`, `timeline`, `project`, `checkpoint`, `intend`, `intention/close`, `remember`, `correct`, `extract/next`, `extract/submit`, `consolidate/next`, `consolidate/submit`), with the owner key; they read as the owner. Grants and clients: `GET/POST /v1/grants`, `DELETE /v1/grants/{id}`, `GET/POST /v1/clients`, `GET /v1/projects`.

## Test

Unit tests need nothing:

```bash
make test
```

Database tests need `make db` and a `.env`:

```bash
make test-db
```

`make check` runs formatting, lints and unit tests, as CI does.
