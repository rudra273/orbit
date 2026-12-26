// Alerts. Served together with install/offline.js, because these pages have their own worker.
// Nothing here reads or stores a private page.
self.addEventListener("push", event => {
  const {kind, provider, run, chat} = event.data.json();
  const agent = {codex:"Codex", claude:"Claude Code", antigravity:"Antigravity"}[provider] || "Orbit";
  const text = {
    approval:"Approval needed. Open Orbit to review.",
    completed:"Task completed.",
    failed:"Task failed or timed out. Open Orbit for details.",
    interrupted:"Task interrupted by restart. Review before continuing.",
    budget:"A project went over its RAM limit twice. Review Activity.",
    pressure:"Memory pressure has stayed high. Review Activity.",
    test:"Notifications are working on this device."
  };
  event.waitUntil(self.registration.showNotification(agent === "Orbit" ? agent : "Orbit · " + agent, {
    body:text[kind] || "Task updated.",
    icon:"/ui/icons/icon-192.png",
    badge:"/ui/icons/badge-96.png",
    tag:"orbit-" + run,
    data:{chat,kind}
  }));
});

self.addEventListener("notificationclick", event => {
  event.notification.close();
  const id = event.notification.data?.chat;
  const target = new URL(["pressure","budget"].includes(event.notification.data?.kind)?"/ui/activity":"/ui/agents", self.location.origin);
  if (id) target.searchParams.set("id", id);
  event.waitUntil((async () => {
    const tabs = await self.clients.matchAll({type:"window", includeUncontrolled:true});
    const open = tabs.find(tab => tab.url === target.href);
    if (open) return open.focus();
    return self.clients.openWindow(target.href);
  })());
});
