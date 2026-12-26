// Shows Orbit's offline page when the Mac cannot be reached. `KEEP` and `VERSION` come from the
// server. Only that page and its stylesheet are ever stored: they are public and hold no owner
// data. Every other response goes straight to the page and is never kept.
const CACHE = "orbit-offline-" + VERSION;
// Signing in and approving access stay between the browser and Orbit.
const DIRECT = /^\/ui\/(login|logout|setup|enroll|connect|invite|passkey|oauth|mac\/pair)(\/|$)/;

self.addEventListener("install", event => event.waitUntil(
  caches.open(CACHE).then(cache => cache.addAll(KEEP)).then(() => self.skipWaiting())
));

self.addEventListener("activate", event => event.waitUntil((async () => {
  for (const name of await caches.keys())
    if (name.startsWith("orbit-offline-") && name !== CACHE) await caches.delete(name);
})()));

async function open(request) {
  let response;
  try {
    response = await fetch(request);
    // Tailscale answers with these while Orbit itself is stopped.
    if (![502, 504].includes(response.status)) return response;
  } catch { /* No connection. */ }
  return await caches.match(KEEP[0]) || response || Response.error();
}

self.addEventListener("fetch", event => {
  const {request} = event;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== self.location.origin) return;
  if (request.mode === "navigate") {
    if (!DIRECT.test(url.pathname)) event.respondWith(open(request));
  } else if (url.pathname === new URL(KEEP[1], self.location.origin).pathname) {
    // Any kept version counts: Agents and the rest of Orbit update their workers separately.
    event.respondWith(caches.match(request).then(kept => kept || fetch(request)));
  }
});
