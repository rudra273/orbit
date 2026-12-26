(() => {
  'use strict';
  const el = name => document.getElementById("agent-" + name);
  const form = el("compose"), feed = el("feed"), stream = el("stream");
  const promptField = el("prompt");
  const listDesktop = el("list-desktop"), listMobile = el("list-mobile");
  const drawer = document.getElementById("agents-drawer");
  const params = new URLSearchParams(location.search);
  const id = params.get("id");
  const browsing = !id && params.has("history");
  if (browsing) {
    promptField.required = false;
    promptField.hidden = true;
    el("browse").href = "/ui/agents?new";
    el("browse").textContent = "New task";
  }
  // Share one set of form controls across the desktop toolbar and mobile sheet.
  if (window.matchMedia && "showPopover" in el("settings")) {
    const phone = window.matchMedia("(max-width: 860px)");
    const layout = () => { el("settings").popover = phone.matches ? "auto" : null; };
    layout();
    phone.addEventListener("change", layout);
  }
  let enabled = false, projects = [], running = 0;
  let revision, run, timer, busy = false, loading = false, refresh = false;

  // Keep only resized JPEG blobs and small canvas previews in this page.
  const attachments = [];
  let preparing = false, generation = 0;
  el("attachments").hidden = browsing;
  function imageStatus() {
    const count = attachments.length;
    el("image-status").dataset.idle = String(!preparing && !count);
    el("image-status").textContent = preparing ? "Preparing images…" :
      busy && count ? "Sending images…" :
      count ? count+" / 5 · tap an image to remove" : "Up to 5 images · paste or select";
    el("attach").disabled = el("camera").disabled = preparing || busy || count===5;
    promptField.required = !browsing && !count;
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
    if (browsing || busy || preparing || !files.length) return;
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

  function chooseProject() {
    const selected = projects.find(p => p.path === form.elements.project.value);
    if (!selected) return;
    for (const option of form.elements.provider.options) {
      option.disabled = option.value!=="all" && !selected.allowed.includes(option.value);
    }
    if(browsing){allProjects=false;providerFilter="";}
    form.elements.provider.value = browsing?"all":selected.default;
    form.elements.mode.value = !browsing && selected.edit ? "edit" : "read";
    updateScopeHint();
    if (browsing) loadSessions();
  }
  function serviceControls(){
    const p=projects.find(p=>p.path===form.elements.project.value);
    el("services").hidden=!!id||browsing||!p?.services;
    if(!p?.services)return;
    el("review-services").href="/ui/activity?project="+encodeURIComponent(p.name);
    el("start-services").onclick=()=>{
      if(promptField.value.trim()&&!confirm("Replace the current draft with a startup request?"))return;
      promptField.value="Check the local project documentation and listening ports for "+p.services+". Show me which services are running, what would change and the exact startup commands. Wait for my confirmation before starting any missing service. Do not stop existing processes.";
      resizePrompt();promptField.focus();
    };
  }
  form.elements.project.onchange = ()=>{chooseProject();serviceControls();if(browsing&&lastState)overview(lastState);};
  let sessions=[], lookup=0, providerFilter="", allProjects=false, lastState;
  let historyBusy=false, historyErrors=[], remaining=0, limit=30, controller, historyKey;
  const providers=["codex","claude","antigravity"];
  if(browsing) form.elements.provider.prepend(new Option("All agents","all"));

  function overview(data){
    lastState=data;
    const active=data.chats.filter(c=>c.active);
    const waiting=active.filter(c=>c.pending).length;
    const stopping=active.filter(c=>!c.pending&&c.status==="Stopping").length;
    const queued=(data.queued||[]).filter(q=>!q.failed).length;
    el("overview").hidden=!!id;
    el("browse").textContent=browsing?"New task":"Sessions · "+active.length;
    if(id)return;
    el("count").textContent=active.length+" active in Orbit";
    el("from-mac").hidden=browsing;
    el("count-detail").textContent=[(active.length-waiting-stopping)+" running",waiting+" awaiting approval",stopping?stopping+" stopping":"",queued?queued+" queued":"",providerFilter?"Showing "+names[providerFilter]:""].filter(Boolean).join(" · ");
    const buttons=el("providers");
    if(!buttons.children.length){
      for(const provider of providers){
        const b=document.createElement("button");
        b.type="button";
        b.append(document.createElement("strong"),document.createTextNode(names[provider]));
        b.onclick=()=>{
          providerFilter=providerFilter===provider?"":provider;
          if(browsing){
            form.elements.provider.value=providerFilter||"all";
            form.elements.mode.value="read";updateScopeHint();loadSessions();
          }
          overview(lastState);
        };
        buttons.append(b);
      }
    }
    providers.forEach((provider,i)=>{
      const n=active.filter(c=>c.provider===provider).length;
      const b=buttons.children[i];
      b.children[0].textContent=n;
      b.setAttribute("aria-label",names[provider]+" · "+n+" active · filter sessions");
      b.setAttribute("aria-pressed",String(provider===providerFilter));
      b.disabled=browsing&&!projects.some(p=>(allProjects||p.path===form.elements.project.value)&&p.allowed.includes(provider));
    });
    const matches=row=>!providerFilter||row.provider===providerFilter;
    const list=active.filter(matches);
    el("dashboard").hidden=!list.length;
    renderTaskList(el("running"),list);
    if(!browsing){
      const recent=data.chats.filter(row=>!row.active&&row.available&&matches(row))
        .sort((a,b)=>(b.updated||0)-(a.updated||0)).slice(0,6);
      el("recent").hidden=!recent.length;
      renderTaskList(el("recent-list"),recent);
    }
  }

  function showMatches(){
    historyKey=JSON.stringify(lastState?.chats.map(c=>[c.id,c.status,!!c.pending]));
    const q=el("filter").value.trim().toLowerCase();
    const visible=sessions.filter(row=>[row.title,row.project.name,names[row.provider]].join(" ").toLowerCase().includes(q));
    const problems=historyErrors.length?"Unavailable · "+historyErrors.slice(0,3).join(", ")+(historyErrors.length>3?" and "+(historyErrors.length-3)+" more":"")+". Retry with Refresh.":"";
    el("history-status").textContent=[visible.length+" saved",remaining?"Checking "+remaining+" more…":"",problems].filter(Boolean).join(" · ");
    el("filter").hidden=!sessions.length;
    const rows=visible.slice(0,limit).map(row=>{
      const button=document.createElement("button");
      button.type="button";button.className="history-row";
      const title=document.createElement("strong");title.textContent=row.title;
      const subtitle=document.createElement("span");
      const date=row.updated?new Date(row.updated*1000).toLocaleString():"";
      const chat=lastState?.chats.find(c=>c.id===row.linked);
      const state=chat?.active?(chat.pending?"Approval needed":chat.status):chat?"Open in Orbit":"Preview";
      const stale=chat&&!chat.active&&chat.updated&&row.updated>chat.updated+5;
      subtitle.textContent=[names[row.provider],row.project.name,date,state,stale?"Mac history is newer than the Orbit preview":""].filter(Boolean).join(" · ");
      button.append(title,subtitle);
      button.onclick=()=>chat?location.assign(link(chat.id)):loadSessions(row);
      return button;
    });
    if(visible.length>limit){
      const more=document.createElement("button");more.type="button";more.textContent="Show more";
      more.onclick=()=>{limit+=30;showMatches();};rows.push(more);
    }
    el("results").replaceChildren(...rows);
  }
  el("filter").oninput=()=>{limit=30;showMatches();};
  el("all-projects").onclick=()=>{
    allProjects=!allProjects;
    providerFilter="";
    form.elements.provider.value="all";
    form.elements.mode.value="read";
    updateScopeHint();overview(lastState);loadSessions();
  };
  el("check-mac").onclick=async()=>{
    const b=el("check-mac"),out=el("processes");
    b.disabled=true;out.textContent="Checking Mac processes…";
    try{
      const body=new URLSearchParams({csrf:form.elements.csrf.value,action:"agent-processes"});
      const response=await fetch("/ui/activity",{method:"POST",body,cache:"no-store",signal:AbortSignal.timeout(15000)});
      if(!response.ok||response.redirected)throw Error();
      const data=await response.json();
      out.textContent="Unassigned processes at "+new Date(data.at*1000).toLocaleTimeString()+" · "+providers.map(k=>names[k]+" "+(data.processes[k]||0)).join(" · ")+". "+(data.truncated?"Partial scan. ":"")+"May include helpers or idle clients. Finish external work before resuming a saved chat.";
    }catch{out.textContent="Mac inventory unavailable. Check Activity and retry.";}
    finally{b.disabled=false;}
  };

  async function loadSessions(open=null){
    const token=++lookup;
    controller?.abort();controller=new AbortController();
    const signal=controller.signal;
    const selected=form.elements.project.value;
    const targets=projects.filter(p=>allProjects||p.path===selected);
    for(const opt of form.elements.provider.options){
      opt.disabled=opt.value!=="all"&&!targets.some(p=>p.allowed.includes(opt.value));
    }
    const jobs=targets.flatMap(project=>project.allowed.filter(k=>!providerFilter||k===providerFilter).map(provider=>({provider,project})));
    const mode=providerFilter?form.elements.mode.value:"read";
    const request=async({provider,project,thread})=>{
      const body=new URLSearchParams({csrf:form.elements.csrf.value,provider,project:project.path,mode,action:thread?"open":"list"});
      if(thread)body.set("thread",thread);
      const response=await fetch("/ui/agents/history",{method:"POST",body,signal:AbortSignal.any([signal,AbortSignal.timeout(50000)])});
      if(response.redirected||response.status===401){location.assign("/ui/login");throw Error("Sign in again.");}
      if(!response.ok)throw Error(await response.text());
      return response.json();
    };
    historyBusy=true;
    el("error").hidden=true;el("results").inert=!!open;
    el("send").disabled=true;
    el("all-projects").textContent=allProjects?"Selected project":"All projects";
    el("history-hint").textContent=(allProjects?"All enabled projects":targets[0]?.name||"Choose a project")+" · "+(names[providerFilter]||"All agents")+". Opening a saved chat loads a preview. Send resumes it. Existing Orbit chats keep their permissions. Antigravity shows CLI/ACP history only.";
    try{
      if(open){
        el("history-status").textContent="Opening conversation…";
        const result=await request(open);
        if(token===lookup)location.assign(link(result.id));
        return;
      }
      sessions=[];historyErrors=[];remaining=jobs.length;limit=30;el("filter").value="";showMatches();
      // Limit concurrent provider CLI processes, including for an all-project scan.
      async function worker(){
        while(jobs.length&&token===lookup){
          const job=jobs.shift();
          try{
            const result=await request(job);
            if(token!==lookup)return;
            for(const row of result.sessions)sessions.push({...row,...job});
            sessions.sort((a,b)=>b.updated-a.updated);
          }catch{
            if(token!==lookup)return;
            historyErrors.push(names[job.provider]+" / "+job.project.name);
          }
          remaining--;showMatches();
        }
      }
      await Promise.all([worker(),worker()]);
    }catch(error){
      if(token===lookup)el("history-status").textContent=error.message+" Tap Refresh to retry.";
    }finally{
      if(token===lookup){
        historyBusy=false;el("send").disabled=false;el("results").inert=false;
      }
    }
  }
  function syncProjects(next) {
    if (JSON.stringify(next) === JSON.stringify(projects)) return;
    const select = form.elements.project;
    const previous = select.value;
    const old = projects.find(p => p.path === previous);
    projects = next;
    select.replaceChildren(...projects.map(p => new Option(p.name, p.path)));
    const kept = projects.find(p => p.path === previous);
    if (kept) select.value = previous;
    if(browsing&&!projects.length){lookup++;controller?.abort();sessions=[];el("results").replaceChildren();return;}
    if(browsing&&allProjects&&kept){loadSessions();return;}
    if (!kept || JSON.stringify(kept) !== JSON.stringify(old)) chooseProject();
  }

  function resizePrompt() {
    if (!promptField) return;
    promptField.style.height = "auto";
    promptField.style.height = Math.min(promptField.scrollHeight, 176) + "px";
  }

  const names = {codex: "Codex", claude: "Claude Code", antigravity: "Antigravity"};
  function modeName(provider, edit) {
    if(provider==="all")return edit?"Edit mode":"Review first";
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
      all:"Review first uses read-only mode for Codex and Claude Code, and review mode for Antigravity. Choose one agent to change permissions.",
      codex: edit ? "Codex can edit this project without asking for each change." : "Codex starts with read-only shell access and asks before making changes.",
      claude: edit ? "Claude Code requests approval for edits and commands under its manual permission rules." : "Claude Code can read, search and list files. Shell and editing tools are off.",
      antigravity: edit ? "Antigravity can edit workspace files automatically. Your CLI rules also apply." : "Antigravity asks before edits and commands unless your CLI rules already allow them."
    };
    el("scope").textContent = el("settings-help").textContent = hints[provider];
    form.elements.mode.disabled=provider==="all";
    const project = browsing&&allProjects?"All projects":form.elements.project.selectedOptions?.[0]?.textContent;
    el("selection").textContent = [project, names[provider]||"All agents"].filter(Boolean).join(" · ");
    el("access").textContent = modeName(provider, edit);
    el("access").dataset.edit = String(edit);
    promptField.placeholder = "What should " + names[provider] + " work on?";
  }
  form.elements.provider.onchange = () => {
    if(browsing){
      providerFilter=form.elements.provider.value==="all"?"":form.elements.provider.value;
      if(lastState)overview(lastState);
    }
    form.elements.mode.value = "read";
    updateScopeHint();
    if (browsing) loadSessions();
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
      a.onclick = () => { if (drawer?.matches(":popover-open")) drawer.hidePopover(); };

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
    const c = data.chat;
    const selected = data.chats.find(row => row.id === id);
    const active = data.chats.filter(row => row.active);
    running = active.length;
    const pendingCount = data.pending.length;
    enabled = c ? !!selected?.available : data.projects.length > 0;
    el("setup").hidden = enabled;
    if (!id) syncProjects(data.projects);
    serviceControls();
    el("desktop").hidden = !(c?.provider==="codex" && c.thread && selected?.available);
    el("manage").hidden = !!c;
    el("browse").hidden = false;
    overview(data);
    el("queue").hidden=!!id||browsing;
    for(const list of [el("queue-list"),el("mobile-queue")]){
      list.replaceChildren();
      for(const row of data.queued||[]){
        const b=document.createElement("button");
        b.className="secondary";b.textContent=(row.failed?"Unable to start · dismiss · ":"Cancel queued · ")+row.title;
        b.onclick=()=>post({action:"cancel-queued",queued:row.id});
        list.append(b);
      }
    }
    renderTaskList(listDesktop, data.chats);
    renderTaskList(listMobile, data.chats);
    if (browsing) {
      el("heading").textContent = "Sessions";
      if(!historyBusy&&sessions.length&&historyKey!==JSON.stringify(data.chats.map(c=>[c.id,c.status,!!c.pending])))showMatches();
      el("history").hidden = !enabled;
      form.hidden = !enabled;
      el("scope").hidden = !enabled;
      el("send").textContent = "Refresh";
      return;
    }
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
      ctx.replaceChildren(proj, mode);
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
      statusPill.hidden = false;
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
    el("intro").hidden = !enabled || !!c || running > 0 || browsing;
    const previousTop = stream.scrollTop;
    const follow = !feed.childElementCount || stream.scrollHeight - stream.clientHeight - stream.scrollTop < 72;
    const entries = (c?.events || []).map(renderEvent);
    feed.replaceChildren(...entries);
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
    form.hidden = !enabled || current;
    el("config").hidden = el("settings").hidden = !!c;
    el("scope").hidden = form.hidden || !!c;
    el("label").textContent = c ? "Follow-up" : "Task";
    el("monitor").href="/ui/activity"+(c?"?task="+c.id:"");
    el("pad").href="/ui/pad"+(c?"?task="+c.id:"");
    el("mobile-activity").href=el("monitor").href;el("mobile-pad").href=el("pad").href;
    if (c) promptField.placeholder = "Send a follow-up to " + names[c.provider] + "…";
    else updateScopeHint();
    el("send").textContent = c ? "Send" : "Start task";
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
        response = await fetch("/ui/agents", {method: "POST", body, signal: AbortSignal.timeout(15000)});
      }
      if (response.redirected || response.status===401) {
        clearImages();
        return location.assign("/ui/login");
      }
      if (!response.ok) throw Error(await response.text());
      const result = await response.json();
      if(result.queued){promptField.value="";resizePrompt();revision=undefined;}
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
    if(busy||id||browsing)return;
    if(preparing||attachments.length)return showError("Queue supports text tasks only.");
    if(!promptField.value.trim())return promptField.focus();
    if(confirm("Run automatically when this project has no active writer? Pending tasks expire on restart.")){
      post({...Object.fromEntries(new FormData(form)),action:"queue"});
    }
  };
  form.onsubmit = event => {
    event.preventDefault();
    if (browsing) return loadSessions();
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
    if (document.hidden) clearTimeout(timer);
    else poll(true);
  });
  window.addEventListener("online", () => { if (!document.hidden) poll(true); });
  window.addEventListener("pageshow", e => { if (e.persisted) poll(true); });
  poll();
})();
