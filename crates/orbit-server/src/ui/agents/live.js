(() => {
  'use strict';
  const el = name => document.getElementById("agent-" + name);
  const form = el("compose"), feed = el("feed"), stream = el("stream");
  const promptField = el("prompt");
  const listDesktop = el("list-desktop"), listMobile = el("list-mobile");
  const drawer = document.getElementById("agents-drawer");
  const params = new URLSearchParams(location.search);
  const id = params.get("id");
  const enabled = form.elements.project.options.length > 0;
  let revision, run, timer, busy = false, loading = false, refresh = false;

  const link = taskId => "/ui/agents?" + (taskId ? "id=" + encodeURIComponent(taskId) : "new");

  el("setup").hidden = enabled;

  function resizePrompt() {
    if (!promptField) return;
    promptField.style.height = "auto";
    promptField.style.height = Math.min(promptField.scrollHeight, 176) + "px";
  }

  const names = {codex: "Codex", claude: "Claude Code", antigravity: "Antigravity"};
  function modeName(provider, edit) {
    if (provider === "antigravity") return edit ? "Accept edits" : "Review";
    if (provider === "claude" && edit) return "Review edits";
    return edit ? "Workspace write" : "Read only";
  }
  function updateScopeHint() {
    const provider = form.elements.provider.value;
    const edit = form.elements.mode.value === "edit";
    for (const option of form.elements.mode.options) {
      option.textContent = modeName(provider, option.value === "edit");
    }
    const hints = {
      codex: edit ? "Codex can edit this project without asking for each change." : "Codex starts with read-only shell access and asks before making changes.",
      claude: edit ? "Claude Code requests approval for edits and commands under its manual permission rules." : "Claude Code can read, search and list files. Shell and editing tools are off.",
      antigravity: edit ? "Antigravity can edit workspace files automatically. Your CLI rules also apply." : "Antigravity asks before edits and commands unless your CLI rules already allow them."
    };
    el("scope").textContent = hints[provider];
    promptField.placeholder = "What should " + names[provider] + " work on?";
  }
  form.elements.provider.onchange = () => {
    form.elements.mode.value = "read";
    updateScopeHint();
  };
  form.elements.mode.onchange = updateScopeHint;
  updateScopeHint();

  promptField.addEventListener("input", resizePrompt);
  promptField.addEventListener("keydown", event => {
    if (event.key !== "Enter" || event.isComposing) return;
    const isTouch = window.matchMedia("(pointer: coarse)").matches;
    if ((event.metaKey || event.ctrlKey) || (!isTouch && !event.shiftKey)) {
      event.preventDefault();
      form.requestSubmit();
    }
  });

  document.addEventListener("click", event => {
    const starter = event.target.closest?.(".chat-starter");
    if (!starter) return;
    promptField.value = starter.dataset.prompt || "";
    resizePrompt();
    promptField.focus();
  });

  function dotClass(status, isActive, hasPending) {
    if (isActive && hasPending) return "agents-dot is-approval";
    if (status === "Running" || status === "Stopping") return "agents-dot is-running";
    if (status === "Completed") return "agents-dot is-ok";
    if (status === "Failed" || status === "Timed out") return "agents-dot is-error";
    return "agents-dot is-stopped";
  }

  function pillClass(status, hasPending) {
    if (hasPending) return "pill warn";
    if (status === "Running" || status === "Stopping") return "pill ok";
    if (status === "Completed") return "pill ok";
    if (status === "Failed" || status === "Timed out") return "pill danger";
    return "pill";
  }

  function shortProject(path) {
    if (!path) return "";
    const parts = String(path).replace(/\/+$/, "").split("/");
    return parts[parts.length - 1] || path;
  }

  function renderTaskList(container, chats, activeId, pendingCount) {
    if (!container) return;
    if (!chats.length) {
      const empty = document.createElement("p");
      empty.className = "agents-list-empty";
      empty.textContent = "No tasks yet.";
      container.replaceChildren(empty);
      return;
    }
    const items = chats.map(row => {
      const a = document.createElement("a");
      a.className = "agent-item";
      a.href = link(row.id);
      if (row.id === id) a.setAttribute("aria-current", "page");
      a.onclick = () => { if (drawer?.matches(":popover-open")) drawer.hidePopover(); };

      const dot = document.createElement("span");
      const isRowActive = row.id === activeId;
      dot.className = dotClass(row.status, isRowActive, pendingCount > 0);
      dot.setAttribute("aria-hidden", "true");

      const body = document.createElement("span");
      body.className = "agent-item-body";

      const title = document.createElement("span");
      title.className = "agent-item-title";
      title.textContent = row.title || "Untitled task";

      const meta = document.createElement("span");
      meta.className = "agent-item-meta";
      const statusText = isRowActive && pendingCount > 0 ? "Approval needed" : row.status;
      meta.textContent = [names[row.provider], row.project, modeName(row.provider, row.edit), statusText].filter(Boolean).join(" · ");

      body.append(title, meta);
      a.append(dot, body);
      return a;
    });
    container.replaceChildren(...items);
  }

  function appendInline(parent, text) {
    const parts = text.split(/(`[^`\n]+`)/g);
    for (const part of parts) {
      if (!part) continue;
      if (part.startsWith("`") && part.endsWith("`") && part.length > 2) {
        const code = document.createElement("code");
        code.textContent = part.slice(1, -1);
        parent.append(code);
      } else {
        parent.append(document.createTextNode(part));
      }
    }
  }

  function renderRichText(text) {
    const wrap = document.createElement("div");
    wrap.className = "agent-ev-body";
    const segments = String(text || "").split(/```([^\n]*)\n?([\s\S]*?)```/g);
    for (let i = 0; i < segments.length; i += 3) {
      const prose = segments[i];
      if (prose && prose.trim()) {
        const blocks = prose.trim().split(/\n{2,}/);
        for (const block of blocks) {
          const lines = block.split("\n");
          if (lines.every(l => /^\s*[-*]\s+/.test(l))) {
            const ul = document.createElement("ul");
            for (const l of lines) {
              const li = document.createElement("li");
              appendInline(li, l.replace(/^\s*[-*]\s+/, ""));
              ul.append(li);
            }
            wrap.append(ul);
          } else {
            const p = document.createElement("p");
            appendInline(p, block);
            wrap.append(p);
          }
        }
      }
      if (i + 2 < segments.length) {
        const pre = document.createElement("pre");
        const code = document.createElement("code");
        code.textContent = segments[i + 2].replace(/\n$/, "");
        pre.append(code);
        wrap.append(pre);
      }
    }
    return wrap;
  }

  function renderEvent(ev) {
    if (ev.kind === "You") {
      const box = document.createElement("article");
      box.className = "agent-ev-you";
      box.dataset.kind = ev.kind;
      box.textContent = ev.text;
      return box;
    }
    if (Object.values(names).includes(ev.kind)) {
      const box = document.createElement("article");
      box.className = "agent-ev-codex";
      box.dataset.kind = ev.kind;
      const head = document.createElement("div");
      head.className = "agent-ev-codex-head";
      head.textContent = ev.kind;
      box.append(head, renderRichText(ev.text));
      return box;
    }
    if (ev.kind === "Decision") {
      const chip = document.createElement("div");
      const declined = ev.text.toLowerCase().includes("declin");
      chip.className = "agent-ev-decision" + (declined ? " is-declined" : "");
      chip.dataset.kind = ev.kind;
      chip.textContent = (declined ? "✕ " : "✓ ") + ev.text;
      return chip;
    }
    if (ev.kind === "Error" || ev.kind === "Unavailable") {
      const box = document.createElement("div");
      box.className = "callout danger agent-ev-error";
      box.dataset.kind = ev.kind;
      box.textContent = ev.kind + ": " + ev.text;
      return box;
    }
    const row = document.createElement("article");
    row.className = "agent-ev-activity";
    row.dataset.kind = ev.kind;
    const badge = document.createElement("span");
    badge.className = "agent-ev-kind";
    badge.textContent = ev.kind;
    const text = document.createElement("span");
    text.className = "agent-ev-activity-text";
    text.textContent = ev.text;
    row.append(badge, text);
    return row;
  }

  function render(data) {
    if (!id && !params.has("new") && data.active) return location.replace(link(data.active));
    const c = data.chat;
    const pendingCount = data.pending.length;

    renderTaskList(listDesktop, data.chats, data.active, pendingCount);
    renderTaskList(listMobile, data.chats, data.active, pendingCount);

    if (id && !c) {
      form.hidden = true;
      el("scope").hidden = true;
      el("bar").hidden = true;
      el("intro").hidden = true;
      el("requests").replaceChildren();
      el("heading").textContent = "Task unavailable";
      el("context").replaceChildren();
      el("status-pill").hidden = true;
      showError("Conversation no longer available. Start a new task.");
      return;
    }
    if (data.saveFailed) showError("Could not save history on the Mac. Keep Orbit running.");

    const current = !!c && c.id === data.active;
    const waitingHere = current && pendingCount > 0;
    run = c?.run;

    // Header
    el("heading").textContent = c ? (c.title || "Agent task") : "New task";
    const ctx = el("context");
    if (c) {
      const proj = document.createElement("span");
      proj.className = "tag";
      proj.title = c.project;
      proj.textContent = names[c.provider] + " · " + shortProject(c.project);
      const mode = document.createElement("span");
      mode.className = c.edit ? "tag warn" : "tag";
      mode.textContent = modeName(c.provider, c.edit);
      ctx.replaceChildren(proj, mode);
    } else {
      ctx.replaceChildren();
    }

    const statusPill = el("status-pill");
    if (c) {
      statusPill.hidden = false;
      statusPill.className = pillClass(c.status, waitingHere);
      statusPill.textContent = waitingHere ? "Approval needed" : c.status;
    } else {
      statusPill.hidden = true;
    }

    // Active-elsewhere banner
    const activeBanner = el("active");
    activeBanner.hidden = !data.active || current;
    if (!activeBanner.hidden) {
      activeBanner.href = link(data.active);
      el("active-text").textContent = pendingCount
        ? "Approval waiting on another task"
        : "Another task is currently running";
    }

    // Intro vs Feed
    el("intro").hidden = !enabled || !!c;
    const previousTop = stream.scrollTop;
    const follow = !feed.childElementCount || stream.scrollHeight - stream.clientHeight - stream.scrollTop < 72;
    const entries = (c?.events || []).map(renderEvent);
    feed.replaceChildren(...entries);
    stream.scrollTop = follow ? stream.scrollHeight : previousTop;

    // Running status bar
    const bar = el("bar");
    const isRunning = current && (c.status === "Running" || c.status === "Stopping");
    bar.hidden = !isRunning;
    bar.classList.toggle("is-waiting", waitingHere);
    if (isRunning) {
      el("status").textContent = waitingHere
        ? "Waiting for your approval"
        : c.status === "Stopping" ? "Stopping task…" : names[c.provider] + " is working…";
      el("stop").hidden = c.status !== "Running";
    }

    // Pending approval cards
    const requests = el("requests");
    const pending = current ? data.pending : [];
    const key = pending.map(a => a.id).join(",");
    if (requests.dataset.key !== key) {
      requests.dataset.key = key;
      requests.replaceChildren();
      for (const a of pending) {
        const box = document.createElement("section");
        box.className = "agent-approval";

        const head = document.createElement("div");
        head.className = "agent-approval-head";
        const title = document.createElement("strong");
        title.textContent = a.kind;
        const badge = document.createElement("span");
        badge.className = "tag warn";
        badge.textContent = "Action required";
        head.append(title, badge);

        const request = JSON.parse(a.details);
        const reason = document.createElement("p");
        reason.className = "agent-approval-reason";
        reason.textContent = request.reason || "Review the requested access before approving.";

        const context = request.cwd || request.grantRoot;
        const effect = request.command || JSON.stringify(request.changes || request.permissions || request.networkApprovalContext, null, 2);
        const summaryText = [context, effect].filter(Boolean).join("\n\n");

        const more = document.createElement("details");
        const label = document.createElement("summary");
        label.textContent = "Full request";
        const details = document.createElement("pre");
        details.textContent = a.details;
        more.open = !effect || !!request.networkApprovalContext;
        more.append(label, details);

        const actions = document.createElement("div");
        actions.className = "approval-actions";
        for (const action of ["approve", "decline"]) {
          const button = document.createElement("button");
          button.type = "button";
          button.textContent = action === "approve"
            ? (request.permissions ? "Approve for turn" : "Approve once")
            : "Decline";
          if (action === "decline") button.className = "secondary";
          button.onclick = () => {
            for (const b of actions.querySelectorAll("button")) b.disabled = true;
            button.textContent = action === "approve" ? "Approving…" : "Declining…";
            post({action, approval: a.id, run: c.run});
          };
          actions.append(button);
        }

        box.append(head, reason);
        if (summaryText) {
          const summary = document.createElement("pre");
          summary.textContent = summaryText;
          box.append(summary);
        }
        box.append(more, actions);
        requests.append(box);
      }
    }

    // Composer visibility & labels
    form.hidden = !enabled || !!data.active;
    el("settings").hidden = !!c;
    el("scope").hidden = form.hidden || !!c;
    el("label").textContent = c ? "Follow-up" : "Task";
    if (c) promptField.placeholder = "Send a follow-up to " + names[c.provider] + "…";
    else updateScopeHint();
    el("send").textContent = c ? "Send" : "Start task";
  }

  function showError(message) {
    el("error").hidden = false;
    el("error").textContent = message;
  }

  async function poll(force = false) {
    clearTimeout(timer);
    if (loading) { refresh = true; return; }
    loading = true;
    try {
      const q = new URLSearchParams();
      if (id) q.set("id", id);
      if (!force && revision !== undefined) q.set("revision", revision);
      const response = await fetch("/ui/agents/state?" + q, {cache: "no-store", signal: AbortSignal.timeout(12000)});
      if (response.status === 401) return location.assign("/ui/login");
      if (!response.ok) throw Error("Cannot load tasks.");
      if (response.status !== 204) {
        const data = await response.json();
        render(data);
        revision = data.revision;
      }
      el("connection").hidden = true;
      el("connection").textContent = "";
    } catch (error) {
      el("connection").hidden = false;
      el("connection").textContent = "Reconnecting…";
    } finally {
      loading = false;
      if (refresh) { refresh = false; poll(true); }
      else if (!document.hidden) timer = setTimeout(poll, form.hidden && enabled ? 1000 : 5000);
    }
  }

  async function post(fields) {
    if (busy) return;
    busy = true;
    el("error").hidden = true;
    el("send").disabled = true;
    try {
      const body = new URLSearchParams({csrf: form.elements.csrf.value, ...fields});
      const response = await fetch("/ui/agents", {method: "POST", body, signal: AbortSignal.timeout(15000)});
      if (response.redirected) return location.assign("/ui/login");
      if (!response.ok) throw Error(await response.text());
      const result = await response.json();
      if (result.id) {
        promptField.value = "";
        resizePrompt();
        if (!id) return location.assign(link(result.id));
      }
    } catch (error) {
      showError(error.message + " Check the task before retrying.");
    } finally {
      busy = false;
      el("send").disabled = false;
      poll(true);
    }
  }

  form.onsubmit = event => {
    event.preventDefault();
    if (!promptField.value.trim()) { promptField.focus(); return; }
    post({action: "send", ...Object.fromEntries(new FormData(form)), id: id || "", run: run || ""});
  };
  el("stop").onclick = () => {
    el("stop").disabled = true;
    post({action: "stop", run}).finally(() => { el("stop").disabled = false; });
  };
  document.addEventListener("visibilitychange", () => { if (!document.hidden) poll(true); });
  window.addEventListener("pageshow", e => { if (e.persisted) poll(true); });
  poll();
})();
