(() => {
  const el = name => document.getElementById("agent-" + name);
  const form = el("compose"), feed = el("feed"), history = el("history");
  const params = new URLSearchParams(location.search);
  const id = params.get("id");
  const enabled = form.elements.project.options.length > 0;
  let revision, run, timer, busy = false, loading = false, refresh = false;
  const link = id => "/ui/agents?" + (id ? "id=" + encodeURIComponent(id) : "new");
  history.onchange = () => location.assign(link(history.value));
  el("setup").hidden = enabled;
  form.elements.mode.onchange = () => {
    el("scope").textContent = (form.elements.mode.value === "edit"
      ? "Codex can edit this project without asking for each change."
      : "Codex starts with read-only shell access. Approving a request can allow changes.") +
      " Tasks use your Mac’s Codex account and configured tools.";
  };
  form.elements.mode.onchange();

  function render(data) {
    if (!id && !params.has("new") && data.active) return location.replace(link(data.active));
    const c = data.chat;
    if (id && !c) {
      form.hidden = true;
      el("bar").hidden = true;
      el("requests").replaceChildren();
      showError("Conversation no longer available. Open a new task.");
      return;
    }
    if (data.saveFailed) showError("Could not save history on the Mac. Keep Orbit running.");
    const current = !!c && c.id === data.active;
    run = c?.run;
    const choices = [new Option("New task", ""), ...data.chats.map(row =>
      new Option(row.status + " · " + row.title, row.id))];
    if (!history.matches(":focus")) {
      history.replaceChildren(...choices);
      history.value = id || "";
    }
    el("active").hidden = !data.active || current;
    el("active").href = link(data.active);
    el("active").textContent = data.pending.length ? "Review waiting request →" : "View running task →";
    el("context").textContent = c ? c.project + " · " + (c.edit ? "Workspace write" : "Read only") : "";
    const previousTop = feed.scrollTop;
    const follow = !feed.childElementCount || feed.scrollHeight - feed.clientHeight - feed.scrollTop < 60;
    const entries = (c?.events || []).map(event => {
      const row = document.createElement("article");
      row.dataset.kind = event.kind;
      const label = document.createElement("strong"), text = document.createElement("p");
      label.textContent = event.kind;
      text.textContent = event.text;
      row.append(label, text);
      return row;
    });
    feed.replaceChildren(...entries);
    feed.scrollTop = follow ? feed.scrollHeight : previousTop;
    el("bar").hidden = !c;
    el("status").textContent = current && data.pending.length ? "Approval requested" : c?.status || "";
    el("stop").hidden = !current || c.status !== "Running";
    const requests = el("requests");
    const pending = current ? data.pending : [];
    const key = pending.map(a => a.id).join(",");
    if (requests.dataset.key !== key) {
      requests.dataset.key = key;
      requests.replaceChildren();
      for (const a of pending) {
        const box = document.createElement("section"), title = document.createElement("strong");
        const details = document.createElement("pre"), actions = document.createElement("div");
        title.textContent = a.kind;
        const request = JSON.parse(a.details);
        const summary = document.createElement("pre");
        const reason = document.createElement("p");
        reason.textContent = request.reason || "Review the requested access before approving.";
        const context = request.cwd || request.grantRoot;
        const effect = request.command || JSON.stringify(request.changes || request.permissions || request.networkApprovalContext, null, 2);
        summary.textContent = [context, effect].filter(Boolean).join("\n\n");
        const more = document.createElement("details");
        const label = document.createElement("summary");
        label.textContent = "Full request";
        details.textContent = a.details;
        more.open = !effect || !!request.networkApprovalContext;
        more.append(label, details);
        actions.className = "actions";
        for (const action of ["approve","decline"]) {
          const button = document.createElement("button");
          button.textContent = action === "approve" ? (request.permissions ? "Approve for turn" : "Approve once") : "Decline";
          if (action === "decline") button.className = "secondary";
          button.onclick = () => post({action, approval:a.id, run:c.run});
          actions.append(button);
        }
        box.append(title, reason, summary, more, actions);
        requests.append(box);
      }
    }
    form.hidden = !enabled || !!data.active;
    el("settings").hidden = !!c;
    el("label").textContent = c ? "Follow-up" : "Task";
    el("send").textContent = c ? "Send follow-up" : "Start task";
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
      const response = await fetch("/ui/agents/state?" + q, {cache:"no-store", signal:AbortSignal.timeout(12000)});
      if (response.status === 401) return location.assign("/ui/login");
      if (!response.ok) throw Error("Cannot load tasks.");
      if (response.status !== 204) {
        const data = await response.json();
        render(data);
        revision = data.revision;
      }
      el("connection").textContent = "";
    } catch (error) {
      el("connection").textContent = error.message + " Reconnecting…";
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
    try {
      const body = new URLSearchParams({csrf:form.elements.csrf.value, ...fields});
      const response = await fetch("/ui/agents", {method:"POST",body,signal:AbortSignal.timeout(15000)});
      if (response.redirected) return location.assign("/ui/login");
      if (!response.ok) throw Error(await response.text());
      const result = await response.json();
      if (result.id) {
        form.elements.prompt.value = "";
        if (!id) return location.assign(link(result.id));
      }
    } catch (error) { showError(error.message + " Check the task before retrying."); }
    finally { busy = false; poll(true); }
  }
  form.onsubmit = event => {
    event.preventDefault();
    post({action:"send", ...Object.fromEntries(new FormData(form)), id:id || "", run:run || ""});
  };
  el("stop").onclick = () => post({action:"stop",run});
  document.addEventListener("visibilitychange", () => { if (!document.hidden) poll(true); });
  window.addEventListener("pageshow", e => { if (e.persisted) poll(true); });
  poll();
})();
