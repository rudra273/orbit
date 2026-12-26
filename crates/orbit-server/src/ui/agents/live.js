(() => {
  'use strict';
  const el = name => document.getElementById("agent-" + name);
  const form = el("compose"), feed = el("feed"), stream = el("stream");
  const promptField = el("prompt");
  const params = new URLSearchParams(location.search);
  const id = params.get("id");
  // The page opens on the workspace. A draft or New opens the composer.
  const browsing = !id && !params.has("new") && !(location.pathname || "").endsWith("/draft");
  let projects = [], running = 0, here = null, liveTimer;
  let revision, run, timer, busy = false, loading = false, refresh = false;

  // Keep only resized JPEG blobs and small canvas previews in this page.
  const attachments = [];
  let preparing = false, generation = 0;
  function imageStatus() {
    const count = attachments.length;
    el("image-status").dataset.idle = String(!preparing && !count);
    el("image-status").textContent = preparing ? "Preparing images…" :
      busy && count ? "Sending images…" :
      count ? count+" / 5 · tap an image to remove" : "Up to 5 images · paste or select";
    el("attach").disabled = el("camera").disabled = preparing || busy || count===5;
    promptField.required = !count;
    el("previews").inert = preparing || busy;
  }
  function clearImages() {
    generation++;
    preparing = false;
    attachments.length = 0;
    el("previews").replaceChildren();
    el("files").value = el("photo").value = "";
    imageStatus();
  }
  async function prepareImage(file) {
    if (!file.type.startsWith("image/") || file.type==="image/svg+xml" || file.size>25000000)
      throw Error("Select a raster image under 25 MB.");
    const bitmap = await createImageBitmap(file);
    const canvas = document.createElement("canvas");
    try {
      if (!bitmap.width || !bitmap.height) throw Error("Cannot open this image.");
      const scale = Math.min(1,2048/Math.max(bitmap.width,bitmap.height));
      canvas.width = Math.max(1,Math.round(bitmap.width*scale));
      canvas.height = Math.max(1,Math.round(bitmap.height*scale));
      const ctx = canvas.getContext("2d");
      ctx.fillStyle = "#fff";
      ctx.fillRect(0,0,canvas.width,canvas.height);
      ctx.drawImage(bitmap,0,0,canvas.width,canvas.height);
    } finally { bitmap.close(); }
    try {
      for (const quality of [.9,.78,.62]) {
        const blob = await new Promise(resolve=>canvas.toBlob(resolve,"image/jpeg",quality));
        if (!blob || blob.type !== "image/jpeg" || blob.size>5000000) continue;
        const preview = document.createElement("canvas");
        const scale = 144/Math.max(canvas.width,canvas.height);
        preview.width = Math.max(1,Math.round(canvas.width*scale));
        preview.height = Math.max(1,Math.round(canvas.height*scale));
        preview.getContext("2d").drawImage(canvas,0,0,preview.width,preview.height);
        return {blob,preview};
      }
      throw Error("Unable to compress this image to 5 MB.");
    } finally { canvas.width=canvas.height=0; }
  }
  async function addImages(files) {
    if (busy || preparing || !files.length) return;
    if (files.length+attachments.length>5) return showError("Choose up to five images per message.");
    const version = generation;
    preparing = true;
    imageStatus();
    el("error").hidden = true;
    try {
      for (const file of files) {
        const image = await prepareImage(file);
        if (version !== generation) return;
        const button = document.createElement("button");
        button.type = "button";
        button.setAttribute("aria-label","Remove image "+(attachments.length+1));
        button.append(image.preview);
        button.onclick = () => {
          if (busy || preparing) return;
          attachments.splice(attachments.indexOf(image),1);
          button.remove();
          [...el("previews").children].forEach((n, i) => n.setAttribute("aria-label", "Remove image " + (i + 1)));
          imageStatus();
        };
        attachments.push(image);
        el("previews").append(button);
      }
    } catch (err) {
      if (version===generation) showError(err.name==="Error" ? err.message : "Could not read image. Try JPEG or PNG.");
    } finally {
      if (version===generation) { preparing=false; imageStatus(); }
    }
  }
  for (const [button,input] of [["attach","files"],["camera","photo"]]) {
    el(button).onclick = () => el(input).click();
    el(input).onchange = () => {
      const files = Array.from(el(input).files);
      el(input).value = "";
      addImages(files);
    };
  }
  promptField.addEventListener("paste",event=>{
    const files = Array.from(event.clipboardData?.files || []).filter(f=>f.type.startsWith("image/"));
    if (files.length) { event.preventDefault(); addImages(files); }
  });
  window.addEventListener("pagehide",clearImages);

  const link = taskId => "/ui/agents?" + (taskId ? "id=" + encodeURIComponent(taskId) : "new");

  const names = {codex: "Codex", claude: "Claude Code", antigravity: "Antigravity"};
  let wanted = {agent: params.get("agent"), project: params.get("project")};
  function chooseProject() {
    const named = projects.find(p => p.name === wanted.project);
    if (named) form.elements.project.value = named.path;
    const selected = projects.find(p => p.path === form.elements.project.value);
    if (!selected) return;
    for (const option of form.elements.provider.options) {
      option.disabled = !selected.allowed.includes(option.value);
    }
    form.elements.provider.value = selected.allowed.includes(wanted.agent) ? wanted.agent : selected.default;
    form.elements.mode.value = selected.edit ? "edit" : "read";
    updateScopeHint();
  }
  function serviceControls(){
    const p=projects.find(p=>p.path===form.elements.project.value);
    el("services").hidden=!!id||!p?.services;
    if(!p?.services)return;
    el("review-services").href="/ui/activity?project="+encodeURIComponent(p.name);
    el("start-services").onclick=()=>{
      if(promptField.value.trim()&&!confirm("Replace the current draft with a startup request?"))return;
      promptField.value="Check the local project documentation and listening ports for "+p.services+". Show me which services are running, what would change and the exact startup commands. Wait for my confirmation before starting any missing service. Do not stop existing processes.";
      resizePrompt();promptField.focus();
    };
  }
  form.elements.project.onchange = () => {
    wanted = {agent: form.elements.provider.value};
    chooseProject();
    serviceControls();
  };
  const workspace = browsing && agentWorkspace({el, names, link, showError,
    csrf: form.elements.csrf.value, stop: turn => post({action: "stop", run: turn})});
  function syncProjects(next) {
    if (JSON.stringify(next) === JSON.stringify(projects)) return;
    const select = form.elements.project;
    const previous = select.value;
    const old = projects.find(p => p.path === previous);
    projects = next;
    select.replaceChildren(...projects.map(p => new Option(p.name, p.path)));
    const kept = projects.find(p => p.path === previous);
    if (kept) select.value = previous;
    if (!kept || JSON.stringify(kept) !== JSON.stringify(old)) chooseProject();
  }

  function resizePrompt() {
    if (!promptField) return;
    promptField.style.height = "auto";
    promptField.style.height = Math.min(promptField.scrollHeight, 176) + "px";
  }

  function modeName(provider, edit) {
    if (provider === "antigravity") return edit ? "Accept edits" : "Review";
    if (provider === "claude" && edit) return "Review edits";
    return edit ? "Can edit files" : "Read only";
  }
  // "Improve prompt" adds what Orbit remembers about the linked Brain project.
  function rememberBrain(path) {
    el("improve").dataset.brain = projects.find(p => p.path === path)?.brain || "";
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
    el("access").dataset.edit = String(edit);
    rememberBrain(form.elements.project.value);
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

  function renderTaskList(container, chats) {
    if (!container) return;
    const key = JSON.stringify(chats);
    if (container.dataset.key === key) return;
    container.dataset.key = key;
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

      const dot = document.createElement("span");
      const isRowActive = row.active;
      const pendingCount = row.pending;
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
      const time=row.active&&row.since?"Started "+new Date(row.since*1000).toLocaleTimeString():
        row.updated?new Date(row.updated*1000).toLocaleString():"";
      const continuation=row.active?"":row.resumable?"Resume":"No linked session";
      meta.textContent = [statusText, names[row.provider], row.project, modeName(row.provider, row.edit),continuation,time].filter(Boolean).join(" · ");

      body.append(title, meta);
      if(row.usage){
        const usage=document.createElement("span");
        usage.className="agent-item-meta";
        usage.textContent=row.usage;
        body.append(usage);
      }
      a.append(dot, body);
      return a;
    });
    container.replaceChildren(...items);
  }

  function renderQueue(queued) {
    el("queue-list").replaceChildren(...queued.map(row => {
      const line = document.createElement("div"), text = document.createElement("span"), button = document.createElement("button");
      line.className = "queue-row";
      text.textContent = (row.failed ? "Unable to start: " : "Queued: ") + row.title;
      button.type = "button";
      button.className = "secondary";
      button.textContent = row.failed ? "Dismiss" : "Cancel";
      button.onclick = () => post({action: "cancel-queued", queued: row.id});
      line.append(text, button);
      return line;
    }));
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

  // The same request sheet Home shows. It stays until it is answered or withdrawn.
  function approval(a, c, selected) {
    const make = (tag, className, text) => {
      const n = document.createElement(tag);
      if (className) n.className = className;
      if (text !== undefined) n.textContent = text;
      return n;
    };
    const request = JSON.parse(a.details);
    const box = make("section", "agent-approval");
    box.append(make("h2", "", a.kind),
      make("p", "ask-reason", request.reason || "Check the exact request before you approve it."));

    const facts = make("dl", "ask-facts");
    for (const [label, value] of [["Agent", names[c.provider]], ["Project", selected?.project || shortProject(c.project)],
      ["Folder", request.cwd], ["Asks to change anything in", request.grantRoot]]) {
      if (!value) continue;
      const row = make("div");
      row.append(make("dt", "", label), make("dd", "", value));
      facts.append(row);
    }
    box.append(facts);

    const others = ["changes", "permissions", "additionalPermissions", "networkApprovalContext", "grantRoot"]
      .map(key => request[key]).filter(Boolean);
    const other = others[0];
    const effect = typeof request.command === "string" ? request.command
      : request.command || other ? JSON.stringify(request.command || other, null, 2) : "";
    if (effect) box.append(make("pre", "ask-effect", effect));

    const more = make("details");
    // The summary shows one thing. Anything asked for beside it must be seen before approving.
    more.open = !effect || !!request.networkApprovalContext || others.length + !!request.command > 1;
    more.append(make("summary", "", "Full request"), make("pre", "", a.details));

    const actions = make("div", "sheet-actions");
    for (const action of ["decline", "approve"]) {
      const button = make("button", action === "decline" ? "secondary" : "",
        action === "decline" ? "Deny" : request.permissions ? "Approve for this turn" : "Approve");
      button.type = "button";
      button.onclick = () => {
        for (const b of actions.querySelectorAll("button")) b.disabled = true;
        button.textContent = action === "approve" ? "Approving…" : "Denying…";
        post({action, approval: a.id, run: c.run});
      };
      actions.append(button);
    }
    box.append(more, actions);
    return box;
  }

  // Redraws only what changed, so reading position, selection and focus survive a running task.
  let shown = [];
  function renderFeed(events) {
    const next = events.map(ev => JSON.stringify(ev));
    const start = next.findIndex((key, i) => key !== shown[i]);
    const from = start < 0 ? next.length : start;
    [...feed.children].slice(from).forEach(n => n.remove());
    feed.append(...events.slice(from).map(renderEvent));
    shown = next;
  }

  // Says when a turn ends, and puts focus somewhere sensible when its control has gone.
  let wasActive = false;
  function render(data) {
    const at = document.activeElement;
    draw(data);
    if (browsing) return;
    const chat = data.chat, current = !!data.chats.find(row => row.id === id)?.active;
    if (wasActive && !current && chat) el("news").textContent = "Task " + chat.status.toLowerCase() + ".";
    else if (current) el("news").textContent = "";
    wasActive = current;
    document.title = (current && data.pending.length ? "Approval needed · " : "") + el("heading").textContent + " · Orbit";
    if (at && at !== document.body && (!at.isConnected || at.closest("[hidden]"))) el("heading").focus({preventScroll: true});
  }

  function draw(data) {
    last = data;
    const c = data.chat;
    const selected = data.chats.find(row => row.id === id);
    const active = data.chats.filter(row => row.active);
    running = active.length;
    const pendingCount = data.pending.length;
    const enabled = c ? !!selected?.available : data.projects.length > 0;
    el("setup").hidden = !!id || enabled;
    el("disabled").hidden = !c || enabled;
    if (id) projects = data.projects;
    else syncProjects(data.projects);
    serviceControls();
    el("desktop").hidden = !(c?.provider==="codex" && c.thread && selected?.available);
    el("more").hidden = !c;
    el("queue").hidden=!!id;
    renderQueue(data.queued || []);
    renderTaskList(el("list"), data.chats);
    if (browsing) {
      el("intro").hidden = true;
      if (data.saveFailed) showError("Could not save history on the Mac. Keep Orbit running.");
      workspace.update(data);
      return;
    }
    if (id && !c) {
      form.hidden = true;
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

    const current = !!selected?.active;
    const waitingHere = current && pendingCount > 0;
    run = c?.run;

    // Header
    el("heading").textContent = c ? (c.title || "Agent task") : "New task";
    const ctx = el("context");
    if (c) {
      const proj = document.createElement("span");
      proj.className = "tag";
      proj.title = c.project;
      proj.textContent = names[c.provider] + " · " + (selected?.project || shortProject(c.project));
      const mode = document.createElement("span");
      mode.className = c.edit ? "tag warn" : "tag";
      mode.textContent = modeName(c.provider, c.edit);
      // A session held elsewhere follows the permissions set there, not this one.
      ctx.replaceChildren(...(here || c.viewOnly ? [proj] : [proj, mode]));
      if(selected?.usage){
        const usage=document.createElement("span");
        usage.className="tag";usage.textContent=selected.usage;
        ctx.append(usage);
      }
    } else {
      ctx.replaceChildren();
    }

    const statusPill = el("status-pill");
    if (c) {
      statusPill.hidden = !current && (!!here || c.viewOnly);
      statusPill.className = pillClass(c.status, waitingHere);
      statusPill.textContent = waitingHere ? "Approval needed" : c.status;
    } else {
      statusPill.hidden = true;
    }

    // Active-elsewhere banner
    const activeBanner = el("active");
    const others = active.filter(row => row.id !== id);
    activeBanner.hidden = !id || !others.length;
    if (!activeBanner.hidden) {
      const first = others[0];
      activeBanner.href = first.pending || others.length === 1 ? link(first.id) : "/ui/agents";
      el("active-text").textContent = first.pending
        ? names[first.provider] + " · " + first.project + " needs approval"
        : others.length === 1 ? names[first.provider] + " · " + first.project + " is running"
        : others.length + " other tasks running";
    }

    // Intro vs Feed
    el("intro").hidden = !enabled || !!c;
    const previousTop = stream.scrollTop;
    const follow = !feed.childElementCount || stream.scrollHeight - stream.clientHeight - stream.scrollTop < 72;
    renderFeed(c?.events || []);
    if (c) stream.scrollTop = follow ? stream.scrollHeight : previousTop;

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
      requests.append(...pending.map(a => approval(a, c, selected)));
    }

    // Composer visibility & labels
    const place = c ? elsewhere(c, current, selected) : {};
    form.hidden = !enabled || current || !!place.locked;
    el("chips").hidden = el("scope").hidden = !!c;
    if (c) rememberBrain(c.project);
    el("label").textContent = c ? "Follow-up" : "Task";
    el("monitor").href="/ui/activity"+(c?"?task="+c.id:"");
    el("pad").href="/ui/pad"+(c?"?task="+c.id:"");
    if (c) promptField.placeholder = place.placeholder || "Send a follow-up to " + names[c.provider] + "…";
    else updateScopeHint();
    el("send").textContent = c ? "Send" : "Start task";
  }

  // Say where a conversation is open and what that allows. Two programs writing one
  // conversation lose messages, so the server enforces the same rules.
  let last, hereKey, delivered = 0;
  function elsewhere(c, current, selected) {
    const box = el("elsewhere"), action = el("elsewhere-action"), fresh = el("elsewhere-new");
    const host = here?.host, active = here?.phase === "working" || here?.phase === "waiting";
    let title = "", text = "", locked = false, placeholder = "", button = "";
    if (current || (!here && !c.viewOnly)) {
      box.hidden = true;
      return {};
    }
    const doing = {working: "Working in ", waiting: "Waiting for you in ", background: "Background task in ", idle: "Open in "};
    title = here ? doing[here.phase] + host : "Saved in the Antigravity app";
    if (c.provider === "codex") {
      text = delivered > Date.now() - 20000 ? "Message sent. It runs in " + host + " and appears here."
        : "Messages go to that session and use the permissions set there." + (active ? " Yours runs after this turn." : "")
          + " Answer its approvals on the Mac.";
      placeholder = "Message the session in " + host + "…";
    } else if (c.provider === "claude") {
      locked = !here.direct;
      text = here.direct ? "Send a message to continue this conversation. A message typed there but not sent may be lost."
        : here.phase === "waiting" ? (here.detail ? here.detail + ". " : "") + "Answer on the Mac, or stop the session to continue here."
        : active ? "Progress appears here. Stop the session to take over."
        : "Continue here closes that window's session first, so no messages are lost.";
      button = here.direct ? "" : active ? "Stop session" : "Continue here";
      placeholder = "Send a follow-up to " + names.claude + "…";
    } else {
      locked = true;
      text = (active ? "Progress appears here. " : "") + "Only the Antigravity app can continue this conversation.";
    }
    box.hidden = false;
    box.dataset.phase = here?.phase || "saved";
    el("elsewhere-title").textContent = title;
    el("elsewhere-text").textContent = text;
    action.hidden = !button;
    action.textContent = button;
    action.className = active ? "btn-danger-soft" : "";
    action.onclick = () => release(c, host, active);
    fresh.hidden = !c.viewOnly;
    fresh.href = "/ui/agents?new&agent=" + c.provider + "&project=" + encodeURIComponent(selected?.project || "");
    return {locked, placeholder};
  }
  async function release(c, host, active) {
    const question = active
      ? "Stop this session in " + host + "? Its current turn ends and any running command may be cut off. The conversation is kept."
      : "Close this session in " + host + " and continue here? The conversation is kept. A message typed there but not sent may be lost.";
    if (!confirm(question)) return;
    const action = el("elsewhere-action");
    action.disabled = true;
    action.textContent = active ? "Stopping…" : "Closing…";
    el("error").hidden = true;
    try {
      const body = new URLSearchParams({csrf: form.elements.csrf.value, id: c.id, phase: here?.phase || ""});
      const response = await fetch("/ui/agents/live", {method: "POST", body, signal: AbortSignal.timeout(30000)});
      if (response.redirected || response.status === 401) return location.assign("/ui/login");
      if (!response.ok) throw Error(await response.text());
      here = null;
    } catch (error) {
      showError(error.message);
    } finally {
      action.disabled = false;
      if (last) render(last);
      watch();
    }
  }
  async function watch() {
    clearTimeout(liveTimer);
    if (document.hidden || (!id && !browsing)) return;
    let data = null;
    try {
      const response = await fetch("/ui/agents/live" + (id ? "?id=" + encodeURIComponent(id) : ""),
        {cache: "no-store", signal: AbortSignal.timeout(25000)});
      if (response.status === 401) return location.assign("/ui/login");
      if (response.ok) data = await response.json();
    } catch { /* The connection label already reports lost contact. */ }
    if (browsing) workspace.observe(data);
    else if (data) {
      here = data.here || null;
      const key = JSON.stringify([here, delivered > Date.now() - 20000]);
      if (last?.chat && key !== hereKey) render(last);
      hereKey = key;
      poll();
    }
    clearTimeout(liveTimer);
    if (!document.hidden) liveTimer = setTimeout(watch, 4000);
  }

  function showError(message) {
    el("error").hidden = false;
    el("error").textContent = message;
  }

  let failures = 0;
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
      failures = 0;
      el("connection").hidden = true;
      el("connection").textContent = "";
    } catch (error) {
      failures = Math.min(5, failures + 1);
      el("connection").hidden = false;
      el("connection").textContent = "Reconnecting…";
    } finally {
      loading = false;
      if (refresh) { refresh = false; poll(true); }
      else if (!document.hidden) {
        const delay = failures ? Math.min(30000, 1000 * 2 ** failures) : (running ? 1000 : 5000);
        timer = setTimeout(poll, delay);
      }
    }
  }

  async function post(fields) {
    if (busy) return;
    busy = true;
    imageStatus();
    el("error").hidden = true;
    el("send").disabled = true;
    try {
      const upload = fields.action==="send" && attachments.length>0;
      let response;
      if (upload) {
        const body = new FormData();
        const {csrf,...task}=fields;
        body.append("fields",new URLSearchParams(task).toString());
        for (const {blob} of attachments) body.append("image",blob,"image.jpg");
        response=await fetch("/ui/agents/images",{method:"POST",body,cache:"no-store",
          headers:{"X-Orbit-CSRF":csrf},signal:AbortSignal.timeout(95000)});
      } else {
        const body = new URLSearchParams({csrf: form.elements.csrf.value, ...fields});
        response = await fetch("/ui/agents", {method: "POST", body, signal: AbortSignal.timeout(45000)});
      }
      if (response.redirected || response.status===401) {
        clearImages();
        return location.assign("/ui/login");
      }
      if (!response.ok) throw Error(await response.text());
      const result = await response.json();
      if (result.delivered) delivered = Date.now();
      if (result.queued) return location.assign("/ui/agents");
      if (result.id) {
        clearImages();
        promptField.value = "";
        resizePrompt();
        if (!id) return location.assign(link(result.id));
      }
    } catch (error) {
      if (fields.action==="send") clearImages();
      el("requests").dataset.key = "";
      showError(error.message + " Check the task before retrying.");
    } finally {
      busy = false;
      imageStatus();
      el("send").disabled = false;
      poll(true);
    }
  }

  el("queue").onclick=()=>{
    if(busy||id)return;
    if(preparing||attachments.length)return showError("Queue supports text tasks only.");
    if(!promptField.value.trim())return promptField.focus();
    if(confirm("Run automatically when this project has no active writer? Pending tasks expire on restart.")){
      post({...Object.fromEntries(new FormData(form)),action:"queue"});
    }
  };
  form.onsubmit = event => {
    event.preventDefault();
    if (preparing || busy) return;
    if (!promptField.value.trim() && !attachments.length) { promptField.focus(); return; }
    const fields=Object.fromEntries(new FormData(form));
    if (!promptField.value.trim()) fields.prompt="Describe the attached images.";
    post({action: "send", ...fields, id: id || "", run: run || ""});
  };
  el("desktop").onclick = async () => {
    if (!id || !run || busy) return;
    el("desktop").disabled = true;
    try { await post({action:"open-desktop",id,run}); }
    finally { el("desktop").disabled = false; }
  };
  el("stop").onclick = () => {
    el("stop").disabled = true;
    post({action: "stop", run}).finally(() => { el("stop").disabled = false; });
  };
  // Reconcile with the Mac after reconnecting. Only retry reads, never task actions.
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) { clearTimeout(timer); clearTimeout(liveTimer); }
    else { poll(true); watch(); }
  });
  window.addEventListener("online", () => { if (!document.hidden) poll(true); });
  window.addEventListener("pageshow", e => { if (e.persisted) { poll(true); watch(); } });
  if (browsing) workspace.show();
  poll();
  watch();
})();
