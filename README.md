# Orbit

Orbit is a personal second brain you own. Use it to revisit what you’ve learned and decided, and share that context with the AI tools you choose. Each deployment runs one brain for its owner.

**Product Milestone 2** adds [direct chat with Orbit](#chat-with-orbit). Ask about a project, revisit a decision or plan your next step with Ollama or OpenRouter.

Use [My Mac over Tailscale](#my-mac-over-tailscale) to check Mac health and answer Codex approvals from your phone.

The design is in [docs/](docs/README.md).

Use [Activity](#activity-and-cleanup) for Mac resources and [Prompt Pad](#prompt-pad) to prepare a task with project memory. See the [implementation notes](docs/validation/18-activity-plan.md) for coverage and remaining validation.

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

To rehearse a restore on a local Docker engine, run `python3 evals/invariants/restore/verify.py orbit-backup.dump "$ORBIT_TENANT_ID"` with a trusted UI backup and the local `pgvector/pgvector:pg18-trixie` image. The check uses an isolated container with temporary in-memory storage. Allow enough RAM for the expanded database. It checks for sources in the selected tenant, evidence hashes, failed migrations and excluded owner state. Compare the printed counts with the source. This does not test application sign-in or AI access.

For a move, open **Settings → Backups** and select **Pause changes** before taking your final backup. Orbit lets in-flight memory changes finish, then pauses new changes and indexing while browsing and search remain available. The pause survives a restart on the source. **Resume changes** turns ingestion and indexing back on. Retry any imports or capture that failed during the pause.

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

In **Settings → Projects**, save the comma-separated Compose service names for an enabled project and select **Review Docker services**. Orbit matches existing containers by exact project folder and service. Confirm one start or graceful stop within 60 seconds after review. Starting executes the existing entrypoint. A stop sends TERM only, so check the state again if shutdown is slow or a restart policy applies. Finish active agent runs first.

Project memory summaries quote visible user turns from up to four recent episodes. Each excerpt carries a date and evidence handle. Connected clients should submit consolidation judgments under the same client name within 15 minutes. After expiry, request fresh work.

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
- open **Memory → Map** (`/ui/brain`): every current memory drawn as a graph (things as nodes, beliefs as links coloured by where they came from), with the high-level points about your memory beside it. Hover a link to read it, click it to open the belief, click a node to see everything around it, and filter by basis.

What you write there is stored as your own words (`user_direct`), so it outranks anything an AI relayed, and confirming an inference makes it `stated`. Pages that need a script load it from Orbit itself, bound to a one-time nonce. Memory pages have none.

Orbit follows your device’s light or dark mode. To choose one yourself, open **Settings → Appearance**. Each device keeps its own choice.

### Owner sign-in

Open **Settings → Security and devices** at `/ui/settings/security`. Keep `ORBIT_TOKEN` in your private `.env` for local recovery and existing CLI integrations. Recovery requires a direct loopback connection. On the Mac use <http://127.0.0.1:8787/ui/login> for initial setup. Only use the private HTTPS address for remote access. If deploying behind a proxy, preserve the original public Host and set forwarding headers.

- Start with `make mobile`. On the Mac choose **Set up this Mac** on the sign-in page. Use your owner key once if prompted, choose **Continue to passkey**, then **Create passkey** and confirm with your device lock. Orbit signs you in on its private HTTPS address. Bookmark that HTTPS address on both devices. Use a current browser with WebAuthn JSON support.
- You can also set a password of 15–256 characters. Orbit stores an Argon2id hash. No username is required. Changing or removing the password revokes other password sessions.
- Remembered browser sessions last 30 days by default. Set 1–90 days for future sign-ins. Unchecked sessions last 12 hours. Session hashes live in PostgreSQL and survive restarts. Sign out browsers under **Signed-in devices**. Lost a device? Also remove its passkey and change any password saved there. Synced passkeys can be shared across devices.
- Credential changes, pairing, backups, client setup and write grants require a sign-in within five minutes. Verify again and retry the action. UI backups omit owner authentication data. After restoring to a new database, set up access again with the local owner key.

Open **Settings → Memory search** to pick a model and vector size, or choose **Off** for keyword and exact lookup. Orbit builds each model-and-size combination in its own pgvector space. Keyword and exact lookup stay available during indexing, and switching back can reuse an earlier index. Your selection survives a restart. OpenRouter requires an API key in the server configuration.

For fully local embeddings, place `tokenizer.json` and `onnx/model_quantized.onnx` with its `onnx/model_quantized.onnx_data` weights from the [EmbeddingGemma 2 ONNX export](https://huggingface.co/onnx-community/embeddinggemma-2-ONNX/tree/main) under `models/embeddinggemma-2`, or set `ORBIT_GEMMA_DIR` to an absolute model directory. Orbit loads the text encoder on demand. With the files installed, Gemma at 768 dimensions is the default for a brain with no saved embedding preference. The settings page also offers 512, 256, and 128 dimensions.

## First steps

After you sign in, Home lists what is left to set up: connect an AI app, choose agent folders and set up your phone. **Skip** hides a step for good on this brain; everything stays available in **Settings**. The list disappears once each step is done or skipped.

When a phone or browser cannot reach the Mac, Orbit shows its own offline page and keeps trying. This needs the private HTTPS address (or `localhost`) and one earlier visit to **Settings → Phone access** or **Notifications** on that device; pairing a phone opens the first one for you. Only that page and the stylesheet are stored on the device, never your memories.

## Connect an AI client

The MCP endpoint is `http://127.0.0.1:8787/mcp` (or `ORBIT_PUBLIC_URL` + `/mcp`). Every client connects under a **grant**: which tools it may call (scopes), which projects it may see, whether it sees memory that belongs to no project, a sensitivity ceiling, and an expiry. The owner key (`ORBIT_TOKEN`) is for REST, the CLI and hooks; MCP refuses it.

If you started Orbit with `make run`, sign in at [Orbit](http://127.0.0.1:8787/ui) and open **Settings → Connected apps**. Choose your clients, review the configuration files, and apply setup. Under **Apps with access**, choose **Allow changes**, **Make read-only**, or **Remove access**. Changes apply on the next request with the same credential. Project selection, general memory, sensitivity and expiry stay unchanged. Write access includes correction and learning when the client requested those scopes.

On the Mac, open [Connected clients](http://127.0.0.1:8787/ui/clients). For an existing Claude Code grant, **Connect Claude Code directly** installs a scoped token in the managed Orbit entry in `~/.claude.json`. This keeps the same permissions and expiry. Revoking the grant invalidates both the direct token and any remaining OAuth credentials. For a new connection, select Claude Code alone, choose **Direct access**, review the permissions and apply. Reconnect Orbit in Claude Code or open a new session. Keep the configuration file private.

The client list groups completed sign-ins by client ID, with a shared entry for Antigravity’s built-in token and browser configurations. Expand an app to manage each session by its grant ID. **Connected** means a credential is valid or renewable. Last activity shows the latest token issuance or authenticated MCP request, recorded at most once a minute for requests. Incomplete OAuth approvals stay hidden. Orbit checks every minute and revokes abandoned approvals at least two minutes old once their codes expire.

For **Antigravity**, keep your existing token and edit its grant above, or select **Antigravity**, keep its sign-in **In the browser**, then **Review setup → Apply setup**. This replaces a matching local Orbit header with the server URL alone. Restart Antigravity, choose **Authenticate**, and review permissions in Orbit. Remove the previous saved key under **Apps with access** once the new connection works. The CLI equivalent is `orbit setup --client antigravity --antigravity-oauth`.

Other OAuth apps can start with just the MCP URL if they support public dynamic registration and PKCE S256. Orbit shows the callback host and asks for approval before granting access. Check the host because dynamically registered names are supplied by the app. Orbit reuses your signed-in session when available. If a scope was never requested, reconnect from the app with the necessary scopes. For older OAuth grants, Orbit uses the original granted scopes as the limit.

Browser setup writes configuration on the machine running Orbit. It is available when Orbit listens on loopback, the browser opens that same origin, and the server has an absolute `ORBIT_SETUP_BIN` path to the local Orbit CLI. `make run` supplies that path. On a remote deployment, the screen generates a command to run on the client machine.

From a terminal, `make setup` opens the client selection. Restart the selected clients after setup. For a remote deployment, set `ORBIT_URL` to its configured `ORBIT_PUBLIC_URL` before running setup.

Setup registers Claude Code and Codex as OAuth clients. Choose **Authenticate** for Orbit in the client's MCP settings when prompted, then approve the grant in your browser. On the command line, use `claude mcp login orbit` or `codex mcp login orbit`.

Claude Desktop, Cursor, Gemini CLI, OpenCode, VS Code, Copilot CLI and Antigravity in token mode each get their own static token. By default these grants have read-only access to general memory up to work sensitivity. Claude Desktop launches the Orbit CLI at the path used to run setup, so use an installed binary if you intend to remove the build directory.

With `ORBIT_TOKEN` in the environment, you can also select clients explicitly. `--dry-run` previews changes without contacting the server. To apply without a prompt, replace it with `--yes`.

```bash
orbit setup --client claude-code --client codex --dry-run
orbit setup --client cursor --profile coding-agent --project Orbit --yes
```

Static grants expire after 90 days by default. To reconnect after revocation or expiry, select the token client, check **Replace saved tokens**, and review setup (CLI flag `--replace-static`). Orbit preserves other servers and refuses to replace custom settings or a different URL.

### Manual setup

**Clients that can do OAuth** find Orbit's authorization server from the `401` challenge, and the owner approves them on Orbit's consent page after signing in. Orbit accepts clients that publish a Client ID Metadata Document (an `https` `client_id`), and clients the owner registers by hand:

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

## Chat with Orbit

1. Choose a provider. For OpenRouter, set `OPENROUTER_API_KEY` in `.env` and optionally set `ORBIT_OPENROUTER_CHAT_MODEL` to add another model ID. For local chat, start Ollama on the machine running Orbit. Use `ollama list` to find an installed local chat model. Orbit defaults to `gemma4:12b-mlx`. To use a different installed model, set `ORBIT_CHAT_MODEL` in `.env` to its exact name.
2. Start or restart Orbit with `make run`. Sign in as the owner and open **Chat** at [localhost:8787/ui/chat](http://localhost:8787/ui/chat). Mobile workspace pairing also enables Chat.
3. Select a project for the conversation or leave **Any project** on to use the names in each question. Ask “Which database did we choose for Heron?” using your own project name. Open **How this was answered** under a reply to see what Orbit retrieved and follow belief links to the underlying evidence. Project selection guides retrieval across your brain and does not restrict access to other projects.

Choose **Model** beside Send. OpenRouter options include GPT-6 Luna, Claude Haiku 5.5, Meta Muse Ember 1.1 (free), Gemini 4 Hydrogen and GPT-4.1 Mini. New chats start on Ollama. Each conversation remembers the model of its last successful reply. You can switch before sending any message. A failed request leaves the draft editable and never switches providers automatically.

Chat retrieves memories locally without hosted embeddings. Ollama runs on `127.0.0.1:11434`. Choosing OpenRouter sends the question, project context, retrieved memories and excerpts from up to five previous exchanges (including local ones) to OpenRouter and its model provider. Charges may apply. Start a new chat to exclude previous exchanges.

Send shows **Thinking** while Orbit fetches context and waits for the model. Both providers stream Markdown into the reply as it arrives. A failed stream restores your draft. Without JavaScript, Send waits for the complete reply.

PostgreSQL stores completed chats and their retrieved excerpts separately from long-term memory. They are included in backups. Chat cannot run commands or add beliefs. Each message accepts up to 4,000 characters and each chat holds up to 60 replies. Use **New chat** to start fresh or **Delete chat** to remove a conversation from the live database. Earlier backups retain their copies.

## Prompt Pad

Open [Prompt Pad](http://127.0.0.1:8787/ui/pad) with a full owner session. It is one tap from the navigation (in the sidebar, or under **More** on a phone), and also under **Agents → a task → ⋮ → Write a handoff**, and **Improve prompt** in the task composer does the same job in place. Select an existing memory project to preview its brief, open intentions, latest checkpoints and recent episode excerpts. You can edit the context or remove it before generation. Choose **No project memory** to work from a draft alone. Project settings can link an agent folder to a memory project. Check the destination when several folders belong to one project.

1. Enter rough notes and choose Improve prompt, Correct English, Plan implementation, Write handoff or Review Mac activity.
2. Pick local Ollama or a configured OpenRouter model. A hosted request requires approval each time. It shares the project name, draft and edited context. Check for secrets before sharing. Orbit uses the same model configuration as Chat.
3. Edit the result, copy it or open it in Agents. Review the selected folder, provider and permissions before starting a task. Opening the composer does not run it. Drafts and results are transient. **Save handoff to memory** records the reviewed output as an agent checkpoint after confirmation.

**Saved prompts and templates** provides feature, debugging and daily briefing drafts. Select a memory project, review its context and choose **Daily briefing** to prepare an on-demand summary. Generation still requires a separate click. **Save draft** stores a local copy under the selected project, with a separate list for drafts without a project. **Show saved prompts** lets you reuse, favorite or delete entries. The local library holds up to 500 explicitly saved prompts. It lives outside Brain backups in the account's Orbit configuration directory. Review for secrets before saving.

From an enabled agent conversation, **Prompt Pad & handoff** uses the title, the latest turn’s reported file changes, recognized check commands and their statuses, and the last agent reply. Command events omit arguments. Agent replies may contain sensitive text. Review the draft before sharing. Check events depend on provider support and a completed command alone does not establish test coverage.

Refresh Activity before opening a handoff to include observed TCP listeners for the project folder. Measurements expire after 330 seconds. A listener in the same folder might belong to other work. **Review without AI** opens an editable copy that you can copy, transfer to Agents or explicitly save to the selected memory project without sending it to a model.

## Activity and cleanup

Open [Activity](http://127.0.0.1:8787/ui/activity) or choose **Mac → Activity**. Use a full owner session. Limited My Mac pairings cannot inspect this inventory. **Refresh** makes one local measurement. **Enable** starts the server's five-minute sampler, including when the browser is closed. It does not wake the Mac. By default restarting Orbit pauses collection and clears samples. **Resume after restart** opts into storing up to 288 host readings locally and restarting checks whenever Orbit starts. The macOS LaunchAgent runs Orbit at login when installed. **Pause** removes the saved history and disables automatic resumption. Process details, per-turn metrics and names stay out of the activity archive. **Clear history** pauses collection and removes snapshots. No GitHub Actions or model calls run on a timer.

- The daily report and charts use up to 288 scheduled checks over 24 hours. Gaps and short tasks can be missed. Alerts use existing Agents Web Push subscriptions and require two consecutive elevated memory pressure readings. Two normal readings rearm alerts. Unavailable pressure readings cannot trigger alerts.
- Inspect active turns, CPU, estimated RAM, compressed memory, swap, thermals and listening TCP ports. Some counters may be unavailable. Process RSS includes shared pages. Per-process CPU uses 100% per core. Agent totals walk visible descendants of a verified root. A quiet turn is a reason to inspect progress.
- Group local owner processes by TTY or enabled project, including detached processes, or filter by port. Orbit checks working folders for attribution without exposing them in the inventory. No shell history, argument strings, environment, terminal output or remote SSH jobs are collected.
- **History** shows sampled RAM, CPU, swap, compressed RAM and temperature. Choose an active run to see its attributed RSS or CPU. Missing measurements leave gaps.
- **Ask Orbit** opens an editable report in Prompt Pad. Review project context, sample age and service dependencies. Suggestions are advisory. **Keep today** hides a suggestion for 24 hours and **Later** for 30 minutes, subject to new samples. Protection rules persist in the per-tenant activity settings file beside agent preferences. Outside enabled projects they apply by executable name.
- Use the task's existing Stop for managed turns. Activity allows individual termination requests for eligible standalone development workers without visible children while no managed task is active. Reconfirm within one minute. A fresh check validates the worker before requesting termination. Unsaved work can be lost. The last 50 approval outcomes remain in server memory. The older My Mac panel also blocks stops during agent work and conservatively respects protected executable names.

For connected clients, link folders in **Projects** and explicitly enable read-only agent metrics when granting OAuth access with `orbit:activity`. Default profiles exclude this scope. The `orbit_activity` tool returns only recent measurements for currently running, linked turns in allowed projects at work sensitivity. It cannot enumerate unrelated processes, return host totals or stop jobs.

## Control coding agents from Orbit

In new or resumed Codex, Claude Code, and Antigravity chats, choose **＋ Image**, use **Camera** on mobile, or paste a screenshot into the prompt. Tap a preview to remove it. Sending images without text asks for a description. Attach up to five images. The browser converts supported raster files up to 25 MB each to JPEG, up to 2048 pixels on the longest edge and 5 MB each after conversion.

Orbit handles attachments in memory and releases the image buffers after writing to the agent or on failure. It saves the prompt and attachment count in the conversation. The browser clears previews after submitting or leaving the page. The agent CLI and provider may store images in their own histories. To limit memory use, Orbit accepts two concurrent image uploads through handoff. Text-only turns remain available.

New Codex chats receive a Codex project assignment when the local Codex app server reports exactly one project with the selected folder as a root. Resuming a chat preserves its thread and project. If no unique match is available, Orbit still uses the selected working directory and leaves sidebar placement to Codex. If a conversation is missing from the desktop sidebar, use **Open on Mac** in its Orbit chat to open the original thread directly.

Install the agents you want on the Mac and sign in there. Orbit uses each CLI’s local account. Select an agent when starting a task. Follow-ups retain the agent, project and mode. Conversations from before the agent picker open as Codex.

| Agent | Mac setup | Available modes |
|---|---|---|
| Codex | `codex login` | Read only or Can edit files (workspace write) using the Codex sandbox |
| Claude Code | `claude auth login` | Read only limits tools to Read, Glob and Grep. Review edits adds Edit, Write and Bash with manual permissions. Orbit uses restricted mode without external MCP servers. |
| Antigravity | `~/.local/bin/agy login` or `agy login` | Review uses the default ACP permission policy. Accept edits allows workspace file edits automatically. Both use terminal sandboxing and honor configured CLI permission rules. Review does not guarantee read-only access. |

The server looks for executables on its PATH and also checks `~/.local/bin/agy`. Tested CLI versions include Codex 0.171.0, Claude Code 2.1.284 and Antigravity 1.6.2.

### Manage projects

Open **Settings → Agent folders**. Under **Found on this Mac**, check the trusted repositories to enable and choose **Add selected folders**. With no folder set up yet, the Agents page offers the same list. The list includes direct Git folders under `~/projects` that are not already enabled. Orbit validates the full selection before saving. The batch enables all three agents with Codex in read-only mode by default. Use **Manage** to change those settings or **Add a folder** for an individual folder with a custom name, allowed agents, default agent and starting mode. Save after signing in or verifying within five minutes. Mobile registration accepts folders beneath `~/projects` and suggests immediate Git repositories. Open Orbit directly on the Mac to add other folders. The project selection refers to the agent’s working directory, independent of memory search.

Changes apply without restarting. Settings are stored locally under `~/.config/orbit/agents/`. Removing a project disables launches and follow-ups for that folder and preserves files and past conversations. Finish its running tasks first. The optional colon-separated `ORBIT_CODEX_PROJECTS` variable still supplies initial folders on startup. A folder removed in the UI stays disabled across restarts until you add it again.

### Queue and project services

Use **Queue** on a new text task to start it automatically once conflicting writers finish. Orbit rechecks permissions and the project folder before dispatch. Cancel from the task list. Pending tasks are held in memory and disappear on server restart. Attachments and follow-ups use normal Send.

In **Settings → Agent folders**, set a RAM limit in MiB per folder. Zero means never alert. Activity sums visible process RSS attributed to each project. Shared pages can inflate this estimate. Enable alerts and subscribe to notifications to receive a generic warning after two consecutive over-budget readings. A sustained growth hint requires three successive increases totaling at least 256 MiB for the same tracked process. It is a reason to investigate and cannot establish a leak.

Agents shows the latest numeric usage reported by the provider when available. Codex thread totals and turn-level counts are labeled separately. Claude cost appears only when its result supplies USD. Missing data is left blank. These figures are partial and should not be summed as an invoice.

In **Projects**, set comma-separated development service names. **Prepare startup** creates an editable request for the selected agent to inspect the project and propose commands. **Review shutdown** opens Activity filtered to the project. Review each job individually.

### Manage concurrent tasks

Use **Agents** from a full owner session over [Tailscale](#my-mac-over-tailscale). A limited My Mac pairing cannot start or view these conversations.

1. Choose **New task**, an agent, a project and a mode. Only enable trusted repositories. All signed-in owners can use the configured agents. A project selects the working directory and may not limit all file reads or connected tools.
2. Send an instruction. You can close the page and return on another device. Open the running task to follow messages, commands and files. Review requests before choosing **Approve** or **Deny**. Command and file decisions are single-use. A Codex permission grant lasts for the current turn. Orbit never selects permanent approval options. Approvals may expand sandbox access. Existing Codex hooks can also intercept requests separately, including the optional My Mac hook.
3. Use **Stop** to interrupt a running turn. This does not undo edits. After the turn ends, send a follow-up in the same conversation. Orbit resumes the stored thread with its original agent, project and mode.

Start a second task while the first runs. **Agents** lists every running task, and a filter shows one agent at a time. Each conversation has independent progress, decisions and Stop. One turn can run per conversation. Multiple read-only tasks may share a folder. Orbit reserves one writer per folder, including nested folders, until the turn finishes. Antigravity Review and approved Codex escalations count as writers because they can change files. These checks coordinate Orbit tasks and do not protect against external processes.

On your phone, open Orbit over private HTTPS. On iPhone or iPad with iOS/iPadOS 16.4 or later, use **Share → Add to Home Screen** and launch Orbit from its icon. In **Settings → Notifications**, choose **Turn on**, allow the browser prompt, then **Send test**. Android users can use Chrome.

Notifications cover approval requests, completion, failure, timeout and restart interruptions. Tapping an alert opens the task and requires an owner session to act. Manual stops are silent. Orbit sends encrypted Web Push through the browser vendor. Alerts contain an agent name, status and opaque task and turn IDs. The push provider sees the Orbit origin and delivery metadata. No prompt, path, image or approval text is included. Device subscriptions and the signing key persist in a private per-tenant push file under `~/.config/orbit/agents/`. Use **Turn off** on each device before signing out of a shared device. Signing out alone does not unsubscribe it. Delivery is best effort. The Mac needs internet access and queued alerts can be lost on restart.

Each turn has a one-hour limit. Keep the service and Mac awake. Orbit checkpoints changed progress every 15 seconds during active turns. Restarting marks unfinished tasks as interrupted and expires pending approvals. Check changes before continuing. Orbit never replays a task automatically. Orbit keeps the latest 30 conversations locally in `~/.config/orbit/agents/`, outside database backups, with up to 250 activity entries or 256 KiB of text per conversation and 32 KiB per entry. Each CLI retains its own session history. Ordinary Orbit Chat remains separate.

### Continue existing conversations

Open **Agents** on desktop or phone. It shows running sessions, recent conversations and recent projects for every agent. Choose **Codex**, **Claude Code** or **Antigravity** at the top to see only one. The page refreshes itself while it is open.

- **Running** lists sessions Orbit has verified as working or waiting for you, whether they started in Orbit, a terminal or a desktop app. The number beside each agent covers only these. If a check fails, the count shows **–** or a number followed by **+**.
- **Open on your Mac, not running** lists sessions that a client holds open without an active turn.
- **Recent** lists saved conversations by last activity, with search and a project filter.
- Standalone CLI processes are listed separately because a process alone does not prove a session.

Every conversation you start in Orbit runs on the Mac and is saved in that agent's own history. The screen works the same way for all three agents: send, follow progress, approve, stop. Orbit drives each one with its own commands and never controls the screen.

| Agent | How Orbit runs it |
|---|---|
| Codex | `codex app-server`, one process per turn. |
| Claude Code | `claude --bg`, Claude Code's background sessions, which the Claude app lists. Orbit ends the process after each turn and keeps the conversation. |
| Antigravity | `agy acp`, in a conversation filed under the Antigravity project for that folder. Without one, it uses the default project and says so. |

Claude Code asks for permission through a hook that Orbit adds to the sessions it runs, and waits for your answer in Orbit. If Orbit stops, the task keeps running and Claude Code asks on the Mac instead. Claude Code only runs in folders you have trusted: run `claude` there once and accept the prompt.

Opening a session shows its transcript and sends nothing. While another program has the session open:

| Agent | Open in another program on the Mac |
|---|---|
| Codex | Your message is delivered to the program that holds the thread, which runs it. Approvals for that turn appear there and cannot be seen or answered from Orbit. |
| Claude Code | If it is idle in the Claude app, Orbit ends that process and continues the same conversation. A message typed there but not sent may be lost. In a terminal or editor, choose **Continue here** first. While it is working, wait or stop it. |
| Antigravity | View only. Conversations from the desktop app cannot be resumed by the CLI, even after the app closes. |

Conversations that are not open elsewhere resume in the original provider session with their context. Projects limits which folders can be opened: sessions in other folders appear in the live list and cannot be opened until you enable the folder. Claude web chats do not appear. Transcripts can omit older messages and non-text activity. Discovery reads local files written by each CLI, and a CLI update can change them.

## My Mac on this computer

On macOS, start Orbit with `make run`, sign in locally and open **Mac → Check performance**. Each click takes a one-second CPU sample and shows the busiest processes, macOS thermal state and the hottest available die sensor in °C. Hardware sensor availability varies by Mac and OS version. Process CPU uses 100% per core. The timestamp identifies the last snapshot, which stays in memory until the next check or server restart. Opening the page and refreshing approvals leave the sensors idle.

**Check performance** also reads the battery percentage, power source, charging status, lid and external display when available. **Keep awake** works on the Mac and paired phones. Choose plugged-in only, power or battery, or power or battery with the display on. Set a duration or leave it on until you turn it off. Orbit uses macOS `caffeinate` while enabled. The timer ends automatically and exiting Orbit releases the request. Reload **Mac** to see the latest timer state. Battery and sensor readings only change when you click **Check performance**.

For Apple’s supported closed-display setup, connect power, an external display, keyboard and mouse. The laptop can sleep on lid close with only the charger attached. [Apple’s closed-lid requirements](https://support.apple.com/en-ie/102501)

On the Mac or a paired phone, select **Stop** beside an eligible process. Check its name, PID and last measured CPU usage, then choose **Cancel** or **Confirm stop** within one minute. Orbit checks the process owner, executable and start time before sending a termination request. Unsaved work may be lost. Protected processes have no Stop button. Click **Check performance** again to see a fresh snapshot.

### Optional closed-lid mode

On a MacBook, run `make lid-install` from this checkout in Terminal on the Mac. This builds and tests a separate helper, then requests administrator authorization to install `/Library/PrivilegedHelperTools/local.orbit.lid` and its system LaunchDaemon. Only install from a checkout you trust. The service starts at boot with sleep unchanged. Local processes running as the installing user can request timed sessions over `/var/run/orbit-lid.sock`. Orbit itself runs without administrator privileges. Use `make lid-test` to exercise the simulated power setting without installing anything. Use `make lid-uninstall` after turning the mode off to remove the service.

1. On **Mac**, turn off **Keep awake**. Place the Mac on a hard, ventilated surface. Never leave it running in a bag or enclosed space. Confirm the phone can reach Orbit before closing the lid.
2. Under **Power**, open **Closed-lid mode** and choose a power source and a timer. Select 15 or 30 minutes, or 1, 2 or 3 hours. A 4-hour timer is available only in plugged-in mode and ends on unplugging. Run `make lid-install` again to update an older helper before using timers longer than an hour. Power or battery is the default. Choose a battery cutoff from 10% to 95% (default 20%) and a die temperature cutoff from 60 °C to 70 °C (default 65 °C) for each session. Plugged-in only also stops on unplugging. Confirm the safety check, start, wait for **On**, and lock the Mac before closing it. The switch does not lock the screen.
3. Refresh **Mac** to see status. **Turn off and restore sleep** ends the session. A closed Mac can go to sleep immediately, disconnecting the phone before the confirmation arrives. Open the lid to reconnect.

The helper temporarily sets the system-wide macOS `SleepDisabled` flag via `pmset`. It refuses to take over a pre-existing override. This is a best-effort workaround and may vary with macOS and hardware. It checks power and temperature separately from the performance snapshot, normally every two seconds. It releases the override at the deadline, at or below the selected battery cutoff, on loss of required AC power, at or above the selected temperature on any monitored die sensor, on serious or critical macOS thermal pressure, or when required telemetry is missing. Sensor coverage varies by Mac. Keep the lid open if a start fails.

The helper also restores sleep on server disconnect or a missed heartbeat (6.5 seconds). Losing the phone connection alone does not end a session. A recovery marker in `/var/db/orbit-lid.active` tells the helper to restore sleep after a crash or restart. If restoration is uncertain, open the lid and check `pmset -g` for `SleepDisabled 0`. If Orbit left it at 1, stop the session and run `sudo pmset -a disablesleep 0` on the Mac, then verify again. Avoid changing this flag from other utilities during a session.

## Orbit Live

Orbit Live gives a fully signed-in owner control of the Mac’s main display. Anyone at the Mac can see the same screen and actions. Limited My Mac pairing does not grant desktop access.

1. On macOS 14 or newer, run `make live-install` and open `~/Applications/Orbit Live.app`. Choose **Request permissions** and enable Orbit Live under both **Accessibility** and **Screen & System Audio Recording** in System Settings → Privacy & Security. Check these permissions again if you rebuild the locally signed app.
2. Keep the Mac awake and unlocked. On your phone, use Orbit’s private HTTPS address and open **Mac → Orbit Live**. Verify your identity within five minutes of starting, then choose **Start live session**.
3. Tap to click, double-tap to open, hold to right-click, or swipe to scroll. Pinch to zoom and swipe to pan. **Scroll** scrolls while zoomed. **Drag** moves an item with the next gesture. **Fit** resets zoom. Rotate for landscape. Full screen and automatic rotation depend on the browser.
4. Tap the destination field, choose **Keyboard**, type, then tap **Send**. Sending an empty field presses Return. Use the shortcut row for arrows and Mac shortcuts.
5. Tap **End**, click **Orbit Live · Stop** in the Mac menu bar, or press **Control–Option–Escape** on the Mac. End clears the phone display immediately and waits for the Mac helper to exit. If the phone cannot confirm shutdown, check the Mac menu bar. Leaving the page requests shutdown too. A lost connection expires after 15 seconds without frame requests. Only one browser can control the Mac at once, for up to 15 minutes.

**Touch** taps the Mac display directly. **Trackpad** starts a pointer at the center of the view. Slide one finger anywhere in the viewing area to move it, tap to click, or hold to right-click. Choose **Drag** before sliding to move a window. In either mode, slide two fingers to scroll or pinch to zoom the remote view. New sessions start in Touch mode.

The shortcut bar uses the default macOS shortcuts. **Apps** switches to the previous app (⌘ Tab), **Windows** opens App Exposé for the current app, **Mission** opens Mission Control (Control ↑), and **Spotlight** opens search (⌘ Space). Tap the arrows to change desktops. Swipe three fingers left for the next desktop, right for the previous one, up for Mission Control, or down for app windows. Desktop switching needs another Space in that direction.

**Clipboard** transfers plain text up to 32 KiB during a live session. Choose **Load from phone** or **Load from Mac**, review the text, then choose **Copy to Mac** or **Copy to phone**. Copy replaces the destination clipboard without typing into the active app. Use **Keyboard → ⌘V** to paste on the Mac. If the phone browser denies clipboard access, touch and hold the preview to paste or copy manually. **Done** clears the preview. Orbit never syncs the clipboard in the background.

On supported browsers, select **Vibrate on taps and shortcuts** before starting a session. This setting defaults to off.

The viewer skips identical frames, reduces frame requests after three seconds without input, and resumes on interaction. Slow transfers and browser data saver mode also reduce the request rate. The helper streams JPEG frames at up to 12 fps through the existing Orbit connection. Orbit keeps only the latest frame in memory and streams no audio. To test, open a blank TextEdit document on the Mac, tap inside it on your phone, send a short message, pinch, rotate and tap **End**. Confirm the menu bar indicator disappears.

Run `node --test crates/orbit-server/tests/live.test.cjs` for the simulated phone gestures. The installer runs the Swift coordinate checks.

## My Mac over Tailscale

On the Mac, install Rust, Xcode Command Line Tools (including Python 3), and Docker with Compose. Start Docker. Install Tailscale on both the Mac and phone and sign in to the same tailnet. Enable MagicDNS and allow HTTPS certificates when Tailscale prompts you. The phone needs access to this Mac on TCP port 8787 under your tailnet’s access rules. [Install Tailscale](https://tailscale.com/download) · [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve)

From the cloned repository on the Mac:

```bash
make mobile
```

On the first run Orbit creates a private `.env` with an owner key and tenant ID if the file is missing. It starts the local PostgreSQL container for the default database, builds the server and companion, and verifies the private HTTPS route. Existing installations keep their database and credentials. If `make run` already occupies port 8787, stop it before starting the mobile launcher.

1. Connect Tailscale on the phone. On the Mac open **Settings → Security and devices → Pair device** and scan the QR with the phone camera. Compare the codes and approve full owner access on the Mac within two minutes.
2. Choose **Add passkey** on Android or use an existing synced passkey. For manual recovery, `make mobile-pair` still issues a five-minute single-use code for a 12-hour owner session at `/ui/mac/pair`.
3. Open the printed **Orbit** URL on the phone and add it to the Home Screen. On iPhone use Safari’s **Share → Add to Home Screen**; on Android use Chrome’s **⋮ → Add to Home screen**. **Settings → Phone access** lists every step, including a passkey and alerts. Turn off Wi-Fi with Tailscale connected and open **Mac → Check performance** for a new snapshot over cellular.

If Orbit runs as the background service, you do not need the launcher. On the Mac, open **Mac** and choose **Phone access → Turn on phone access**. Starting it needs a sign-in from the last five minutes. Orbit then remembers the choice for this brain: phone access comes back after a restart, and Orbit keeps retrying while Tailscale is disconnected, until you choose **Turn off phone access**.

Keep the Mac awake and the launcher running. Ctrl-C stops its HTTPS route and server. The PostgreSQL volume retains your data. The launcher uses port 8787 for tailnet HTTPS, forwards to loopback HTTP, and sets the server’s HTTPS origin for this run. Local MCP clients keep using `http://127.0.0.1:8787/mcp` in mobile mode. Orbit advertises a separate HTTPS issuer for Tailscale. Tokens stay bound to the address used during authorization. The Codex hook sends approval requests over loopback. If Tailscale reports a port conflict, inspect `tailscale serve status` for an existing handler.

**Codex approvals.** Merge the `PermissionRequest` entry from [mac/hooks.json](mac/hooks.json) into your user `$CODEX_HOME/hooks.json` (default `~/.codex/hooks.json`), or copy the example if the file does not exist. Start a new Codex session and review and trust the hook in `/hooks`. Requests appear on **Home** under **Needs you** and on **Mac**, with the tool arguments, working directory and session. A tap answers that invocation once. An unanswered request expires after 90 seconds. [Codex hook reference](https://developers.openai.com/codex/hooks)

For local Codex approvals, run `make mac-setup` before `make run`. The companion runs once per permission request. Run `make mac-companion` for a single terminal snapshot after setup.
