const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const tick = () => new Promise(resolve => setImmediate(resolve));

test("agent composer previews, compresses, sends once and clears images", async () => {
  const read = file => fs.readFileSync(__dirname+"/../src/ui/agents/"+file,"utf8");
  const create = () => ({
    value:"", style:{}, dataset:{}, children:[],
    replaceChildren(){this.children=[];},
    append(child){this.children.push(child);child.remove=()=>this.children.splice(this.children.indexOf(child),1);},
    setAttribute(){}, addEventListener(name,fn){this[name]=fn;},
    getContext(){return {drawImage(){},fillRect(){}};},
    toBlob(resolve,type){assert.equal(this.width,2048);resolve(new Blob(["mock"],{type}));}
  });
  const elements={}, window=create();
  for(const [,id] of read("page.html").matchAll(/id="([^"]+)"/g)) elements[id]=create();
  const el = key => elements["agent-"+key];
  const form=el("compose");
  form.elements={project:{value:"project"},provider:{value:"claude"},mode:{value:"read",options:[]},csrf:{value:"token"}};
  class Fields extends FormData {
    constructor(source){
      super();
      if(source){
        for(const [k,v] of Object.entries(source.elements)) this.set(k,v.value);
        this.set("prompt",el("prompt").value);
      }
    }
  }
  let closed=0, fail=false;
  const requests=[];
  vm.runInNewContext(read("live.js"),{
    window, document:{...create(),hidden:true,getElementById:id=>elements[id],createElement:create},
    location:{search:"?id=old"}, URLSearchParams, FormData:Fields, AbortSignal, clearTimeout, setTimeout,
    createImageBitmap:async()=>({width:4096,height:2048,close(){closed++;}}),
    fetch:async(url,options)=>{
      if(url.startsWith("/ui/agents/state")) return new Response(null,{status:204});
      requests.push({url,...options});
      return fail ? new Response("Failed",{status:400}) : Response.json({id:"old"});
    }
  });
  const file = new File(["source"],"private-name.png",{type:"image/png"});
  const paste = n => el("prompt").paste({clipboardData:{files:Array(n).fill(file)},preventDefault(){}});
  const send = () => form.onsubmit({preventDefault(){}});
  const previews=el("previews");
  paste(6);
  assert.match(el("error").textContent,/five/);
  paste(2);
  send();
  assert.equal(requests.length,0);
  await tick();
  assert.equal(closed,2);
  assert.equal(previews.children.length,2);
  previews.children[0].onclick();
  send();
  await tick();
  const [req]=requests;
  assert.equal(req.url,"/ui/agents/images");
  assert.equal(req.headers["X-Orbit-CSRF"],"token");
  assert.equal(req.body.getAll("image").length,1);
  assert.equal(req.body.get("image").name,"image.jpg");
  const fields=new URLSearchParams(req.body.get("fields"));
  assert.equal(fields.get("id"),"old");
  assert.match(fields.get("prompt"),/Describe/);
  assert.equal(previews.children.length,0);
  el("prompt").value="follow-up";
  send();
  await tick();
  assert.equal(requests[1].url,"/ui/agents");
  fail=true;
  paste(1);
  await tick();
  send();
  await tick();
  assert.equal(previews.children.length,0);
  paste(1);
  window.pagehide();
  await tick();
  assert.equal(previews.children.length,0);
});
