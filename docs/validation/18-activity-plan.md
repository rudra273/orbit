# Orbit Activity and Brain-assisted cleanup

**Implementation update · 26 December 2026** · Initial plan based on revision `5d0969c`. See the [usage guide](../../README.md#activity-and-cleanup). Checked items describe implemented paths. Release checks below include scenarios that still need an unrestricted Mac.

- Activity, monitoring, process review, scoped MCP telemetry and Prompt Pad are integrated. Mobile and desktop use the same responsive list. Daily reports and project briefings are on demand. Project RAM alerts require two elevated samples. Saved prompts and host history are opt-in. Preferences live in local settings, separate from raw measurements. The AI uses an editable snapshot and selected Brain project. Owners can review individual existing Compose containers and confirm a start or graceful stop.
- Prompt Pad supports editing, grammar correction, planning, handoff and resource analysis. It can copy the result, transfer it to an unsent agent draft or save it as a project checkpoint.
- Agent queue, port search, service settings and progress checks are available. Restart discards pending tasks. Quiet progress uses the last event timestamp and cannot diagnose a hang by itself.
- Added a bounded recall preview, concurrent lexical and dense retrieval, cue coverage, attributed-echo checks, associative graph tests and project episode excerpts. Full blind extraction and latency benchmarks, a broader abstraction and replay evaluation, independent recovery testing and live provider/device checks remain open.

## Original scope

### Starting point

| Area | Already available | Next step |
|---|---|---|
| Agents | Parallel Codex, Claude Code and Antigravity turns, approval queue, writer locks, Stop, resume, checkpoints and Web Push | Connect each live turn to its process tree and measured resource use |
| My Mac | Manual CPU, temperature and power checks, top five CPU processes and confirmed termination | Show memory pressure, swap and processes across terminals, including low-CPU jobs |
| Brain | Project context, evidence, intentions, checkpoints, grants and recall | Combine a fresh, scoped snapshot with relevant project preferences on request |
| History | Recent agent conversations and provider chat history | Distinguish a saved chat from a running process and show trends across samples |

## Release 1 · One read-only Activity view

Add **Activity** under My Mac and link to it from Agents with the current task selected. Reuse the full owner session on desktop and mobile. Keep existing limited phone pairing permissions unchanged. The inventory only covers the Mac running Orbit.

1. **Mac summary.** Show physical RAM, memory pressure, compressed memory, swap used, CPU, thermal state and sample age. Label unavailable readings. Sort by resident memory (RSS) or CPU. Shared pages can appear in several processes, so process totals are estimates and cannot predict how much RAM closing a task will free.
2. **Agents.** Put approvals first. Show provider, project, running/waiting/interrupted state, elapsed time, last progress, CPU, estimated RSS and child count. Tap to open the existing conversation. Keep interrupted turns out of running totals. Show external CLI matches separately as unverified, with no assumed conversation or approval state.
3. **Terminals.** Group visible owner processes by controlling terminal (TTY), then shell and job. Show executable name, PID, elapsed time, CPU and RSS. Expand children, filter by project or terminal, and search by process name. Give detached jobs their own section. A TTY may represent a multiplexer pane. Remote SSH workloads, terminal scrollback, shell history and completed commands are outside this view.
4. **Refresh.** Start with a manual snapshot. Show the timestamp and a retry option on failure. Leave the existing performance check usable if the richer inventory is unavailable.

### Implementation order

- [x] Extend [the Swift companion](../../mac/companion.swift) with a separate owner inventory. Collect parent PID, process group, TTY, UID, start time, executable basename, RSS bytes and CPU. Read host metrics separately. Avoid the current five-row limit. Never collect arguments, environment variables or terminal contents.
- [x] In [the Mac service](../../crates/orbit-server/src/ui/mac.rs), validate the response, bound its size and flag truncation. Keep private process identities server-side. Return opaque row references and a sample timestamp to the owner view. Prevent caching and deny limited pairings.
- [x] Register each spawned root in [Codex](../../crates/orbit-server/src/ui/agents/codex.rs) and [interactive providers](../../crates/orbit-server/src/ui/agents/interactive.rs) using turn ID, PID and verified start time. Remove it on every exit path. Walk parents to the nearest verified root, count each process once and leave ambiguous or reparented jobs unassigned. Never infer ownership from the executable name alone.
- [x] Use responsive rows on mobile and desktop. Link directly to task details. Separate inspection from confirmed actions.

**Release check.** Run two concurrent agents, two terminal sessions, a detached server and a sleeping memory-heavy process. Verify each appears once in overall totals, a finished chat disappears from active counts and PID reuse breaks attribution. Test permission denial, missing sensors, long names, narrow screens and a disappearing process. Compare readings with Activity Monitor using equivalent metrics.

## Release 2 · Five-minute history and alerts

- [x] Add an opt-in sampler to the local Orbit server. Sample on enable and every 300 seconds while running and awake, even with no browser open. Share one in-flight collection with manual refresh. Skip missed ticks, sample once after wake if overdue, and show gaps and last successful check. Never wake the Mac to collect data.
- [x] Keep up to 288 scheduled samples over 24 hours in a local ring buffer. Retain host metrics, per-turn totals and the largest ten owner processes by RSS and CPU with short-lived IDs. Keep full terminal details only in the latest snapshot. Manual checks do not evict history. Optional restart persistence retains host metrics only. Pause deletes the saved archive. Provide Pause and Clear controls.
- [x] Show 1-hour and 24-hour charts, growth since the previous sample and a sampled peak. Explain that jobs shorter than five minutes can be missed. No continuous terminal recording, hosted scheduler, GitHub Actions or AI calls.
- [x] Reuse Web Push for optional sustained pressure alerts. Start with two consecutive elevated readings, one alert per incident and two normal readings to reset. Include no process names or project details on the lock screen. Let the owner mute alerts.

**Release check.** With a simulated clock, verify 288 samples over a full uninterrupted day, one collector across multiple clients, no overlap with slow checks, no replay burst after sleep, and no repeated alerts during sustained pressure. Measure sampler overhead on battery before enabling it by default.

## Release 3 · Ask Orbit what can be closed

Example question: **“Why did RAM go up, and what can I safely stop?”**

1. Compute changes locally. Compare like process identities over time. Flag growth, duplicate development servers and children left after a completed turn for review. Low CPU alone proves nothing about usefulness.
2. Let the owner preview a compact summary before sharing it with Orbit Chat. Start with local analysis. Require explicit consent for an external model. For connected AI clients, add a separate read-only MCP permission, disabled by default. Filter before ranking or aggregation. Project grants see only verified jobs in allowed projects. Host totals and unrelated terminal jobs require separate owner access.
3. Retrieve relevant Brain checkpoints, intentions and confirmed preferences under the same permissions. Show the source and date alongside each recommendation. Treat process names and retrieved text as untrusted data. Keep operating rules outside model control.
4. Offer **Keep**, **Review**, **Remind me later** and **Always protect this service**. Save a durable project preference only after explicit confirmation, using a stable project and service identifier. Allow editing and forgetting. Keep transient metrics out of permanent Brain memory.

**Illustrative answer.** “The build worker grew by 1.2 GiB over 20 minutes. Its agent is still compiling. Keep it running. A second preview server is still present after its task ended. Review it before closing. PostgreSQL is protected by your project preference.”

**Release check.** Test stale snapshots, missing history, revoked grants, hidden projects, misleading process names and conflicting preferences. Require evidence for every suggestion. When ownership is uncertain, say so. No AI tool in this release may stop a process.

## Release 4 · Owner-approved cleanup

- [x] Route managed work through Agents → Stop. For eligible standalone jobs, reuse My Mac's one-minute, session-bound confirmation. Show target, project, reason, data-loss risk and last measurement. Recheck identity, ownership, protection and active dependencies immediately before acting.
- [x] Block protected services, Orbit itself, unknown targets and stale or changed identities. Keep actions individual. No blanket termination, force-kill fallback, file deletion or automatic cleanup based on memory pressure.
- [x] Refresh after the request. Report exited, still running or unknown and show the measured host change separately. Log the approval and outcome locally with a retention limit. Never promise an undo for a stopped process.

**Release check.** Reject replayed, expired, cross-session and changed-PID approvals. Verify cancellation sends no signal, failed termination remains visible and an active writer is never bypassed.

## Remaining Brain work and further agent features

The [original roadmap](17-roadmap-risks.md) tracks research phases. The product releases above have separate acceptance checks. Prioritize these outstanding items alongside them.

| Priority | Work | Completion evidence |
|---|---|---|
| Before AI access | Add injection tests and extend grant isolation tests to telemetry | Hidden jobs cannot affect returned rows, counts or rankings. Hostile labels cannot trigger actions |
| Next | Broaden blind extraction trials and real-world recall questions. Measure cold query latency separately from cache hits | Publish extraction errors, abstentions and latency against the existing baseline |
| Next | Add associative retrieval tests, token budgeting in recall and detection of users echoing prior suggestions | Compare against existing recall and verify repeated suggestions cannot become independent evidence |
| Later | Evaluate episode summaries, reusable procedures and prioritized replay | Link summaries to evidence and measure whether handoffs improve |
| Before wider deployment | Exercise correction, deletion, export and backup restore end to end | A second operator can recover and inspect a test deployment independently |

### Agent follow-up scope

The five paths below are implemented with limits. Handoffs summarize provider events and recent project listeners. Shell commands are reduced to recognized check names and reported statuses. Project controls support existing local Compose containers only. Automated checks cover scheduler gaps, concurrent collection, alert deduplication, turn isolation and delayed project-context responses. Live Docker operations, provider calls, independent backup recovery and device comparisons still require integration checks.

1. **Port finder.** Search for port 3000 or 8000 and jump to the owning local server, terminal and project. Avoid recording remote connections.
2. **Agent queue.** Explain writer conflicts, let the owner queue a task behind a busy project and recheck permissions before dispatch. Require review after a restart.
3. **Quiet-task review.** Distinguish waiting for approval, long-running commands and missing progress. Offer a check-in without automatic retries.
4. **End-of-task handoff.** Show changed files, test results, remaining servers and next steps. Preview a project checkpoint before saving it to the Brain.
5. **Project startup and shutdown.** Define named services to keep or review per project. Preview effects and reuse the same approval checks for each stop.
