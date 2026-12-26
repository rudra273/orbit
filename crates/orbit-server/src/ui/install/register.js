// Lets this device show Orbit's offline page. Without HTTPS, browsers offer no workers at all.
navigator.serviceWorker?.register("/ui/worker.js", {scope: "/ui"}).catch(() => {});
