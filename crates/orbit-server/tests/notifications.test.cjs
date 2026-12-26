const test = require("node:test");
const assert = require("node:assert/strict");
const vm = require("node:vm");
const fs = require("node:fs");

test("agent alerts open the exact task, reuse its window and never approve it", async () => {
  const listeners = {}, alerts = [], opened = [], windows = [];
  const self = {
    addEventListener(name, handler) { listeners[name] = handler; },
    registration: { showNotification(title, options) { alerts.push({title, ...options}); } },
    location: { origin: "https://orbit.example" },
    clients: { matchAll: async () => windows, openWindow: url => opened.push(url) }
  };
  vm.runInNewContext(fs.readFileSync(__dirname + "/../src/ui/agents/worker.js", "utf8"), {self, URL});
  let wait;
  const waitUntil = work => { wait = work; };
  for (const kind of ["approval", "completed", "failed", "interrupted"]) {
    listeners.push({data:{json:() => ({kind, provider:"claude", run:"turn", chat:"task", details:"secret"})}, waitUntil});
    await wait;
  }
  assert.equal(alerts.length, 4);
  assert.match(alerts[0].body, /Approval/);
  assert.match(alerts[1].body, /completed/);
  assert.equal(alerts[0].tag, alerts[1].tag);
  assert.ok(!JSON.stringify(alerts).includes("secret"));
  const click = () => listeners.notificationclick({notification:{...alerts[0], close() {}}, waitUntil});
  click();
  await wait;
  assert.deepEqual(opened, ["https://orbit.example/ui/agents?id=task"]);
  let focused = false;
  windows.push({url:opened[0], focus:() => { focused=true; }});
  click();
  await wait;
  assert.ok(focused);
  assert.equal(opened.length,1);
  for(const kind of ["pressure","budget"]){
    listeners.push({data:{json:()=>({kind,run:"id",project:"sensitive"})},waitUntil});
    await wait;
    const alert=alerts.at(-1);
    assert.ok(!JSON.stringify(alert).includes("sensitive"));
    listeners.notificationclick({notification:{...alert,close(){}},waitUntil});
    await wait;
    assert.equal(opened.at(-1),"https://orbit.example/ui/activity");
  }
  assert.equal(listeners.fetch,undefined);
});
