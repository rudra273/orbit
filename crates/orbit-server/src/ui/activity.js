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
      if(!r.ok)throw Error("Unavailable or changed. Refresh and retry on the Mac.");
      const data=await r.json();
      $("status").textContent="";
      if(data.nonce){
        nonce=data.nonce;const j=data.job;
        $("target").textContent=[j.name,"PID "+j.pid,j.project||j.tty,ram(j.rss),j.hint||"Manual review"].join(" · ");
        $("confirm").showModal();return;
      }
      state=data;render();
      if(action==="confirm")$("status").textContent=data.audit[0];
    }catch(e){$("status").textContent=e.message;}
    finally{busy=false;}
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
    if(!points.length){$("summary").textContent="No scheduled readings for this range.";return;}
    const format=v=>metric==="cpu"?cpu(v):metric==="temperature"?v.toFixed(1)+" °C":ram(v);
    const peak=Math.max(...points.map(p=>p.value)),max=metric==="used"&&!scope?Math.max(state.last.total,peak):Math.max(1,peak);
    ctx.fillStyle=getComputedStyle(canvas).getPropertyValue("--accent");
    for(const p of points){
      const h=Math.max(2,220*p.value/max);
      ctx.fillRect(Math.max(0,(1-(time-p.at)/range)*(canvas.width-6)),230-h,Math.max(3,canvas.width*270/range),h);
    }
    $("summary").textContent=points.length+(points.length===1?" sample":" samples")+" · peak "+format(peak)+" · latest "+format(points.at(-1).value)+" · gaps indicate missing readings";
  }
  function render(){
    const s=state.last;
    $("snapshot").hidden=!s;$("ask").hidden=!s;
    $("toggle").textContent=state.enabled?"Pause":"Enable";
    $("persist").disabled=!state.enabled&&!state.archiveError;
    $("persist").textContent=state.persistent||state.archiveError?"Remove saved history":"Resume after restart";
    if(state.archiveError)$("status").textContent="Saved history unavailable. Remove it and retry.";
    $("alerts").textContent=state.alerts?"Mute alerts":"Enable alerts";
    $("stamp").textContent=s?"Checked "+new Date(s.at*1000).toLocaleString()+" · "+elapsed(now()-s.at)+" ago":"Refresh to inspect this Mac.";
    if(state.error)$("status").textContent="Last scheduled check failed. Retry with Refresh.";
    $("rules").replaceChildren();
    for(const [name,label] of Object.entries(state.protections||{})){
      const n=node("div",label,"entry");n.append(button("Forget",()=>send("forget",{id:"00000000-0000-0000-0000-000000000000",name})));$("rules").append(n);
    }
    if(!s)return;
    const metrics={"RAM estimate":ram(s.used),"Physical RAM":ram(s.total),Pressure:({1:"Normal",2:"Warning",4:"Critical"})[s.pressure]||"Unavailable",Compressed:ram(s.compressed),Swap:ram(s.swap),CPU:cpu(s.cpu),Thermal:s.thermal,Temperature:s.temperature==null?"—":s.temperature.toFixed(1)+" °C"};
    $("metrics").replaceChildren();
    for(const [label,value] of Object.entries(metrics)){const n=node("div",label);n.append(node("strong",value));$("metrics").append(n);}
    $("budgets").replaceChildren();
    for(const b of s.budgets||[]){
      $("budgets").append(node("p",b.project+" · "+ram(b.rss)+" RSS / "+ram(b.limit)+(b.rss>b.limit?" · Above threshold":" · Within threshold")));
    }
    const scope=$("scope"),previous=scope.value;
    const option=(value,label)=>{const n=node("option",label);n.value=value;return n;};
    scope.replaceChildren(option("","Mac"),...s.tasks.map(t=>option(t.run,t.provider+" · "+t.project+" · "+t.run.slice(0,6))));
    scope.value=s.tasks.some(t=>t.run===previous)?previous:"";
    chart();
    const day=state.samples.filter(p=>p.at>now()-86400);
    const peaks=day.map(p=>p.used).filter(n=>n!=null);
    $("day").textContent=day.length?day.length+" checks · "+new Set(day.flatMap(p=>p.turns.map(t=>t[0]))).size+" sampled turns · peak CPU "+cpu(Math.max(...day.map(p=>p.cpu)))+" · peak RAM "+(peaks.length?ram(Math.max(...peaks)):"unavailable")+" · "+day.filter(p=>p.pressure===2||p.pressure===4).length+" elevated pressure readings":"Enable monitoring to build your report.";
    $("tasks").replaceChildren();
    if(!s.tasks.length)$("tasks").textContent="No Orbit turns at this check.";
    for(const t of s.tasks){
      const n=node("div",null,"entry"),info=node("div");
      const quiet=t.status==="Running"&&s.at-t.progress>600;
      info.append(link(t.provider+" · "+t.project,"/ui/agents?id="+t.id),node("small",[t.status,elapsed(s.at-t.since),"last event "+elapsed(s.at-t.progress)+" ago",quiet?"check progress":"",t.count?ram(t.rss)+" · "+cpu(t.cpu)+" · "+t.count+" processes":"Unattributed"].filter(Boolean).join(" · ")));
      n.append(info,button("History",()=>{scope.value=t.run;chart();scope.focus();}),button("Show jobs",()=>{$("find").value=t.id;rows();$("find").focus();}));$("tasks").append(n);
    }
    $("audit").replaceChildren(...state.audit.map(a=>node("p",a)));
    if(!state.audit.length)$("audit").textContent="No approved stops this session.";
    rows();
  }
  function rows(){
    const s=state?.last;if(!s)return;
    const query=$("find").value.toLowerCase().trim(),group=$("group").value,sort=$("sort").value;
    const groups=new Map(),tasks=new Map(s.tasks.map(t=>[t.id,t]));
    const jobs=s.jobs.filter(j=>(group!=="ports"||j.ports.length)&&(group!=="review"||j.hint)&&[j.name,j.project,j.tty,j.task,j.pid,...j.ports].join(" ").toLowerCase().includes(query)).sort((a,b)=>b[sort]-a[sort]);
    $("coverage").textContent=jobs.length+" of "+s.jobs.length+" jobs · RSS can include shared pages. CPU uses 100% per core. "+(s.truncated?"Partial inventory. ":"")+(s.portsAvailable?"":"Ports unavailable. ")+(s.tasks.length?"Direct stops paused during agent work.":"Only eligible standalone development workers can be stopped.");
    $("rows").replaceChildren();
    for(const j of jobs){
      const key=group==="tty"?j.tty:group==="project"?j.project||"Unassigned":"";
      if(!groups.has(key))groups.set(key,[]);groups.get(key).push(j);
    }
    for(const [key,list] of groups){
      const box=node(key?"details":"div");
      if(key){box.open=key!=="Detached"&&key!=="Unassigned";box.append(node("summary",key+" · "+list.length+" jobs"));}
      let shown=0;
      function more(){
        const end=Math.min(shown+40,list.length);
        for(const j of list.slice(shown,end)){
          const n=node("div",null,"entry"),info=node("div"),actions=node("div",null,"actions");
          info.append(node("strong",j.name+" · "+ram(j.rss)+" · "+cpu(j.cpu)),node("small",["PID "+j.pid,j.tty,elapsed(j.age),j.project,j.ports.map(p=>":"+p).join(" "),j.hint,j.protected?"Protected":"",j.growth!=null?"Δ "+ram(j.growth):""].filter(Boolean).join(" · ")));
          const details=node("details");details.append(node("summary","Process group "+j.group+" · parent "+j.parent));
          for(const child of s.jobs.filter(c=>c.parent===j.pid))details.append(node("small",child.name+" · "+child.pid+" · "+ram(child.rss)));
          info.append(details);
          const act=(label,action)=>actions.append(button(label,()=>send(action,{id:j.id})));
          if(tasks.has(j.task))actions.append(link("Open task","/ui/agents?id="+j.task));
          if(j.hint){act("Keep today","keep");act("Later · 30m","snooze");}
          if(!j.protected)act("Protect","protect");
          if(j.eligible)act("Review stop","review");
          n.append(info,actions);box.append(n);
        }
        shown=end;if(shown<list.length){const b=button("Show more",()=>{b.remove();more();});box.append(b);}
      }
      more();$("rows").append(box);
    }
  }
  const project=new URLSearchParams(location.search).get("project");
  if(project)$("group").value="project";
  $("find").value=selected||project||"";$("find").oninput=rows;$("sort").onchange=$("group").onchange=rows;
  $("scope").onchange=$("range").onchange=$("metric").onchange=chart;
  $("refresh").onclick=()=>send("refresh");$("toggle").onclick=()=>send(state?.enabled?"pause":"enable");
  $("persist").onclick=()=>{
    if(state.persistent||state.archiveError)return send("temporary");
    if(confirm("Save 24 hours of host metrics on this Mac and resume monitoring whenever Orbit starts?"))return send("persist");
  };
  $("alerts").onclick=()=>send("alerts");$("clear").onclick=()=>{if(confirm("Pause monitoring and clear snapshots?"))send("clear");};
  function decide(action){$("confirm").close();send(action,{id:nonce});}
  $("cancel").onclick=()=>decide("cancel");$("stop").onclick=()=>decide("confirm");$("confirm").oncancel=()=>send("cancel",{id:nonce});
  send("load");
  setInterval(()=>{if(!document.hidden&&!$("confirm").open&&state?.enabled)send("load");},60000);
})();
