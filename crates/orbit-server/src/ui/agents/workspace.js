// One workspace per agent: running sessions, recent conversations and projects.
// Orbit's own turns come from its task state. Sessions other programs hold come from the
// Mac scan, which lists only what a live process proves.
const agentWorkspace = ({el, names, link, csrf, stop, showError}) => {
  const providers = Object.keys(names);
  const store = {
    get() { try { return localStorage.getItem("orbit-agent-tab"); } catch { return null; } },
    set(value) { try { localStorage.setItem("orbit-agent-tab", value); } catch { /* private mode */ } }
  };
  const asked = new URLSearchParams(location.search).get("agent");
  let tab = [asked, store.get()].find(p => providers.includes(p)) || "codex";
  let state = {chats: [], projects: []}, live = null, liveFailed = false, limit = 12, opening = false;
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
    container.replaceChildren(...build());
  }

  function tabs() {
    const bar = el("tabs");
    if (!bar.children.length) {
      providers.forEach((p, i) => {
        const b = node("button");
        b.type = "button";
        b.id = "agent-tab-" + p;
        b.setAttribute("role", "tab");
        b.setAttribute("aria-controls", "agent-panel");
        b.append(node("span", "", names[p]), node("span", "agent-tab-count"));
        b.onclick = () => select(p);
        b.onkeydown = event => {
          const step = {ArrowRight: 1, ArrowLeft: -1}[event.key];
          if (!step) return;
          event.preventDefault();
          const next = (i + step + providers.length) % providers.length;
          select(providers[next]);
          bar.children[next].focus();
        };
        bar.append(b);
      });
    }
    providers.forEach((p, i) => {
      const b = bar.children[i], n = count(p), known = checked(p);
      b.setAttribute("aria-selected", String(p === tab));
      b.tabIndex = p === tab ? 0 : -1;
      b.children[1].textContent = known ? n : n ? n + "+" : "–";
      b.children[1].dataset.state = needsYou(p) ? "attention" : n ? "running" : "none";
      b.setAttribute("aria-label", names[p] + ", " + (known ? n + " running" : n + " running in Orbit, Mac not checked")
        + (needsYou(p) ? ", needs your attention" : ""));
    });
  }

  function select(p) {
    if (p === tab) return;
    tab = p;
    limit = 12;
    store.set(p);
    history.replaceState(null, "", "/ui/agents?agent=" + p);
    el("filter").value = "";
    el("recent-project").value = "";
    draw();
    load();
  }

  const phases = {working: "Working", waiting: "Waiting for you", background: "Background task pending", idle: "Open, idle"};
  function sessionRow({title, lines, dot, onOpen, action, note}) {
    const row = node("div", "session-row");
    const open = node(onOpen ? "button" : "div", "session-open");
    if (onOpen) { open.type = "button"; open.onclick = onOpen; }
    const mark = node("span", "agents-dot " + dot);
    mark.setAttribute("aria-hidden", "true");
    const body = node("span", "session-body");
    body.append(node("strong", "session-title", title), ...lines.filter(Boolean).map(t => node("span", "session-line", t)));
    if (note) body.append(node("span", "session-note", note));
    open.append(mark, body);
    row.append(open);
    if (action) row.append(action);
    return row;
  }

  function orbitRow(c) {
    const waiting = c.pending > 0;
    const button = node("button", waiting ? "btn-sm" : "btn-danger-soft btn-sm", waiting ? "Review" : "Stop");
    button.type = "button";
    button.disabled = c.status === "Stopping";
    button.setAttribute("aria-label", button.textContent + " " + c.title);
    button.onclick = () => {
      if (waiting) return location.assign(link(c.id));
      button.disabled = true;
      stop(c.run);
    };
    return sessionRow({
      title: c.title || "Untitled task",
      dot: waiting ? "is-approval" : "is-running",
      lines: [c.project + " · Orbit",
        [waiting ? (c.pending > 1 ? c.pending + " approvals needed" : "Approval needed") : c.status === "Stopping" ? "Stopping" : "Working",
          c.since && elapsed(c.since)].filter(Boolean).join(" · ")],
      note: c.latest,
      onOpen: () => location.assign(link(c.id)),
      action: button
    });
  }

  function macRow(s) {
    return sessionRow({
      title: s.title,
      dot: s.phase === "waiting" ? "is-approval" : s.phase === "working" ? "is-running" : "is-stopped",
      lines: [[s.project, s.host].filter(Boolean).join(" · "),
        [phases[s.phase], busy(s) ? elapsed(s.since) : "active " + ago(s.updated)].join(" · ")],
      note: s.detail || (s.available ? "" : "Enable this folder in Projects to open it."),
      onOpen: s.available ? () => openThread({...s, provider: tab}) : null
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
    const mine = inOrbit(tab).sort((a, b) => (b.pending > 0) - (a.pending > 0));
    const mac = outside(tab);
    const active = mac.filter(busy).sort((a, b) => (b.phase === "waiting") - (a.phase === "waiting"));
    const idle = mac.filter(s => !busy(s)).sort((a, b) => b.updated - a.updated);
    const minute = Math.floor(Date.now() / 60000);
    const total = mine.length + active.length;
    el("running-count").textContent = total ? String(total) : "";
    const status = live === null && !liveFailed ? "Checking your Mac…"
      : !checked(tab) ? "Could not check your Mac for " + names[tab] + " sessions. Showing Orbit sessions only."
      : total ? "" : "Nothing running in " + names[tab] + ".";
    el("running-status").textContent = status;
    el("running-status").hidden = !status;
    replace(el("running"), [tab, mine, active, minute, state.projects], () => [...mine.map(orbitRow), ...active.map(macRow)]);
    el("open").hidden = !idle.length;
    el("open-count").textContent = idle.length;
    replace(el("open-list"), [tab, idle, minute, state.projects], () => idle.map(macRow));
  }

  function rows() {
    const held = new Set([...outside(tab).map(s => s.thread)]);
    const active = new Set(inOrbit(tab).map(c => c.id));
    return (recent[tab]?.rows || []).filter(r => !held.has(r.thread) && !active.has(r.linked));
  }
  function conversations() {
    const cache = recent[tab] || {};
    const all = rows();
    const query = el("filter").value.trim().toLowerCase();
    const picker = el("recent-project");
    const project = picker.value;
    const found = [...new Set(all.map(r => r.project))].sort();
    replace(picker, found, () => [new Option("All projects", ""), ...found.map(p => new Option(p, p))]);
    picker.value = found.includes(project) ? project : "";
    el("recent-tools").hidden = !all.length;
    const visible = all.filter(r => (!picker.value || r.project === picker.value)
      && [r.title, r.preview, r.project].join(" ").toLowerCase().includes(query));
    if (!opening) {
      el("recent-status").textContent = [
        cache.failed ? "Could not load conversations. Refresh to retry." : "",
        cache.errors?.length ? "Unavailable: " + cache.errors.join(", ") + "." : "",
        !cache.rows && !cache.failed ? "Loading conversations…"
          : cache.rows && !visible.length ? (all.length ? "No matches." : "No saved conversations in your projects.") : ""
      ].filter(Boolean).join(" ");
    }
    const shown = visible.slice(0, limit);
    replace(el("results"), [tab, shown, visible.length > limit, Math.floor(Date.now() / 60000)], () => {
      const list = shown.map(r => sessionRow({
        title: r.title,
        dot: "is-stopped",
        lines: [r.preview, [r.project, ago(r.updated), r.viewOnly ? "View only" : ""].filter(Boolean).join(" · ")],
        onOpen: () => openThread({...r, provider: tab})
      }));
      if (visible.length > limit) {
        const more = node("button", "secondary session-more", "Show more");
        more.type = "button";
        more.onclick = () => { limit += 24; conversations(); };
        list.push(more);
      }
      return list;
    });
  }

  function projects() {
    const all = recent[tab]?.rows || [];
    const list = state.projects.filter(p => p.allowed.includes(tab)).map(p => ({
      name: p.name, path: p.path,
      open: outside(tab).filter(s => s.path === p.path).sort((a, b) => b.updated - a.updated)[0],
      own: inOrbit(tab).find(c => c.project === p.name),
      last: all.find(r => r.project === p.name && !r.viewOnly)
    }));
    const used = p => p.own ? Infinity : Math.max(p.open?.updated || 0, p.last?.updated || 0);
    list.sort((a, b) => used(b) - used(a) || a.name.localeCompare(b.name));
    el("setup").hidden = list.length > 0;
    el("projects-section").hidden = !list.length;
    replace(el("projects"), [tab, list, Math.floor(Date.now() / 60000)], () => list.map(p => {
      const row = node("div", "project-row");
      const info = node("div", "session-body");
      const at = Math.max(p.open?.updated || 0, p.last?.updated || 0);
      info.append(node("strong", "session-title", p.name),
        node("span", "session-line", p.own ? "Running now" : at ? "Used " + ago(at) : "Not used yet"));
      const actions = node("div", "project-actions");
      if (p.own || p.open || p.last) {
        const go = node("button", "secondary btn-sm", "Continue last");
        go.type = "button";
        go.setAttribute("aria-label", "Continue the last session in " + p.name);
        go.onclick = () => {
          if (p.own) return location.assign(link(p.own.id));
          const newest = (p.open?.updated || 0) >= (p.last?.updated || 0) ? p.open : p.last;
          openThread({...newest, provider: tab});
        };
        actions.append(go);
      }
      const start = node("a", "button btn-sm", "New");
      start.href = newLink(p.name);
      start.setAttribute("aria-label", "New conversation in " + p.name);
      actions.append(start);
      row.append(info, actions);
      return row;
    }));
  }

  function newLink(project) {
    return "/ui/agents?new&agent=" + tab + (project ? "&project=" + encodeURIComponent(project) : "");
  }
  function draw() {
    tabs();
    el("panel").setAttribute("aria-labelledby", "agent-tab-" + tab);
    el("new").href = newLink();
    running();
    conversations();
    projects();
  }

  async function load(force = false) {
    const provider = tab, cache = recent[provider] ||= {};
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
      if (provider === tab) draw();
    }
  }

  el("filter").oninput = () => { limit = 12; conversations(); };
  el("recent-project").onchange = () => { limit = 12; conversations(); };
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

  return {
    show() { el("workspace").hidden = false; draw(); load(); },
    update(next) {
      const ended = state.chats.some(c => c.active && !next.chats.find(n => n.id === c.id)?.active);
      state = next;
      draw();
      if (ended) load(true);
    },
    // `null` means the scan itself could not be reached.
    observe(next) {
      const before = outside(tab).map(s => s.thread + busy(s)).join();
      liveFailed = !next;
      if (next) live = next;
      draw();
      load(next && before !== outside(tab).map(s => s.thread + busy(s)).join() && !!recent[tab]?.rows);
    }
  };
};
