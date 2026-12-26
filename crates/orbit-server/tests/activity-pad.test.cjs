const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");
const tick = () => new Promise(resolve => setImmediate(resolve));

function page(name,request) {
  const read = file=>fs.readFileSync(__dirname+"/../src/ui/"+file,"utf8");
  const source=read(name==="pad"?"pad.rs":"activity.html");
  const elements={};
  function create(){
    return {value:"",dataset:{mode:"rewrite",csrf:"key"},style:{},children:[],selectedOptions:[{textContent:"Improve prompt"}],
      append(...children){this.children.push(...children)},replaceChildren(...children){this.children=children},
      focus(){},getContext(){return {fillRect(){}}},clientWidth:600};
  }
  for(const [,id] of source.matchAll(/\bid="?([a-z-]+)/g))elements[id]=create();
  if(name==="activity"){elements.range.value="86400";elements.metric.value="used";elements.sort.value="rss";}
  vm.runInNewContext(read(name+".js"),{
    document:{getElementById:key=>elements[key],createElement:create},confirm:()=>true,location:{search:""},
    URLSearchParams,setInterval(){},getComputedStyle:()=>({getPropertyValue:()=>"#fff"}),
    fetch:async(url,{body})=>{assert.equal(body.get("csrf"),"key");return Response.json(await request(Object.fromEntries(body)));},
  });
  return elements;
}

test("Prompt Pad previews context and requires fresh approval after edits",async()=>{
  const calls=[];
  const p=page("pad",fields=>{calls.push(fields);return {text:fields.action==="context"?"Project decisions":"Polished"};});
  p.project.value="example";await p.project.onchange();
  assert.equal(p.context.value,"Project decisions");
  p.draft.value="request";p.draft.oninput();p.model.value="openrouter:example";p.model.onchange();
  p.share.checked=true;p.context.value="edited";p.context.oninput();
  await p.improve.onclick();assert.equal(calls.length,1);
  p.share.checked=true;await p.improve.onclick();
  assert.equal(calls[1].context,"edited");assert.equal(calls[1].share,"yes");
  assert.equal(p.output.value,"Polished");assert.equal(p.draft.value,"request");
  p.project.value="another";const pending=p.project.onchange();
  assert.equal(p.context.value,"");assert.equal(p.result.hidden,true);await pending;
  assert.equal(calls.filter(f=>f.action==="save").length,0);
});

test("Activity loads without sampling and filters listener jobs by port",async()=>{
  const calls=[];
  const snapshot={at:Date.now()/1000,total:1024,tasks:[],thermal:"Normal",cpu:2,
    jobs:[{name:"<script>bad</script>",ports:[3000],pid:30,rss:512,cpu:1,age:6},{name:"shell",ports:[],pid:80,rss:2048,age:8}]};
  const a=page("activity",fields=>{
    calls.push(fields.action);
    return {samples:[],last:fields.action==="load"?null:snapshot,protections:[],audit:[]};
  });
  await tick();assert.deepEqual(calls,["load"]);assert.equal(a.snapshot.hidden,true);
  await a.refresh.onclick();assert.equal(a.snapshot.hidden,false);
  a.find.value="3000";a.find.oninput();assert.match(a.coverage.textContent,/1 of 2/);
  assert.match(a.rows.children[0].children[0].children[0].children[0].textContent,/^<script>/);
  assert.deepEqual(calls,["load","refresh"]);
});

test("Review without AI keeps the draft local and removes sharing consent",async()=>{
  const requests=[];
  const p=page("pad",fields=>requests.push(fields));
  p.draft.value="Check the migration";p.share.checked=true;
  p.preview.onclick();
  assert.equal(p.output.value,p.draft.value);
  assert.equal(p.share.checked,false);
  assert.equal(p.result.hidden,false);
  assert.deepEqual(requests,[]);
});

test("Rapid project changes discard earlier memory responses even when returning to the first project",async()=>{
  const wait=[];
  const p=page("pad",()=>new Promise(resolve=>wait.push(resolve)));
  p.project.value="a";const a=p.project.onchange();
  p.project.value="b";const b=p.project.onchange();
  p.project.value="a";const current=p.project.onchange();
  wait[2]({text:"current"});await current;
  wait[0]({text:"stale"});wait[1]({text:"unrelated"});await Promise.all([a,b]);
  assert.equal(p.context.value,"current");
});

test("History isolates each agent run and skips missing measurements",async()=>{
  const at=Math.floor(Date.now()/1000);
  const task={provider:"Codex",project:"Orbit",run:"run-one",since:at,progress:at};
  const a=page("activity",()=>({samples:[
    {at:at-300,cpu:5,used:999,turns:[["other",999,90]]},
    {at,cpu:8,used:1024,swap:3145728,turns:[[task.run,2097152,18]]}],
    last:{at,total:4096,jobs:[],tasks:[task]},protections:[],audit:[]}));
  await tick();
  a.scope.value=task.run;a.scope.onchange();
  assert.match(a.summary.textContent,/1 reading · peak 2.0 MiB/);
  a.metric.value="cpu";a.metric.onchange();
  assert.match(a.summary.textContent,/18.0%/);
  a.scope.value="";a.metric.value="swap";a.scope.onchange();
  assert.match(a.summary.textContent,/3.0 MiB/);
});

test("Saved prompts are explicit, reset consent and disappear on project switch",async()=>{
  const calls=[];
  const p=page("pad",fields=>{
    calls.push(fields);
    return {text:fields.action==="context"?"":JSON.stringify([{saved:1,draft:"<script>draft</script>",id:"p"}])};
  });
  p.feature.onclick();assert.match(p.draft.value,/Feature goal/);
  assert.equal(calls.length,0);
  await p.bookmark.onclick();
  assert.equal(calls[0].action,"bookmark");
  p.share.checked=true;p.bookmarks.children[0].children[0].onclick();
  assert.equal(p.share.checked,false);
  assert.equal(p.draft.value,"<script>draft</script>");
  p.project.value="other";await p.project.onchange();
  assert.equal(p.bookmarks.children.length,0);
  p.briefing.onclick();assert.equal(p.goal.value,"briefing");
  assert.deepEqual(calls.map(c=>c.action),["bookmark","context"]);
});

test("Persisting monitoring requires a separate action and supports removal",async()=>{
  const calls=[];
  const a=page("activity",f=>{
    calls.push(f.action);
    return {enabled:true,persistent:f.action==="persist",last:null,samples:[],protections:{},audit:[]};
  });
  await tick();assert.deepEqual(calls,["load"]);
  await a.persist.onclick();assert.match(a.persist.textContent,/Remove/);
  await a.persist.onclick();assert.deepEqual(calls,["load","persist","temporary"]);
});
