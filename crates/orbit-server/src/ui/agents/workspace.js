// The Agents list: what is running, recent conversations and projects, for every agent at once
// or one of them. Orbit's own turns come from its task state. Sessions other programs hold come
// from the Mac scan, which lists only what a live process proves.
const agentWorkspace = ({el, names, link, csrf, stop, showError}) => {
  const providers = Object.keys(names);
  const PAGE = 12;
  const store = {
    get() { try { return localStorage.getItem("orbit-agent-filter"); } catch { return null; } },
    set(value) { try { localStorage.setItem("orbit-agent-filter", value); } catch { /* private mode */ } }
  };
  const filters = ["all", ...providers];
  let filter = [new URLSearchParams(location.search).get("agent"), store.get()].find(p => filters.includes(p)) || "all";
  let state = {chats: [], projects: []}, live = null, liveFailed = false, limit = PAGE, opening = false;
  const recent = {};

  function node(tag, className, text) {
    const n = document.createElement(tag);
    if (className) n.className = className;
    if (text !== undefined) n.textContent = text;
    return n;
  }
  function elapsed(from) {
    const minutes = Math.max(0, Math.floor((Date.now() / 1000 - from) / 60));
    if (minutes < 1) return "under 1 min";
    if (minutes < 60) return minutes + " min";
    const hours = Math.floor(minutes / 60);
    return hours < 24 ? hours + " h " + minutes % 60 + " min" : Math.floor(hours / 24) + " d";
  }
  function ago(at) {
    if (!at) return "";
    const seconds = Date.now() / 1000 - at;
    if (seconds < 60) return "just now";
    return seconds < 604800 ? elapsed(at) + " ago" : new Date(at * 1000).toLocaleDateString();
  }

  const chosen = (f = filter) => f === "all" ? providers : [f];
  const across = (list, read) => list.flatMap(p => read(p).map(row => ({...row, provider: p})));
  const checked = p => !liveFailed && !!live?.providers[p]?.ok;
  const outside = p => live?.providers[p]?.sessions || [];
  const inOrbit = p => state.chats.filter(c => c.active && c.provider === p);
  const busy = s => s.phase === "working" || s.phase === "waiting";
  const count = p => inOrbit(p).length + outside(p).filter(busy).length;
  const needsYou = p => inOrbit(p).some(c => c.pending) || outside(p).some(s => s.phase === "waiting");

  function replace(container, key, build) {
    key = JSON.stringify(key);
    if (container.dataset.key === key) return;
    container.dataset.key = key;
    // Lists are redrawn while someone reads them, so the control in use keeps its focus.
    const at = document.activeElement, row = at?.closest?.("[data-row]");
    const held = row && container.contains(row) && [row.dataset.row, [...row.querySelectorAll("button")].indexOf(at)];
    container.replaceChildren(...build());
    if (!held) return;
    const next = [...container.querySelectorAll("[data-row]")].find(n => n.dataset.row === held[0]);
    next?.querySelectorAll("button")[held[1]]?.focus({preventScroll: true});
  }

  function chips() {
    const bar = el("filters");
    if (!bar.children.length) {
      for (const f of filters) {
        const b = node("button", "chip");
        b.type = "button";
        b.append(node("span", "", names[f] || "All"), node("span", "chip-count"));
        b.onclick = () => select(f);
        bar.append(b);
      }
    }
    filters.forEach((f, i) => {
      const b = bar.children[i], list = chosen(f);
      const n = list.reduce((sum, p) => sum + count(p), 0), known = list.every(checked), attention = list.some(needsYou);
      b.setAttribute("aria-pressed", String(f === filter));
      // A Mac that was not checked is unknown, which is never the same as zero.
      b.children[1].textContent = known ? n : n ? n + "+" : "–";
      b.children[1].dataset.state = attention ? "attention" : n ? "running" : "none";
      b.setAttribute("aria-label", (names[f] || "All agents") + ", " + (known ? n + " running" : n + " running in Orbit, Mac not checked")
        + (attention ? ", needs your attention" : ""));
    });
  }

  function select(f) {
    if (f === filter) return;
    filter = f;
    limit = PAGE;
    store.set(f);
    history.replaceState(null, "", "/ui/agents" + (f === "all" ? "" : "?agent=" + f));
    el("filter").value = "";
    el("recent-project").value = "";
    draw();
    load();
  }

  const phases = {working: "Working", waiting: "Waiting for you", background: "Background task pending", idle: "Open, idle"};
  function sessionRow({id, title, lines, dot, onOpen, action, note}) {
    const row = node("div", "session-row");
    row.dataset.row = id;
    const open = node(onOpen ? "button" : "div", "session-open");
    if (onOpen) { open.type = "button"; open.onclick = onOpen; }
    const mark = node("span", "agents-dot " + dot);
    mark.setAttribute("aria-hidden", "true");
    const body = node("span", "session-body");
    body.append(node("strong", "session-title", title), ...lines.filter(Boolean).map(t => node("span", "session-line", t)));
    if (note) body.append(node("span", "session-line", note));
    open.append(mark, body);
    row.append(open);
    if (action) row.append(action);
    return row;
  }

  function orbitRow(c) {
    const waiting = c.pending > 0;
    const button = node("button", waiting ? "" : "secondary", waiting ? "Review" : "Stop");
    button.type = "button";
    button.disabled = c.status === "Stopping";
    button.setAttribute("aria-label", button.textContent + " " + c.title);
    button.onclick = () => {
      if (waiting) return location.assign(link(c.id));
      // Rows move as tasks change, so a tap can land on the wrong one.
      if (!confirm("Stop “" + (c.title || "Untitled task") + "”? Its current turn ends. The conversation is kept.")) return;
      button.disabled = true;
      stop(c.run);
    };
    return sessionRow({
      id: c.id,
      title: c.title || "Untitled task",
      dot: waiting ? "is-approval" : "is-running",
      lines: [[names[c.provider], c.project, "Orbit"].join(" · "),
        [waiting ? (c.pending > 1 ? c.pending + " approvals needed" : "Approval needed") : c.status === "Stopping" ? "Stopping" : "Working",
          c.since && elapsed(c.since)].filter(Boolean).join(" · ")],
      note: c.latest,
      onOpen: () => location.assign(link(c.id)),
      action: button
    });
  }

  function macRow(s) {
    return sessionRow({
      id: s.provider + s.thread,
      title: s.title,
      dot: s.phase === "waiting" ? "is-approval" : s.phase === "working" ? "is-running" : "is-stopped",
      lines: [[names[s.provider], s.project, s.host].filter(Boolean).join(" · "),
        [phases[s.phase], busy(s) ? elapsed(s.since) : "active " + ago(s.updated)].join(" · ")],
      note: s.detail || (s.available ? "" : "Turn on this folder in Settings to open it."),
      onOpen: s.available ? () => openThread(s) : null
    });
  }

  function projectOf(row) {
    return state.projects.find(p => p.path === row.path || (!row.path && p.name === row.project));
  }
  async function openThread(row) {
    if (row.linked && state.chats.some(c => c.id === row.linked)) return location.assign(link(row.linked));
    const project = projectOf(row);
    if (!project || opening) return;
    opening = true;
    el("panel").inert = true;
    el("recent-status").textContent = "Opening conversation…";
    try {
      const data = await request({action: "open", provider: row.provider, project: project.path,
        mode: project.edit ? "edit" : "read", thread: row.thread}, 50000);
      location.assign(link(data.id));
    } catch (error) {
      showError(error.message);
      el("recent-status").textContent = "";
    } finally {
      opening = false;
      el("panel").inert = false;
    }
  }
  async function request(fields, wait) {
    const response = await fetch("/ui/agents/history", {method: "POST", cache: "no-store",
      body: new URLSearchParams({csrf, ...fields}), signal: AbortSignal.timeout(wait)});
    if (response.redirected || response.status === 401) {
      location.assign("/ui/login");
      throw Error("Sign in again.");
    }
    if (!response.ok) throw Error(await response.text());
    return response.json();
  }

  function running() {
    const list = chosen();
    const mine = across(list, inOrbit).sort((a, b) => (b.pending > 0) - (a.pending > 0));
    const mac = across(list, outside);
    const active = mac.filter(busy).sort((a, b) => (b.phase === "waiting") - (a.phase === "waiting"));
    const idle = mac.filter(s => !busy(s)).sort((a, b) => b.updated - a.updated);
    const minute = Math.floor(Date.now() / 60000);
    const total = mine.length + active.length;
    const missing = list.filter(p => !checked(p)).map(p => names[p]);
    el("running-count").textContent = total ? String(total) : "";
    const status = live === null && !liveFailed ? "Checking your Mac…"
      : missing.length ? "Could not check your Mac for " + missing.join(", ") + " sessions. Showing what Orbit runs."
      : total ? "" : "Nothing running" + (filter === "all" ? "." : " in " + names[filter] + ".");
    el("running-status").textContent = status;
    el("running-status").hidden = !status;
    // Sessions waiting for the owner come first, wherever they run.
    replace(el("running"), [filter, mine, active, minute, state.projects], () => [
      ...mine.filter(c => c.pending).map(orbitRow), ...active.filter(s => s.phase === "waiting").map(macRow),
      ...mine.filter(c => !c.pending).map(orbitRow), ...active.filter(s => s.phase !== "waiting").map(macRow)]);
    el("open").hidden = !idle.length;
    el("open-count").textContent = idle.length;
    replace(el("open-list"), [filter, idle, minute, state.projects], () => idle.map(macRow));
  }

  function rows() {
    return across(chosen(), p => {
      const held = new Set(outside(p).map(s => s.thread)), active = new Set(inOrbit(p).map(c => c.id));
      return (recent[p]?.rows || []).filter(r => !held.has(r.thread) && !active.has(r.linked));
    }).sort((a, b) => b.updated - a.updated);
  }
  function conversations() {
    const caches = chosen().map(p => ({...recent[p], provider: p}));
    const all = rows();
    const query = el("filter").value.trim().toLowerCase();
    const picker = el("recent-project");
    const project = picker.value;
    const found = [...new Set(all.map(r => r.project))].sort();
    replace(picker, found, () => [new Option("All projects", ""), ...found.map(p => new Option(p, p))]);
    picker.value = found.includes(project) ? project : "";
    el("recent-tools").hidden = !all.length;
    const visible = all.filter(r => (!picker.value || r.project === picker.value)
      && [r.title, r.preview, r.project, names[r.provider]].join(" ").toLowerCase().includes(query));
    if (!opening) {
      const failed = caches.filter(c => c.failed).map(c => names[c.provider]);
      const errors = [...new Set(caches.flatMap(c => c.errors || []))];
      const waiting = caches.some(c => !c.rows && !c.failed);
      el("recent-status").textContent = [
        failed.length ? "Could not load " + failed.join(", ") + " conversations. Refresh to retry." : "",
        errors.length ? "Unavailable: " + errors.join(", ") + "." : "",
        waiting ? "Loading conversations…"
          : !visible.length && caches.some(c => c.rows) ? (all.length ? "No matches." : "No saved conversations in your projects.") : ""
      ].filter(Boolean).join(" ");
    }
    const shown = visible.slice(0, limit);
    replace(el("results"), [filter, shown, visible.length > limit, Math.floor(Date.now() / 60000)], () => {
      const list = shown.map(r => sessionRow({
        id: r.provider + r.thread,
        title: r.title,
        dot: "is-stopped",
        lines: [r.preview, [names[r.provider], r.project, ago(r.updated), r.viewOnly ? "View only" : ""].filter(Boolean).join(" · ")],
        onOpen: () => openThread(r)
      }));
      if (visible.length > limit) {
        const more = node("button", "btn-ghost session-more", "Show more");
        more.type = "button";
        more.onclick = () => { limit += PAGE * 2; conversations(); };
        list.push(more);
      }
      return list;
    });
  }

  function projects() {
    const agents = chosen();
    const newest = (a, b) => b.updated - a.updated;
    const open = across(agents, outside).sort(newest), mine = across(agents, inOrbit);
    const saved = across(agents, p => recent[p]?.rows || []).sort(newest);
    const list = state.projects.filter(p => p.allowed.some(a => agents.includes(a))).map(p => ({
      name: p.name, path: p.path,
      open: open.find(s => s.path === p.path),
      own: mine.find(c => c.project === p.name),
      last: saved.find(r => r.project === p.name && !r.viewOnly)
    }));
    const used = p => p.own ? Infinity : Math.max(p.open?.updated || 0, p.last?.updated || 0);
    list.sort((a, b) => used(b) - used(a) || a.name.localeCompare(b.name));
    el("projects-section").hidden = !list.length;
    replace(el("projects"), [filter, list, Math.floor(Date.now() / 60000)], () => list.map(p => {
      const row = node("div", "project-row");
      const info = node("div", "session-body");
      const at = Math.max(p.open?.updated || 0, p.last?.updated || 0);
      info.append(node("strong", "session-title", p.name),
        node("span", "session-line", p.own ? "Running now" : at ? "Used " + ago(at) : "Not used yet"));
      const actions = node("div", "project-actions");
      if (p.own || p.open || p.last) {
        const go = node("button", "secondary", "Continue last");
        go.type = "button";
        go.setAttribute("aria-label", "Continue the last session in " + p.name);
        go.onclick = () => {
          if (p.own) return location.assign(link(p.own.id));
          openThread((p.open?.updated || 0) >= (p.last?.updated || 0) ? p.open : p.last);
        };
        actions.append(go);
      }
      const start = node("a", "button btn-tonal", "New");
      start.href = newLink(p.name);
      start.setAttribute("aria-label", "New conversation in " + p.name);
      actions.append(start);
      row.append(info, actions);
      return row;
    }));
  }

  function newLink(project) {
    return "/ui/agents?new" + (filter === "all" ? "" : "&agent=" + filter)
      + (project ? "&project=" + encodeURIComponent(project) : "");
  }
  function draw() {
    chips();
    el("new").href = newLink();
    running();
    conversations();
    projects();
  }

  // Each agent's history loads by itself, so a slow or missing agent never holds up the others.
  async function loadOne(provider, force) {
    const cache = recent[provider] ||= {};
    if (cache.busy || (!force && cache.at && Date.now() - cache.at < 60000)) return;
    cache.busy = true;
    try {
      const data = await request({action: "recent", provider}, 40000);
      Object.assign(cache, {rows: data.sessions, errors: data.errors, failed: false});
    } catch {
      cache.failed = true;
    } finally {
      cache.at = Date.now();
      cache.busy = false;
      if (chosen().includes(provider)) draw();
    }
  }
  const load = (force = false, list = chosen()) => Promise.all(list.map(p => loadOne(p, force)));

  el("filter").oninput = () => { limit = PAGE; conversations(); };
  el("recent-project").onchange = () => { limit = PAGE; conversations(); };
  el("refresh").onclick = async () => {
    el("refresh").disabled = true;
    await load(true);
    el("refresh").disabled = false;
  };
  el("check-mac").onclick = async () => {
    const b = el("check-mac"), out = el("processes");
    b.disabled = true;
    out.textContent = "Checking processes…";
    try {
      const response = await fetch("/ui/activity", {method: "POST", cache: "no-store",
        body: new URLSearchParams({csrf, action: "agent-processes"}), signal: AbortSignal.timeout(15000)});
      if (!response.ok || response.redirected) throw Error();
      const data = await response.json();
      out.textContent = providers.map(p => names[p] + " " + (data.processes[p] || 0)).join(" · ")
        + (data.truncated ? " · partial scan" : "") + ". Checked at " + new Date(data.at * 1000).toLocaleTimeString() + ".";
    } catch { out.textContent = "Process list unavailable. Check Activity and retry."; }
    finally { b.disabled = false; }
  };

  const held = p => outside(p).map(s => s.thread + busy(s)).join();
  return {
    show() { el("workspace").hidden = false; draw(); load(); },
    update(next) {
      const ended = state.chats.filter(c => c.active && !next.chats.find(n => n.id === c.id)?.active).map(c => c.provider);
      state = next;
      draw();
      const reload = chosen().filter(p => ended.includes(p));
      if (reload.length) load(true, reload);
    },
    // `null` means the scan itself could not be reached.
    observe(next) {
      // The first scan adds sessions, not changes, so there is nothing to reload for.
      const before = live && Object.fromEntries(providers.map(p => [p, held(p)]));
      liveFailed = !next;
      if (next) live = next;
      draw();
      load();
      const changed = chosen().filter(p => next && before && before[p] !== held(p) && recent[p]?.rows);
      if (changed.length) load(true, changed);
    }
  };
};
