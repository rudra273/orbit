# 19 — UI and UX redesign plan

> **Status: all five stages built, 2026-12-27, waiting for the owner's phone review.** The owner asked for a major UI/UX refactor to an industry standard, following Google's design documentation, equally good on phone and web, and usable by people other than its author. This serves the Phase 3 exit criterion in [17](../validation/17-roadmap-risks.md): "a non-author can inspect, correct, export and delete without help".

## 1. Goal

From a phone, in one hand, the owner can see what needs them, answer it, continue an agent's work, ask their brain a question and control their Mac. The desktop has the same structure with more room.

No feature is removed. Features move, merge or get a clearer name.

## 2. What is wrong today

Reviewed on 2026-12-26 against the demo brain: 13 screens at 375 px, and Home, Agents, My Mac and Brain at 1280 px. Embeddings, Backups, belief detail, consent and running agent tasks were not reviewed visually.

| Problem | Evidence |
|---|---|
| Too many destinations | 14 links in the desktop rail. On a phone, 10 of them sit behind **More**, including Home |
| The same thing in several places | Agents repeats Activity, Prompt Pad, Projects and New task in its own sidebar, header and drawer. Mobile access appears on My Mac, Security and sign-in |
| "Needs you" is scattered | Codex approvals are on My Mac, agent approvals in Agents, memory confirmations in Review |
| No clear main action | My Mac shows four equally loud green buttons on the first phone screen |
| Dead ends | With no project set up, **New task** shows one sentence and an empty screen, and its header wraps onto two rows |
| Content starts too low | Brain shows navigation, a title, an introduction, six number tiles and two filter rows before the graph |
| The graph does not fit a phone | It opens on an empty corner and scrolls sideways. There is no pinch or zoom |
| Written for its author | "Exact literal lookup", "grants", "embeddings", "stated / unconfirmed" are shown without explanation |
| Ambiguous icons | One monitor icon stands for Activity, Orbit Live and My Mac |
| Styling has drifted | Over 40 font sizes, 11 different `max-width` breakpoints, and control heights from 30 to 56 px |
| Heavy pages | 64 KB of shared CSS is inlined in every page and never cached, which matters on cellular |
| Weak home-screen install | The only app icon is SVG, which iOS does not use for home-screen icons |

## 3. Design standard

Material Design 3, as published by Google:

