const test=require("node:test");
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const read=file=>fs.readFileSync(__dirname+"/../src/ui/agents/"+file,"utf8");
const tick=()=>new Promise(resolve=>setTimeout(resolve,5));
const NOW=Math.floor(Date.now()/1000);

function browser(search,{history=()=>Response.json({sessions:[],errors:[]}),live,chat,chats,pending=[],confirm=()=>true}={}){
  const create=()=>({
    children:[],value:"",style:{},dataset:{},options:[],classList:{toggle(){}},
    append(...n){this.children.push(...n);},
    replaceChildren(...n){this.children=n;},
    querySelectorAll(){return this.children.flatMap(n=>n.querySelectorAll?[n,...n.querySelectorAll()]:[]);},focus(){},
    setAttribute(k,v){this[k]=v;},addEventListener(){},
  });
  const elements={};
  for(const [,id] of read("page.html").matchAll(/id="([^"]+)"/g))elements[id]=create();
  const el=k=>elements["agent-"+k];
  const providers=["codex","claude","antigravity"];
  const projects=[{path:"/mac/a",name:"Alpha",allowed:providers,default:"codex",edit:true},
    {path:"/mac/b",name:"Beta",allowed:["claude"],default:"claude",edit:false}];
  chats??=providers.map((provider,i)=>({id:String(i),run:"run"+i,title:"Task "+i,active:i<2,pending:i===1?2:0,
    status:i<2?"Running":"Interrupted",available:true,provider,project:"Alpha",since:NOW-120,latest:"Command: cargo test"}));
  const provider=create();provider.options=providers.map(value=>({value}));
  const project=create();project.replaceChildren=function(...n){this.children=n;this.value=n[0]?.value;};
  el("compose").elements={provider,project,mode:create(),csrf:{value:"secret"}};
  const calls=[],opened=[],released=[],posted=[];
  vm.runInNewContext(read("workspace.js")+"\n"+read("live.js"),{
    document:{...create(),hidden:false,getElementById:id=>elements[id],createElement:create,createTextNode:s=>({textContent:s})},
    Option:function(text,value){this.textContent=text;this.value=value;},confirm,
    window:create(),location:{search,pathname:"/ui/agents",assign:url=>opened.push(url)},history:{replaceState(){}},
    URLSearchParams,AbortController,AbortSignal,clearTimeout,setTimeout:()=>0,
    fetch:async(url,opts)=>{
      if(url.startsWith("/ui/agents/state"))return Response.json({chats,projects,queued:[],pending,revision:1,chat});
      if(url.startsWith("/ui/agents/live")){
        if(opts.method==="POST"){released.push(Object.fromEntries(opts.body));return Response.json({});}
        return live?Response.json(live):new Response("",{status:500});
      }
      const fields=Object.fromEntries(opts.body);
      if(url==="/ui/agents"){posted.push(fields);return Response.json({});}
      calls.push(fields);
      if(url==="/ui/activity")return Response.json({at:100,processes:{claude:4}});
      return history(fields);
    }
  });
  return {el,calls,opened,released,posted};
}
const session=(thread,phase,extra={})=>({thread,phase,title:"Mac "+thread,host:"Claude desktop",project:"Alpha",path:"/mac/a",
  available:true,since:NOW-60,updated:NOW-60,linked:null,...extra});
const scan=(claude,extra={})=>({at:NOW,providers:{codex:{ok:true,sessions:[]},claude:{ok:true,sessions:claude},antigravity:{ok:true,sessions:[]}},...extra});
const text=n=>[n.textContent,...(n.children||[]).map(text)].filter(Boolean).join(" ");

test("Counts include verified running sessions only, never idle windows or interrupted history",async()=>{
  const {el}=browser("?agent=claude",{live:scan([session("w","working"),session("q","waiting",{detail:"permission prompt"}),
    session("i","idle"),session("b","background")])});
  await tick();
  const [all,codex,claude,agy]=el("filters").children;
  assert.equal(all.children[1].textContent,4);
  assert.equal(claude["aria-pressed"],"true");
  assert.equal(codex.children[1].textContent,1);
  assert.equal(claude.children[1].textContent,3);
  assert.equal(claude.children[1].dataset.state,"attention");
  assert.equal(agy.children[1].textContent,0);
  const running=el("running").children.map(text);
  assert.equal(running.length,3);
  assert.match(running[0],/Task 1.*Claude Code · Alpha · Orbit.*2 approvals needed · 2 min.*Review/);
  assert.match(running[1],/Mac q.*Claude desktop.*Waiting for you.*permission prompt/);
  assert.equal(el("open-count").textContent,2);
  assert.match(text(el("open-list")),/Open, idle/);
  await el("check-mac").onclick();
  assert.match(el("processes").textContent,/Claude Code 4/);
  assert.equal(claude.children[1].textContent,3);
});

