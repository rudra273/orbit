# Orbit

A persistent memory that belongs to one person and is shared by every AI they use.
One brain per deployment, running in its owner's cloud.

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
| `crates/orbit-memory` | Claims and beliefs: the extraction queue for connected AIs, verified intake, bitemporal revision, belief lookup, remember and correct |
| `crates/orbit-graph` | The per-brain graph, projected from PostgreSQL into memory, and Typed Spreading Activation over it |
| `crates/orbit-recall` | Recall: the slot channel over beliefs with the grounding gate; search by meaning and by words over raw evidence; byte-exact literal lookup |
| `crates/orbit-server` | The engine: ingest, recall and exact over REST; `orbit_recall` and `orbit_exact` over MCP; background indexing |
| `crates/orbit-cli` | The `orbit` command: `orbit import claude-code`, `orbit import codex` |
| `crates/orbit-formation` | Phase 1: deterministic checks on model output (literals, handle templates, anchor-verified claims) |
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

Fill in `ORBIT_TENANT_ID` (`uuidgen`) and `ORBIT_TOKEN` (`openssl rand -hex 32`) in `.env`. For search by meaning, also set `OPENROUTER_API_KEY`; without it, search is by words only. Then:

```bash
make run
```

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

## Connect an AI client

The MCP endpoint is `http://127.0.0.1:8787/mcp`, with the token as a bearer header. For Claude Code:

```bash
claude mcp add --transport http orbit http://127.0.0.1:8787/mcp --header "Authorization: Bearer $ORBIT_TOKEN"
```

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
- **`orbit_extract_next`** and **`orbit_extract_submit`:** the connected AI reads unprocessed conversation and proposes claims, and Orbit verifies every quote byte for byte before storing them.
- **`orbit_consolidate_next`** and **`orbit_consolidate_submit`:** the connected AI judges which memories connect and which names mean the same thing. Validated links only shape ranking.

REST equivalents live under `/v1/` (`context`, `recall`, `recall/exact`, `timeline`, `project`, `checkpoint`, `intend`, `intention/close`, `remember`, `correct`, `extract/next`, `extract/submit`, `consolidate/next`, `consolidate/submit`).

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
