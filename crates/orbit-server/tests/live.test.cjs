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
  const document = {
    getElementById: id => elements[id], querySelectorAll: selector => selector === "[data-key]" ? buttons : [],
    addEventListener: (name, fn) => { listeners[name] = fn; }
  };
  vm.runInNewContext(read("control.js"), {
    document, window: document, AbortSignal, AbortController, URLSearchParams,
    performance, setTimeout, clearTimeout,
    ResizeObserver: class { observe() {} constructor(fn) { resize = fn; } },
    createImageBitmap: async () => ({ width: 1000, height: 500, close() {} }),
    fetch: async (_, { body, signal }) => {
      const data = Object.fromEntries(body);
      switch (data.action) {
        case "start": starts++; return Response.json({ id: "session" });
        case "input": events.push(...JSON.parse(data.events)); break;
        case "end":
          stops++;
          return new Promise(resolve => { confirmStop = resolve; });
        case "frame":
          frames++;
          if (data.after === "0") return new Response("frame", { headers: {"x-orbit-frame":"1"} });
          return new Promise((_, reject) => signal.addEventListener("abort", () => reject(Error())));
      }
      return new Response(null, { status: 204 });
    }
  });
  const running = start.onclick();
  await tick();
  const touch = (type, x, y, id = 1) => stage["onpointer" + type]({
    pointerId: id, clientX: x, clientY: y, type: "pointer" + type, preventDefault() {}
  });
  for (const y of [10, 400]) {
    touch("down", 200, y);
    touch("up", 200, y);
  }
  await tick();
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
    for (let i=count;i>=1;i--) touch(finish,200+i*50+dx,200+dy,i);
  }
  swipe(-80,5);
  swipe(70,0);
  swipe(0,-65);
  swipe(0,90);
  swipe(20,10);
  swipe(70,70);
  swipe(90,0,4);
  swipe(100,0,3,"cancel");
  swipe(110,0,3,"up",2);
  await tick();
  assert.deepEqual(events,[key("Right"),key("Left"),key("Up"),key("Down")]);
  assert.equal(fit.textContent,"Fit");
  elements.end.onclick();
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

  const second = start.onclick();
  await tick();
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
  assert.equal(frames, 4);
  confirmStop(new Response(null, {status:410}));
  await tick();
  assert.ok(viewer.hidden && !start.disabled);
});