- **[Navigation bar](https://m3.material.io/components/navigation-bar/guidelines):** three to five destinations, always labelled, for main pages only.
- **[Navigation rail](https://m3.material.io/components/navigation-rail/guidelines):** three to seven items, for medium windows and up. Compact windows always use the bar.
- **[Breakpoints](https://m3.material.io/foundations/layout/breakpoints/overview):** compact under 600, medium 600–839, expanded 840–1199, large 1200–1599, extra-large 1600 and up.

**Implementation: our own CSS and Rust components built on Material's token names.** Google's web component library, `@material/web`, is in [maintenance mode](https://github.com/material-components/material-web/discussions/5642), so depending on it would be a mistake.

| Element | Decision |
|---|---|
| Colour | Orbit's green stays as the seed. Full light and dark Material colour roles are derived from it |
| Type | Material's type scale replaces every ad hoc size. Roboto is served by Orbit itself, never from Google's servers |
| Icons | Material Symbols, embedded as SVG. One meaning per icon |
| Touch | Every control is at least 48 × 48 px |
| Emphasis | One filled button per view. Others are tonal, outlined or text |
| Accessibility | WCAG 2.2 AA contrast, visible focus, keyboard use, screen-reader labels, reduced motion |

## 4. New structure

Five destinations, identical on phone and desktop, in the order Home, Agents, Memory, Chat, Mac. Since 2026-12-27 the nav also holds Prompt Pad and Orbit Live at the owner’s request: in the side rail, and behind **More** on phones.

| Destination | Holds | Replaces |
|---|---|---|
| **Home** | Needs you, running now, Mac status, pick up where you left off | Home |
| **Chat** | Ask your memory, past chats | Chat |
| **Agents** | Sessions, new task, queue, saved prompts | Agents, Prompt Pad |
| **Memory** | Search, Review, Map, Projects | Brain, Review, Search |
| **Mac** | Status, Orbit Live, Activity, Power | My Mac, Orbit Live, Activity |

**Settings** opens from the top bar on every page: Agent folders, Connected apps, Security and devices, Phone access, Notifications, Memory search (embeddings), Backups, Sign out.

Existing URLs keep working or redirect, so bookmarks, notifications, OAuth links and the installed app do not break.

| Window | Navigation | Content |
|---|---|---|
| Compact | Bottom bar | One pane. Lists open full-screen details. Actions in bottom sheets |
| Medium | Rail | One pane |
| Expanded and wider | Rail; expanded with labels from 1200 px | List and detail side by side |

The bottom bar hides inside a conversation, an agent task and a live screen session, where the composer or controls need the space.

## 5. Screens

**Home.** Opens with **Needs you**: every agent approval and memory confirmation in one list, answered in place. Then running agents, a one-line Mac status and recent work. When nothing needs attention it says so. Memory counts move to Memory.

**Agents.** One list across Codex, Claude Code and Antigravity, with filter chips, in place of three tabs. Rows show the agent, project, state and time. A **New task** button opens a full-screen composer; project, agent and access are chips. With no projects it offers folder setup right there. **Improve prompt** brings Prompt Pad into the composer.

**Approvals.** A bottom sheet with the agent, project, exact command and folder, then **Deny** and **Approve**. Tapping outside never answers. Behaviour on timeout is unchanged: silence never approves.

**Chat.** One top bar rather than two. Model and project move into a single chip, so the composer is one row until used. Sources under each answer open the belief.

**Memory.** Opens on search with recent and important memories. **Review** is one card at a time with **Correct**, **Edit** and **Not true**. **Map** fits the screen, supports pinch and pan, and shows a tapped item in a sheet. Labels become plain words: "You said this", "Seen in your files", "An AI reported this", "Orbit's guess", "Not certain". The technical label stays in the detail view.

**Mac.** Status first (battery, temperature, load), then one main action: **Open screen**. Keep awake and closed-lid mode sit under Power with their current safety text. The live session keeps its gesture code and gets larger controls.

**Settings.** A plain list. Each row shows its current state, such as "Phone access · On". One task per page.

**First run.** Sign in, connect an AI app, choose agent folders, set up the phone. Each step can be skipped, and Home keeps a checklist until they are done.

## 6. Code structure

The server-rendered Rust approach stays: it is fast, private and works without a build pipeline. A rewrite in React would replace working security, streaming and approval code for no user benefit.

- **Assets:** CSS, fonts and scripts become versioned, cached files rather than inline text. The content security policy stays strict: own origin only.
- **`ui/kit/`:** typed Rust components (app bar, navigation, button, chip, list row, card, sheet, dialog, empty state, snackbar). Pages stop writing raw class strings.
- **`ui/shell.rs`:** navigation declared once and rendered as a bar or rail. Pages declare their section, replacing today's matching on page titles.
- **`ui/mod.rs`** (1,369 lines) is split into `home`, `memory/*` and `shell`.
- **CSS:** tokens, base, one file per component, and small page files. No raw colours or font sizes outside tokens, enforced by a test.

## 7. Order of work

Each stage ends working, tested and reviewable. Parallel stages use subagents with separate files.

| Stage | Work | Who |
|---|---|---|
| 1. Foundation | Tokens, assets, kit, shell, five destinations, redirects, `mod.rs` split. Old pages run inside the new shell | One writer |
| 2. Core phone loop | Home with **Needs you**, Agents, approvals | One writer |
| 3. Remaining screens | (a) Memory · (b) Mac and Screen · (c) Settings, sign-in, consent · (d) Chat | Up to four subagents in parallel |
| 4. First run and install | Setup checklist, app icons, offline page, plain-language pass | One writer |
| 5. Review | Phone and desktop walkthrough, accessibility, security review of approvals and sign-in, old CSS deleted | Independent reviewer, then fixes |

The owner reviews on their own phone after stages 1 and 2, before the look spreads to the rest.

## 8. Done means

- Every feature in the README is reachable, checked against a list.
- Answering an approval takes at most two taps from opening Orbit.
- No sideways page scrolling at 360, 390, 412, 768, 1024 and 1440 px, in light and dark.
- Every touch target is at least 48 px and text meets AA contrast.
- `make check`, the PostgreSQL UI tests and the JavaScript tests pass. Tests tied to old wording are updated; tests for security behaviour are not weakened.
- Tested on a real phone over Tailscale by the owner: the browser pane cannot prove keyboard, notch, pinch or home-screen behaviour.

## 9. Risks and choices

| Item | Position |
|---|---|
| Scripts on memory pages | Memory pages are script-free today by the owner's earlier choice. Pinch and zoom on the map need a script. **Proposed:** allow Orbit's own scripts there. Reading and correcting memories still work without them. **Built in stage 3 without a script:** the whole map fits the screen, with Fit, Closer and Closest buttons and scrolling. The owner decided against pinch zoom for now |
| Approvals, sign-in and Mac control | Presentation changes only. Server checks, expiry and CSRF protection stay as they are |
| `agents/live.js` depends on the current markup | Rework it together with its page and tests in stage 2 |
| Database and API | No migration planned. The unified **Needs you** list reads existing state |
| Out of scope | Native apps, voice, hosted multi-user service |
