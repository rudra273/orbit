const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const tick = () => new Promise(resolve => setImmediate(resolve));

test("phone input, pinch, rotation and disconnect with a simulated Mac", async () => {
  const read = name => fs.readFileSync(__dirname + "/../src/ui/live/" + name, "utf8");
  const elements = {};
  for (const [, id] of read("page.html").matchAll(/id="([^"]+)"/g)) {
    elements[id] = {
      dataset: {}, style: {}, setAttribute() {}, focus() {}, blur() {},
      getContext: () => ({ drawImage() {} }),
      setPointerCapture() {}, getBoundingClientRect: () => ({ left: 0, top: 0 })
    };
  }
  const { stage, start, fit, words, typing, viewer } = elements;
  stage.clientWidth = 400;
  stage.clientHeight = 800;
  let resize, confirmStop, starts = 0, stops = 0, frames = 0;
  const events = [], listeners = {};
  const buttons = Array.from(read("page.html").matchAll(/data-key="(\w+)"(?: data-mod="(\w+)")?/g),
    ([,key,mod]) => ({dataset:{key,mod}}));
  const transfers = [], vibrations = [];
  let bitmaps = 0, released = 0;
  let phone = "Hello 🌍\n+ & %", mac = "", pending, now = 0;
  const navigator = {
    clipboard: { readText: async () => phone, writeText: async text => {phone = text;} },
    vibrate: ms => vibrations.push(ms)
  };
  const document = {
    navigator,
    getElementById: id => elements[id], querySelectorAll: selector => selector === "[data-key]" ? buttons : [],
    addEventListener: (name, fn) => { listeners[name] = fn; }
  };
  vm.runInNewContext(read("control.js"), {
    document, window: document, AbortSignal, AbortController, URLSearchParams,
    performance:{now:()=>now}, setTimeout, clearTimeout, TextEncoder,
    ResizeObserver: class { observe() {} constructor(fn) { resize = fn; } },
    createImageBitmap: async () => {
      bitmaps++;
      return { width: 1000, height: 500, close() {released++;} };
    },
    fetch: async (_, { body, signal }) => {
      const data = Object.fromEntries(body);
      switch (data.action) {
        case "start": starts++; return Response.json({ id: "session" });
        case "input": events.push(...JSON.parse(data.events)); break;
        case "clip-read":
          transfers.push("read");
          if (pending) return pending;
          return Response.json({text:mac});
        case "clip-write":
          transfers.push("write");
          mac = data.text;
          return Response.json({text:""});
        case "end":
          stops++;
          return new Promise(resolve => { confirmStop = resolve; });
        case "frame":
          frames++;
          if (starts===2 && data.after==="1") {
            now += 4000; // long poll for a still desktop
            return new Response("frame", {headers: {"x-orbit-frame":"2"}});
          }
          if (starts===2 && data.after==="2") return new Response("frame", {headers: {"x-orbit-frame":"3"}});
          if (data.after === "0") return new Response("frame", { headers: {"x-orbit-frame":"1"} });
          return new Promise((_, reject) => signal.addEventListener("abort", () => reject(Error())));
      }
      return new Response(null, { status: 204 });
    }
  });
  const running = start.onclick();
  await tick();
  const {clipboard,clipClose,clipText,fromPhone,fromMac,toPhone,toMac,clipStatus} = elements;
  clipboard.onclick();
  assert.equal(transfers.length,0);
  await fromPhone.onclick();
  assert.equal(clipText.value,phone);
  await toMac.onclick();
  assert.equal(mac,phone);
  mac="back to phone";
  await fromMac.onclick();
  assert.equal(clipText.value,mac);
  await toPhone.onclick();
  assert.equal(phone,mac);
  clipText.value="🌍".repeat(8193);
  await toMac.onclick();
  assert.match(clipStatus.textContent,/32 KiB/);
  assert.deepEqual(transfers,["write","read"]);
  navigator.clipboard.readText=async()=>{throw new DOMException("Denied","NotAllowedError")};
  await fromPhone.onclick();
  assert.match(clipStatus.textContent,/manually/);
  clipClose.onclick();
  assert.equal(clipText.value,"");
  assert.equal(vibrations.length,0);
  elements.buzz.checked = true;
  const touch = (type, x, y, id = 1) => stage["onpointer" + type]({
    pointerId: id, clientX: x, clientY: y, type: "pointer" + type, preventDefault() {}
  });
  for (const y of [10, 400]) {
    touch("down", 200, y);
    touch("up", 200, y);
  }
  await tick();
  assert.deepEqual(vibrations,[12]);
  navigator.vibrate=()=>{throw Error("Unavailable")};
  assert.deepEqual(events, [{ kind: "click", x: .5, y: .5, count: 1 }]);
  touch("down", 150, 400);
  touch("down", 250, 400, 2);
  touch("move", 350, 400, 2);
  touch("up", 350, 400, 2);
  touch("up", 150, 400);
  assert.equal(fit.textContent, "2.0×");
  assert.equal(events.length, 1);
  stage.clientWidth = 800;
  stage.clientHeight = 400;
  resize();
  assert.equal(fit.textContent, "Fit");
  elements.drag.onclick();
  touch("down", 600, 100);
  touch("move", 640, 100);
  touch("cancel", 640, 100);
  touch("down", 200, 200);
  touch("move", 200, 160);
  touch("up", 200, 160);
  words.value = "Hello 🌍";
  typing.onsubmit({preventDefault() {}});
  await tick();
  assert.deepEqual(events.slice(1), [
    {kind:"down", x:.75, y:.25}, {kind:"move", x:.8, y:.25}, {kind:"up"},
    {kind:"scroll", x:.25, y:.5, dx:0, dy:-80}, {kind:"text", text:"Hello 🌍"}
  ]);
  events.length = 0;
  for (const button of buttons.filter(b => b.dataset.mod)) button.onclick();
  await tick();
  const key = (key, mod = "ctrl") => ({kind:"key",key,modifiers:[mod]});
  assert.deepEqual(events, [key("Left"),key("Tab","cmd"),key("Down"),key("Up"),key("Space","cmd"),key("Right")]);
  events.length = 0;
  function swipe(dx,dy,count=3,finish="up",moving=count) {
    for (let i=1;i<=count;i++) touch("down",200+i*50,200,i);
    for (let i=1;i<=moving;i++) touch("move",200+i*50+dx,200+dy,i);
    for (let i=count;i>=1;i--) touch(finish,200+i*50+(i<=moving?dx:0),200+(i<=moving?dy:0),i);
  }
  swipe(-80,5);
  swipe(70,0);
  swipe(0,-65);
  swipe(0,90);
  swipe(20,10);
  swipe(70,70);
  swipe(90,0,4);
  swipe(100,0,3,"cancel",1);
  swipe(110,0,3,"up",2);
  await tick();
  assert.deepEqual(events,[key("Right"),key("Left"),key("Up"),key("Down")]);
  assert.equal(fit.textContent,"Fit");
  events.length = 0;
  // Staggered lifts, shorter strokes, and a finger trailing the other two.
  for (let i=1;i<=3;i++) touch("down",100*i,200,i);
  touch("up",100,188,1);
  touch("move",200,155,2);
  touch("up",200,155,2);
  touch("up",300,150,3);
  await tick();
  assert.deepEqual(events,[key("Up")]);
  assert.equal(elements.gestureHint.textContent,"Mission Control");
  events.length=0;
  elements.trackpad.onclick();
  touch("down",10,10);
  touch("move",110,10);
  touch("up",110,10);
  touch("down",30,50);
  touch("up",30,50);
  await tick();
  assert.deepEqual(events[0],{kind:"move",x:.5,y:.5});
  assert.equal(events[1].kind,"move");
  assert.ok(events[1].x>.5 && events[1].y===.5);
  const {x,y}=events[1];
  assert.deepEqual(events[2],{kind:"click",x,y,count:1});
  touch("down",80,160);
  touch("down",180,160,2);
  touch("move",80,120);
  touch("move",180,120,2);
  touch("up",80,120);
  touch("up",180,120,2);
  await tick();
  assert.equal(events.slice(3).reduce((total,e)=>total+e.dy,0),-80);
  assert.equal(fit.textContent,"Fit");
  elements.drag.onclick();
  touch("down",130,120);
  touch("move",180,170);
  touch("up",180,170);
  await tick();
  assert.deepEqual(events.slice(-3).map(e=>e.kind),["down","move","up"]);
  events.length=0;
  for (let i=1;i<=3;i++) touch("down",100*i,200,i);
  for (let i=1;i<=3;i++) touch("move",100*i-38,200,i);
  await tick();
  assert.deepEqual(events,[key("Right")]);
  assert.equal(elements.gestureHint.textContent,"Next desktop");
  for (let i=1;i<=3;i++) touch("move",100*i-80,200,i);
  for (let i=1;i<=3;i++) touch("cancel",100*i-80,200,i);
  await tick();
  assert.deepEqual(events,[key("Right")]);
  elements.touch.onclick();
  assert.equal(elements.pointer.hidden,true);
  touch("down",100,100);
  touch("up",100,100);
  await tick();
  assert.deepEqual(events.at(-1),{kind:"click",x:.125,y:.25,count:1});
  clipboard.onclick();
  let complete;
  pending = new Promise(resolve=>{complete=resolve});
  const reading = fromMac.onclick();
  await fromMac.onclick();
  assert.equal(transfers.length,3);
  elements.end.onclick();
  complete(Response.json({text:"late response"}));
  await reading;
  assert.equal(clipText.value,"");
  assert.ok(elements.clipPanel.hidden);
  listeners.pagehide();
  await running;
  await start.onclick();
  assert.equal(starts, 1);
  assert.equal(stops, 1);
  assert.equal(frames, 2);
  assert.ok(viewer.hidden && start.disabled);
  assert.equal(elements.desktop.width, 0);
  confirmStop(new Response(null, { status: 204 }));
  await tick();
  assert.equal(elements.notice.textContent, "Session ended.");
  assert.ok(!start.disabled);

  now=5000;
  const second = start.onclick();

  await tick();
  assert.equal(frames,5,"idle client paces frame requests");
  touch("down",400,200);
  touch("up",400,200);
  await tick();
  assert.equal(frames,6,"tap cancels the idle wait");
  document.hidden = true;
  listeners.visibilitychange();
  await second;
  assert.equal(stops, 2);
  confirmStop(new Response(null, { status: 503 }));
  await tick();
  assert.match(elements.notice.textContent, /unconfirmed/);
  document.hidden = false;
  const third = start.onclick();
  listeners.pagehide();
  await third;
  assert.equal(stops, 3);
  assert.equal(frames, 6);
  confirmStop(new Response(null, {status:410}));
  await tick();
  assert.ok(viewer.hidden && !start.disabled);

  // Stress repeated stops during slow transfers and while pacing for Data Saver.
  navigator.connection = {saveData:true};
  for (let i=0;i<100;i++) {
    const active = start.onclick();
    await tick();
    assert.ok(!viewer.hidden);
    clipboard.onclick();
    let resolveRead;
    pending = new Promise(resolve=>{resolveRead=resolve});
    const inFlight=fromMac.onclick();
    if (i%2===0) clipClose.onclick();
    listeners.pagehide();
    resolveRead(Response.json({text:"discard me"}));
    confirmStop(new Response(null,{status:204}));
    await Promise.all([active,inFlight]);
    await tick();
    assert.equal(clipText.value,"");
    assert.ok(viewer.hidden && !start.disabled);
    assert.equal(starts,stops);
    assert.equal(bitmaps,released);
  }
  assert.equal(frames,106);
});
