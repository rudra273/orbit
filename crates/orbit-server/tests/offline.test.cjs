const test=require("node:test");
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const source=fs.readFileSync(__dirname+"/../src/ui/install/offline.js","utf8");
const CSS="/ui/assets/orbit.css?v=1";

function worker(reply){
  const on={},stores=new Map([["orbit-offline-old",new Map()],["other",new Map()]]),fetched=[];
  const key=request=>typeof request==="string"?request:new URL(request.url).pathname+new URL(request.url).search;
  const caches={
    open:async name=>{if(!stores.has(name))stores.set(name,new Map());
      return {addAll:async list=>list.forEach(url=>stores.get(name).set(url,"kept "+url))};},
    keys:async()=>[...stores.keys()],delete:async name=>stores.delete(name),
    match:async request=>{for(const s of stores.values())if(s.has(key(request)))return s.get(key(request));}
  };
  vm.runInNewContext('const KEEP=["/ui/offline","'+CSS+'"],VERSION="new";\n'+source,{
    caches,URL,Response,self:{location:{origin:"https://orbit"},addEventListener(k,f){on[k]=f;},skipWaiting(){}},
    fetch:async request=>{fetched.push(key(request));return reply();}
  });
  const wait=async kind=>{let work;on[kind]({waitUntil(p){work=p;}});await work;};
  const ask=(path,o={})=>{let answer;
    on.fetch({request:{url:"https://orbit"+path,method:"GET",mode:"navigate",...o},respondWith(p){answer=p;}});return answer;};
  return {wait,ask,stores,fetched};
}
const down=()=>{throw Error("offline");};

test("Pages come from Orbit and are never stored",async()=>{
  const w=worker(()=>new Response("private"));
  await w.wait("install");await w.wait("activate");
  assert.equal(await (await w.ask("/ui/search?q=x")).text(),"private");
  assert.deepEqual([...w.stores.keys()],["other","orbit-offline-new"]);
  assert.deepEqual([...w.stores.get("orbit-offline-new").keys()],["/ui/offline",CSS]);
});

test("The offline page appears without a connection, or when only Tailscale answers",async()=>{
  for(const reply of [down,()=>new Response("",{status:502})]){
    const w=worker(reply);await w.wait("install");
    assert.equal(await w.ask("/ui/agents?id=1"),"kept /ui/offline");
  }
  const error=worker(()=>new Response("",{status:500}));await error.wait("install");
  assert.equal((await error.ask("/ui")).status,500);
});

test("Sign-in, approvals of access, answers and page data are left alone",async()=>{
  const w=worker(down);await w.wait("install");
  for(const path of ["/ui/login?verify=mac","/ui/setup","/ui/enroll","/ui/connect","/ui/oauth/authorize?x=1","/ui/mac/pair"])
    assert.equal(w.ask(path),undefined,path);
  assert.equal(w.ask("/ui/home/approval",{method:"POST"}),undefined);
  assert.equal(w.ask("/ui/home/live",{mode:"cors"}),undefined);
  assert.deepEqual(w.fetched,[]);
  assert.equal(await w.ask(CSS,{mode:"no-cors"}),"kept "+CSS);
});

test("A stylesheet the other worker kept still works offline",async()=>{
  const w=worker(down);await w.wait("install");
  w.stores.get("orbit-offline-new").set("/ui/assets/orbit.css?v=2","newer");
  assert.equal(await w.ask("/ui/assets/orbit.css?v=2",{mode:"no-cors"}),"newer");
});