test("A failed Mac check is shown as unknown instead of zero",async()=>{
  const {el}=browser("?agent=antigravity");
  await tick();
  assert.equal(el("filters").children[3].children[1].textContent,"–");
  assert.equal(el("filters").children[1].children[1].textContent,"1+");
  assert.equal(el("filters").children[0].children[1].textContent,"2+");
  assert.match(el("running-status").textContent,/Could not check your Mac/);
});

test("A filter loads only its agent, and recents hide open sessions and filter by project",async()=>{
  const {el,calls,opened}=browser("?agent=codex",{live:scan([session("held","idle")]),history:f=>{
    if(f.action==="open")return Response.json({id:"saved"});
    return Response.json({errors:[],sessions:f.provider==="codex"?[]:[
      {thread:"held",title:"Held",project:"Alpha",updated:NOW},
      {thread:"new",title:"<Newest>",preview:"last reply",project:"Beta",updated:NOW-90},
      {thread:"old",title:"Old",project:"Alpha",updated:NOW-900}]});
  }});
  await tick();
  assert.deepEqual(calls.map(f=>f.provider),["codex"]);
  el("filters").children[2].onclick();
  await tick();
  assert.deepEqual(calls.map(f=>[f.action,f.provider]),[["recent","codex"],["recent","claude"]]);
  assert.deepEqual(el("results").children.map(r=>text(r).split(" ")[0]),["<Newest>","Old"]);
  assert.match(text(el("results").children[0]),/last reply/);
  el("recent-project").value="Alpha";el("recent-project").onchange();
  assert.equal(el("results").children.length,1);
  el("recent-project").value="";el("filter").value="newest";el("filter").oninput();
  assert.equal(el("results").children.length,1);
  await el("results").children[0].children[0].onclick();
  assert.deepEqual(calls.at(-1),{csrf:"secret",action:"open",provider:"claude",project:"/mac/b",mode:"read",thread:"new"});
  assert.deepEqual(opened,["/ui/agents?id=saved"]);
});

test("Projects offer the last session and a new conversation",async()=>{
  const {el,opened}=browser("?agent=claude",{chats:[],live:scan([session("m","idle",{linked:null})]),
    history:f=>Response.json(f.action==="open"?{id:f.thread}:{errors:[],sessions:[{thread:"b",title:"B",project:"Beta",updated:NOW-5}]})});
  await tick();
  const [beta,alpha]=el("projects").children;
  assert.match(text(beta),/Beta.*Continue last New/);
  assert.equal(beta.children[1].children[1].href,"/ui/agents?new&agent=claude&project=Beta");
  alpha.children[1].children[0].onclick();
  await tick();
  assert.deepEqual(opened,["/ui/agents?id=m"]);
});

const open=(provider,here,extra={})=>{
  const row={id:"c",run:"r",provider,title:"T",status:"Ready",project:"Alpha",available:true,active:false,pending:0};
  return browser("?id=c",{chats:[row],chat:{...row,project:"/mac/a",events:[],...extra},live:scan([],{here})});
};
test("An idle Claude app session takes messages, but a terminal window closes only when asked",async()=>{
  const app=open("claude",session("t","idle",{direct:true}));
  await tick();
  assert.equal(app.el("compose").hidden,false);
  assert.equal(app.el("elsewhere-action").hidden,true);
  const busy=open("claude",session("t","working"));
  await tick();
  assert.equal(busy.el("compose").hidden,true);
  assert.equal(busy.el("elsewhere-action").textContent,"Stop session");
  const {el,released}=open("claude",session("t","idle",{host:"Terminal"}));
  await tick();
  assert.equal(el("compose").hidden,true);
  assert.equal(el("elsewhere-action").textContent,"Continue here");
  await el("elsewhere-action").onclick();
  assert.deepEqual(released,[{csrf:"secret",id:"c",phase:"idle"}]);
  const free=open("claude",null);
  await tick();
  assert.equal(free.el("compose").hidden,false);
  assert.equal(free.el("elsewhere").hidden,true);
});
test("An open Codex session takes messages, and Antigravity desktop is view only",async()=>{
  const codex=open("codex",session("t","working",{host:"Codex desktop"}));
  await tick();
  assert.equal(codex.el("compose").hidden,false);
  assert.match(codex.el("elsewhere-text").textContent,/permissions set there/);
  assert.equal(codex.el("elsewhere-action").hidden,true);
  const agy=open("antigravity",null,{viewOnly:true});
  await tick();
  assert.equal(agy.el("compose").hidden,true);
  assert.equal(agy.el("elsewhere-new").href,"/ui/agents?new&agent=antigravity&project=Alpha");
});

