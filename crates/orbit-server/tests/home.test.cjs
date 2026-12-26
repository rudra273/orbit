const test=require("node:test");
const assert=require("node:assert/strict");
const fs=require("node:fs");
const vm=require("node:vm");
const ui=__dirname+"/../src/ui/";
const tick=()=>new Promise(resolve=>setTimeout(resolve,5));

function home(replies,sheet){
  const button={disabled:false};
  const actions={querySelectorAll:()=>[button],before(n){this.note=n;}};
  const open=sheet&&{id:sheet,dataset:{},querySelector:()=>actions};
  const listeners={},moved=[],page={};
  const box={innerHTML:"first",contains:()=>false,querySelector:()=>open,querySelectorAll:()=>[],
    addEventListener(k,f){listeners[k]=f;}};
  vm.runInNewContext(fs.readFileSync(ui+"home.js","utf8"),{
    document:{hidden:false,getElementById:()=>box,addEventListener(k,f){page[k]=f;},activeElement:null,
      createElement:()=>({setAttribute(){}})},
    location:{search:"",assign:u=>moved.push(u)},history:{replaceState(){}},
    AbortSignal,clearTimeout(){},setTimeout:()=>0,setInterval:()=>0,clearInterval(){},addEventListener(){},
    fetch:async()=>replies.shift()
  });
  return {box,button,actions,listeners,moved,refresh:async()=>{page.visibilitychange();await tick();}};
}

test("Home swaps in fresh content, and signs in again when the session ended",async()=>{
  const fresh=home([new Response("second")]);
  await tick();
  assert.equal(fresh.box.innerHTML,"second");
  const ended=home([new Response("",{status:401})]);
  await tick();
  assert.deepEqual(ended.moved,["/ui/login"]);
  assert.equal(ended.box.innerHTML,"first");
});

test("An open request is never replaced, and cannot be answered once it is gone",async()=>{
  const still=home([new Response('<div id="ask-1">')],"ask-1");
  await tick();
  assert.equal(still.box.innerHTML,"first");
  assert.equal(still.button.disabled,false);
  const gone=home([new Response('<div id="ask-2">')],"ask-1");
  await tick();
  assert.equal(gone.box.innerHTML,"first");
  assert.equal(gone.button.disabled,true);
  assert.match(gone.actions.note.textContent,/no longer waiting/);
});

test("A double tap sends one answer",()=>{
  const {listeners}=home([new Response("x")]);
  const form={dataset:{}};let stopped=0;
  const event={target:form,preventDefault(){stopped++;}};
  listeners.submit(event);listeners.submit(event);
  assert.equal(stopped,1);
});

test("Alerts register from Settings, where the worker's own scope never becomes ready",async()=>{
  const nodes={};
  for(const id of ["panel","status","toggle","test"])nodes["push-"+id]={dataset:{csrf:"t"},hidden:true};
  const worker={state:"installing",addEventListener(_,f){setTimeout(()=>{this.state="activated";f();},1);}};
  const calls=[];
  vm.runInNewContext(fs.readFileSync(ui+"agents/notifications.js","utf8"),{
    document:{getElementById:id=>nodes[id]},location:{protocol:"https:"},matchMedia:()=>({matches:false}),
    window:{PushManager:{},Notification:{permission:"default"}},
    navigator:{userAgent:"Chrome",serviceWorker:{ready:new Promise(()=>{}),
      register:async(url,o)=>{calls.push([url,o.scope]);return{installing:worker,pushManager:{getSubscription:async()=>null}};}}},
    URLSearchParams,AbortSignal,Uint8Array,atob,setTimeout,Error,
    fetch:async(_,o)=>{calls.push(o.body.get("action"));return Response.json({key:"AAAA",enabled:false});}
  });
  await new Promise(resolve=>setTimeout(resolve,20));
  assert.deepEqual(calls,[["/ui/agent-worker.js","/ui/agents"],"key"]);
  assert.equal(nodes["push-toggle"].textContent,"Turn on");
  assert.equal(nodes["push-toggle"].hidden,false);
});

test("A new approval is announced once",async()=>{
  const page=home([new Response('<div id="ask-1">'),new Response('<div id="ask-1"> ')]);
  await tick();
  assert.equal(page.box.textContent,"An agent needs your approval.");
  page.box.textContent="";
  await page.refresh();
  assert.equal(page.box.textContent,"");
});
