(() => {
  const $=id=>document.getElementById(id);
  const node=(tag,text,cls)=>{const n=document.createElement(tag);if(text!=null)n.textContent=text;if(cls)n.className=cls;return n;};
  const link=(label,url)=>{const a=node("a",label);a.href=url;return a;};
  const button=(label,click)=>{const b=node("button",label,"secondary");b.onclick=click;return b;};
  const ram=v=>v==null?"Unavailable":v>=1073741824?(v/1073741824).toFixed(2)+" GiB":(v/1048576).toFixed(1)+" MiB";
  const cpu=v=>v==null?"—":v.toFixed(1)+"%";
  const elapsed=s=>s<60?"<1m":s<3600?Math.floor(s/60)+"m":Math.floor(s/3600)+"h "+Math.floor(s%3600/60)+"m";
  const now=()=>Math.floor(Date.now()/1000);
  const selected=new URLSearchParams(location.search).get("task");
  let state, busy=false, nonce;
  async function send(action,fields={}){
    if(busy)return;
    busy=true;$("status").textContent=action==="load"?"":"Updating…";
    try{
      const body=new URLSearchParams({csrf:$("activity").dataset.csrf,action,...fields});
      const r=await fetch("/ui/activity",{method:"POST",body,cache:"no-store"});
      if(r.redirected)return location.assign("/ui/login");
      if(!r.ok)throw Error("This has changed or can’t be reached. Refresh, then try again on the Mac.");
      const data=await r.json();
      $("status").textContent="";
      if(data.nonce){
        nonce=data.nonce;const j=data.job;
        $("target").textContent=[j.name,"PID "+j.pid,j.project||j.tty,ram(j.rss),j.hint||"Check it yourself first"].join(" · ");
        $("confirm").showModal();return;
      }
      state=data;keep(render);
      if(action==="confirm")$("status").textContent=data.audit[0];
    }catch(e){$("status").textContent=e.message;}
    finally{busy=false;}
  }
  // Redrawing the lists keeps the control in use focused and opened details open.
  const box=(name,n)=>{n.dataset.key=name;return n;};
  function keep(draw){
    const root=$("activity"),at=document.activeElement,entry=at?.closest?.("[data-key]"),inside=!!at&&at!==document.body&&root.contains(at);
    const name=entry?.dataset.key,label=at?.textContent;
    const open=new Map(root.querySelectorAll?[...root.querySelectorAll("details[data-key]")].map(d=>[d.dataset.key,d.open]):[]);
    draw();
    if(root.querySelectorAll)for(const d of root.querySelectorAll("details[data-key]"))if(open.has(d.dataset.key))d.open=open.get(d.dataset.key);
    if(!inside||at.isConnected)return;
    const controls=[...root.querySelectorAll("[data-key]")].filter(n=>n.dataset.key===name).flatMap(n=>[...n.querySelectorAll("button,summary")]);
    (controls.find(n=>n.textContent===label)||controls[0]||$("refresh")).focus({preventScroll:true});
  }
  function chart(){
    if(!state?.last)return;
    const scope=$("scope").value;
    const agentMetric=v=>v==="used"||v==="cpu";
    for(const opt of $("metric").options||[])opt.disabled=!!scope&&!agentMetric(opt.value);
    if(scope&&!agentMetric($("metric").value))$("metric").value="used";
    const metric=$("metric").value,range=+$("range").value;
    const time=now(),points=[];
    for(const sample of state.samples){
      if(sample.at<time-range)continue;
      const turn=scope&&sample.turns.find(t=>t[0]===scope);
      const value=scope?(turn?turn[metric==="cpu"?2:1]:null):sample[metric];
      if(value!=null)points.push({at:sample.at,value});
    }
    const canvas=$("chart"),ctx=canvas.getContext("2d");
    canvas.hidden=!points.length;
    canvas.width=Math.max(canvas.clientWidth*2,300);canvas.height=240;
    if(!points.length){$("summary").textContent="No readings for this time yet.";return;}
    const format=v=>metric==="cpu"?cpu(v):metric==="temperature"?v.toFixed(1)+" °C":ram(v);
    const peak=Math.max(...points.map(p=>p.value)),max=metric==="used"&&!scope?Math.max(state.last.total,peak):Math.max(1,peak);
    ctx.fillStyle=getComputedStyle(canvas).getPropertyValue("--md-primary");
    for(const p of points){
      const h=Math.max(2,220*p.value/max);
      ctx.fillRect(Math.max(0,(1-(time-p.at)/range)*(canvas.width-6)),230-h,Math.max(3,canvas.width*270/range),h);
    }
    $("summary").textContent=points.length+(points.length===1?" reading":" readings")+" · peak "+format(peak)+" · latest "+format(points.at(-1).value)+" · gaps are missing readings";
  }
  function render(){
    const s=state.last;
    $("snapshot").hidden=!s;$("ask").hidden=!s;
    $("toggle").textContent=state.enabled?"Pause":"Enable";
    $("persist").disabled=!state.enabled&&!state.archiveError;
    $("persist").textContent=state.persistent||state.archiveError?"Remove saved history":"Resume after restart";
    if(state.archiveError)$("status").textContent="Saved history can’t be read. Remove it and try again.";
    $("alerts").textContent=state.alerts?"Mute alerts":"Enable alerts";
    $("stamp").textContent=s?"Checked "+new Date(s.at*1000).toLocaleString()+" · "+elapsed(now()-s.at)+" ago":"Choose Refresh to check this Mac.";
    if(state.error)$("status").textContent="The last automatic check failed. Choose Refresh to try again.";
    $("rules").replaceChildren();
    for(const [name,label] of Object.entries(state.protections||{})){
      const n=box("rule "+name,node("div",label,"entry"));n.append(button("Forget",()=>send("forget",{id:"00000000-0000-0000-0000-000000000000",name})));$("rules").append(n);
    }
    if(!s)return;
    const metrics={"RAM in use":ram(s.used),"RAM installed":ram(s.total),Pressure:({1:"Normal",2:"Warning",4:"Critical"})[s.pressure]||"Unavailable",Compressed:ram(s.compressed),Swap:ram(s.swap),CPU:cpu(s.cpu),Heat:s.thermal,Temperature:s.temperature==null?"—":s.temperature.toFixed(1)+" °C"};
    $("metrics").replaceChildren();
    for(const [label,value] of Object.entries(metrics)){const n=node("div",null,"metric");n.append(node("span",label),node("b",value));$("metrics").append(n);}
    $("budgets").replaceChildren();
    for(const b of s.budgets||[]){
      $("budgets").append(node("p",b.project+" · "+ram(b.rss)+" of "+ram(b.limit)+(b.rss>b.limit?" · Over its limit":" · Within its limit")));
    }
    const scope=$("scope"),previous=scope.value;
    const option=(value,label)=>{const n=node("option",label);n.value=value;return n;};
    scope.replaceChildren(option("","Mac"),...s.tasks.map(t=>option(t.run,t.provider+" · "+t.project+" · "+t.run.slice(0,6))));
    scope.value=s.tasks.some(t=>t.run===previous)?previous:"";
    chart();
    const day=state.samples.filter(p=>p.at>now()-86400);
    const peaks=day.map(p=>p.used).filter(n=>n!=null);
    $("day").textContent=day.length?day.length+" checks · "+new Set(day.flatMap(p=>p.turns.map(t=>t[0]))).size+" agent tasks · peak CPU "+cpu(Math.max(...day.map(p=>p.cpu)))+" · peak RAM "+(peaks.length?ram(Math.max(...peaks)):"unavailable")+" · "+day.filter(p=>p.pressure===2||p.pressure===4).length+" readings with high memory pressure":"Turn on checks every five minutes to build this report.";
    $("tasks").replaceChildren();
    if(!s.tasks.length)$("tasks").textContent="No Orbit tasks were running at this check.";
    for(const t of s.tasks){
      const n=box("task "+t.id,node("div",null,"entry")),info=node("div");
      const quiet=t.status==="Running"&&s.at-t.progress>600;
      info.append(link(t.provider+" · "+t.project,"/ui/agents?id="+t.id),node("small",[t.status,elapsed(s.at-t.since),"last event "+elapsed(s.at-t.progress)+" ago",quiet?"check progress":"",t.count?ram(t.rss)+" · "+cpu(t.cpu)+" · "+t.count+" processes":"Use not known"].filter(Boolean).join(" · ")));
      n.append(info,button("History",()=>{scope.value=t.run;chart();scope.focus();}),button("Show processes",()=>{$("find").value=t.id;rows();$("find").focus();}));$("tasks").append(n);
    }
    $("audit").replaceChildren(...state.audit.map(a=>node("p",a)));
    if(!state.audit.length)$("audit").textContent="Nothing stopped since Orbit started.";
    rows();
  }
  function rows(){
    const s=state?.last;if(!s)return;
    const query=$("find").value.toLowerCase().trim(),by=$("group").value,sort=$("sort").value;
    const groups=new Map(),tasks=new Map(s.tasks.map(t=>[t.id,t]));
    const jobs=s.jobs.filter(j=>(by!=="ports"||j.ports.length)&&(by!=="review"||j.hint)&&[j.name,j.project,j.tty,j.task,j.pid,...j.ports].join(" ").toLowerCase().includes(query)).sort((a,b)=>b[sort]-a[sort]);
    $("coverage").textContent=jobs.length+" of "+s.jobs.length+" processes · RAM shared between processes is counted in each. 100% CPU is one full core. "+(s.truncated?"Not every process is listed. ":"")+(s.portsAvailable?"":"Network ports could not be read. ")+(s.tasks.length?"You can’t stop processes while an agent is working.":"Only stand-alone development processes can be stopped.");
    $("rows").replaceChildren();
    for(const j of jobs){
      const key=by==="tty"?j.tty:by==="project"?j.project||"Unassigned":"";
      if(!groups.has(key))groups.set(key,[]);groups.get(key).push(j);
    }
    for(const [key,list] of groups){
      const group=box("group "+key,node(key?"details":"div"));
      if(key){group.open=key!=="Detached"&&key!=="Unassigned";group.append(node("summary",key+" · "+list.length+" jobs"));}
      let shown=0;
      function more(){
        const end=Math.min(shown+40,list.length);
        for(const j of list.slice(shown,end)){
          const n=box("job "+j.pid,node("div",null,"entry")),info=node("div"),actions=node("div",null,"actions");
          info.append(node("strong",j.name+" · "+ram(j.rss)+" · "+cpu(j.cpu)),node("small",["PID "+j.pid,j.tty,elapsed(j.age),j.project,j.ports.map(p=>":"+p).join(" "),j.hint,j.protected?"Protected":"",j.growth!=null?"Δ "+ram(j.growth):""].filter(Boolean).join(" · ")));
          const details=box("parent "+j.pid,node("details"));details.append(node("summary","Group "+j.group+" · parent "+j.parent));
          for(const child of s.jobs.filter(c=>c.parent===j.pid))details.append(node("small",child.name+" · "+child.pid+" · "+ram(child.rss)));
          info.append(details);
          const act=(label,action)=>{const b=button(label,()=>send(action,{id:j.id}));b.ariaLabel=label+": "+j.name+", PID "+j.pid;actions.append(b);};
          if(tasks.has(j.task))actions.append(link("Open task","/ui/agents?id="+j.task));
          if(j.hint){act("Keep today","keep");act("Later · 30m","snooze");}
          if(!j.protected)act("Protect","protect");
          if(j.eligible)act("Review stop","review");
          n.append(info,actions);group.append(n);
        }
        shown=end;if(shown<list.length){const b=button("Show more",()=>{b.remove();more();});group.append(b);}
      }
      more();$("rows").append(group);
    }
  }
  const project=new URLSearchParams(location.search).get("project");
  if(project)$("group").value="project";
  $("find").value=selected||project||"";$("find").oninput=rows;$("sort").onchange=$("group").onchange=rows;
  $("scope").onchange=$("range").onchange=$("metric").onchange=chart;
  $("refresh").onclick=()=>send("refresh");$("toggle").onclick=()=>send(state?.enabled?"pause":"enable");
  $("persist").onclick=()=>{
    if(state.persistent||state.archiveError)return send("temporary");
    if(confirm("Keep 24 hours of readings on this Mac and carry on checking whenever Orbit starts?"))return send("persist");
  };
  $("alerts").onclick=()=>send("alerts");$("clear").onclick=()=>{if(confirm("Pause the checks and clear their history?"))send("clear");};
  function decide(action){$("confirm").close();send(action,{id:nonce});}
  $("cancel").onclick=()=>decide("cancel");$("stop").onclick=()=>decide("confirm");$("confirm").oncancel=()=>send("cancel",{id:nonce});
  send("load");
  setInterval(()=>{if(!document.hidden&&!$("confirm").open&&state?.enabled)send("load");},60000);
})();