test("All agents share one list, newest first, and open with their own agent",async()=>{
  const {el,calls}=browser("",{chats:[],live:{at:NOW,providers:{codex:{ok:true,sessions:[session("c","working")]},
    claude:{ok:true,sessions:[session("w","waiting")]},antigravity:{ok:true,sessions:[]}}},
    history:f=>f.action==="open"?Response.json({id:"x"}):f.provider==="antigravity"?new Response("down",{status:500}):
      Response.json({errors:[],sessions:[{thread:"same",title:f.provider+" old",project:"Alpha",updated:f.provider==="codex"?NOW-9:NOW-5}]})});
  await tick();
  assert.deepEqual(calls.map(f=>f.provider),["codex","claude","antigravity"]);
  const running=el("running").children.map(text);
  assert.match(running[0],/Mac w Claude Code.*Waiting for you/);
  assert.match(running[1],/Mac c Codex.*Working/);
  assert.deepEqual(el("results").children.map(r=>text(r).split(" ")[0]),["claude","codex"]);
  assert.match(el("recent-status").textContent,/Could not load Antigravity/);
  assert.equal(el("new").href,"/ui/agents?new");
  await el("results").children[1].children[0].onclick();
  assert.equal(calls.at(-1).provider,"codex");
});

const waiting=details=>{
  const row={id:"c",run:"r",provider:"codex",title:"T",status:"Running",project:"Alpha",available:true,active:true,pending:1};
  return browser("?id=c",{chats:[row],chat:{...row,project:"/mac/a",events:[]},live:scan([]),
    pending:[{id:"ask",kind:"Run command",details:JSON.stringify(details)}]});
};
test("A request shows agent, project, folder and exact command, with Deny before Approve",async()=>{
  const {el,posted}=waiting({command:"rm -rf build",cwd:"/mac/a",reason:"Clean up"});
  await tick();
  const [box]=el("requests").children;
  assert.match(text(box),/Run command Clean up Agent Codex Project Alpha Folder \/mac\/a rm -rf build Full request/);
  const [deny,approve]=box.children.at(-1).children;
  assert.deepEqual([deny.textContent,approve.textContent],["Deny","Approve"]);
  assert.equal(box.children.at(-2).open,false);
  deny.onclick();
  assert.deepEqual([deny.disabled,approve.disabled],[true,true]);
  await tick();
  assert.deepEqual(posted,[{csrf:"secret",action:"decline",approval:"ask",run:"r"}]);
  const unknown=waiting({itemId:"x"});
  await tick();
  assert.equal(unknown.el("requests").children[0].children.at(-2).open,true);
});

test("A request opens in full when it asks for more than its summary shows",async()=>{
  for(const more of [{additionalPermissions:{network:true}},{grantRoot:"/mac"},{networkApprovalContext:{host:"x"}}]){
    const {el}=waiting({command:"ls",cwd:"/mac/a",...more});
    await tick();
    assert.equal(el("requests").children[0].children.at(-2).open,true,Object.keys(more)[0]);
  }
  const {el}=waiting({command:"ls",cwd:"/mac/a",grantRoot:"/mac"});
  await tick();
  assert.match(text(el("requests").children[0]),/Asks to change anything in \/mac/);
});
test("Stopping from the list asks first and names the task",async()=>{
  const asked=[];
  let yes=false;
  const {el,posted}=browser("",{live:scan([]),confirm:q=>{asked.push(q);return yes;}});
  await tick();
  const stop=el("running").children.flatMap(r=>r.children).find(n=>n.textContent==="Stop");
  stop.onclick();
  await tick();
  assert.match(asked[0],/Stop “Task 0”/);
  assert.equal(posted.length,0);
  yes=true;
  stop.onclick();
  await tick();
  assert.equal(posted[0].run,"run0");
});
