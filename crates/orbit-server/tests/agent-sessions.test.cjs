const test=require("node:test");
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const read=file=>fs.readFileSync(__dirname+"/../src/ui/agents/"+file,"utf8");
const tick=()=>new Promise(resolve=>setImmediate(resolve));

function browser(search,history){
  const create=()=>({
    children:[],value:"",style:{},dataset:{},options:[],classList:{toggle(){}},
    append(...n){this.children.push(...n);},
    prepend(n){this.options.unshift(n);},
    replaceChildren(...n){this.children=n;if(n[0]?.value)this.value=n[0].value;},
    setAttribute(k,v){this[k]=v;},addEventListener(){},
  });
  const elements={};
  for(const [,id] of read("page.html").matchAll(/id="([^"]+)"/g))elements[id]=create();
  const el=k=>elements["agent-"+k];
  const providers=["codex","claude","antigravity"];
  const projects=[{path:"/mac/a",name:"Alpha",allowed:providers,default:"codex",edit:true},
    {path:"/mac/b",name:"Beta",allowed:["claude"],default:"claude"}];
  const chats=providers.map((provider,i)=>({id:String(i),title:"Task "+i,active:i<2,pending:i===1?2:0,
    status:i<2?"Running":"Interrupted",available:true,provider,project:"Alpha"}));
  const provider=create();provider.options=providers.map(value=>({value}));
  el("compose").elements={provider,project:create(),mode:create(),csrf:{value:"secret"}};
  const calls=[],opened=[];
  vm.runInNewContext(read("live.js"),{
    document:{...create(),hidden:true,getElementById:id=>elements[id],createElement:create,createTextNode:s=>({textContent:s})},
    Option:function(text,value){this.textContent=text;this.value=value;},
    window:create(),location:{search,assign:url=>opened.push(url)},URLSearchParams,AbortController,AbortSignal,clearTimeout,setTimeout,
    fetch:async(url,opts)=>{
      if(url.startsWith("/ui/agents/state"))return Response.json({chats,projects,queued:[],pending:[],revision:1});
      const fields=Object.fromEntries(opts.body);calls.push(fields);
      if(url==="/ui/activity")return Response.json({at:100,processes:{claude:4}});
      return history(fields);
    }
  });
  return {el,calls,opened};
}

test("Live totals count sessions, separate approvals and exclude interrupted history",async()=>{
  const {el,calls}=browser("",()=>assert.fail());
  await tick();
  assert.equal(el("count").textContent,"2 active in Orbit");
  assert.match(el("count-detail").textContent,/1 running · 1 awaiting approval/);
  assert.equal(el("running").children.length,2);
  assert.equal(el("recent-list").children.length,1);
  el("providers").children[1].onclick();
  assert.equal(el("running").children[0].href,"/ui/agents?id=1");
  assert.equal(el("running").children.length,1);
  assert.equal(calls.length,0);
});

test("Mac sessions merge newest first, respect allowed agents and open only the chosen thread",async()=>{
  const {el,calls,opened}=browser("?history",f=>{
    if(f.action==="open")return Response.json({id:"saved"});
    if(f.provider==="antigravity")return new Response("",{status:409});
    return Response.json({sessions:[{thread:f.provider+"-thread",title:"<title>",updated:f.project==="/mac/b"?8:f.provider==="claude"?4:1}]});
  });
  await tick();
  assert.equal(calls.length,3);
  assert.match(el("history-status").textContent,/Unavailable.*Antigravity/);
  assert.match(el("results").children[0].children[1].textContent,/Claude Code/);
  assert.equal(el("results").children[0].children[0].textContent,"<title>");
  el("all-projects").onclick();await tick();
  assert.equal(calls.filter(f=>f.project==="/mac/b").length,1);
  assert.match(el("results").children[0].children[1].textContent,/Beta/);
  await el("check-mac").onclick();
  assert.match(el("processes").textContent,/Claude Code 4/);
  assert.equal(el("count").textContent,"2 active in Orbit");
  await el("results").children[0].onclick();
  assert.deepEqual(calls.at(-1),{csrf:"secret",provider:"claude",project:"/mac/b",mode:"read",action:"open",thread:"claude-thread"});
  assert.deepEqual(opened,["/ui/agents?id=saved"]);
});

test("Switching providers discards stale responses and never auto-sends",async()=>{
  let release;
  const delayed=new Promise(resolve=>{release=resolve});
  const {el,calls}=browser("?history",f=>{
    if(f.provider==="codex")return delayed;
    return Response.json({sessions:[{thread:f.provider,title:f.provider,updated:2}]});
  });
  await tick();
  el("providers").children[1].onclick();
  await tick();
  release(Response.json({sessions:[{thread:"late",title:"late",updated:5}]}));
  await tick();
  assert.equal(el("results").children.length,1);
  assert.equal(el("results").children[0].children[0].textContent,"claude");
  assert.ok(calls.every(f=>f.action==="list"));
});
