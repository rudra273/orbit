(() => {
  "use strict";
  const panel = document.getElementById("push-panel");
  const status = document.getElementById("push-status");
  const toggle = document.getElementById("push-toggle");
  const test = document.getElementById("push-test");
  let registration, key, subscription, enabled = false, busy = false;

  async function api(action) {
    const body = new URLSearchParams({action, csrf:document.getElementById("agent-compose").elements.csrf.value});
    if (subscription) body.set("subscription", JSON.stringify(subscription));
    const response = await fetch("/ui/agents/push", {method:"POST", body, signal:AbortSignal.timeout(35000)});
    if (response.redirected || [401,403].includes(response.status)) throw Error("Sign in again to manage notifications.");
    if (!response.ok) throw Error("Could not update notifications. Check your connection and reopen this panel.");
    return response.json();
  }

  function show(on) {
    enabled = on;
    toggle.hidden = false;
    toggle.textContent = on ? "Turn off" : "Enable notifications";
    test.hidden = !on;
    status.textContent = on ? "On for this device" : "Off for this device";
  }

  async function perform(work) {
    if (busy) return;
    busy = toggle.disabled = test.disabled = true;
    try { await work(); }
    catch (error) {
      status.textContent = window.Notification?.permission === "denied"
        ? "Notifications are blocked. Allow them in your device settings, then try again."
        : error.message;
    } finally { busy = toggle.disabled = test.disabled = false; }
  }

  document.getElementById("push-close").onclick = () => panel.close();
  for (const button of document.querySelectorAll("[data-notifications]")) {
    button.onclick = () => {
      const drawer = document.getElementById("agents-drawer");
      if (drawer.matches(":popover-open")) drawer.hidePopover();
      panel.showModal();
      perform(async () => {
        test.hidden = toggle.hidden = true;
        if (location.protocol !== "https:") {
          status.textContent = "Open Orbit using its private HTTPS address to enable alerts.";
          return;
        }
        if (!("serviceWorker" in navigator) || !window.PushManager || !window.Notification ||
            (/iPhone|iPad|iPod/.test(navigator.userAgent) && !navigator.standalone && !matchMedia("(display-mode: standalone)").matches)) {
          status.textContent = "On iPhone or iPad, use Share → Add to Home Screen, then open Orbit from that icon. On Android, try Chrome.";
          return;
        }
        status.textContent = "Checking this device…";
        await navigator.serviceWorker.register("/ui/agent-worker.js", {scope:"/ui/agents"});
        registration = await Promise.race([navigator.serviceWorker.ready, new Promise((_,reject) =>
          setTimeout(() => reject(Error("Registration timed out. Reopen this panel to retry.")), 12000))]);
        subscription = await registration.pushManager.getSubscription();
        const result = await api(subscription ? "status" : "key");
        key = Uint8Array.from(atob(result.key.replace(/-/g,"+").replace(/_/g,"/")), c => c.charCodeAt(0));
        show(result.enabled);
      });
    };
  }

  toggle.onclick = () => perform(async () => {
    if (enabled) {
      await api("disable");
      show(false);
      await subscription.unsubscribe();
      subscription = null;
      return;
    }
    if (await Notification.requestPermission() !== "granted") throw Error("Permission was not granted.");
    const oldKey = subscription?.options?.applicationServerKey;
    if (oldKey && new Uint8Array(oldKey).toString() !== key.toString()) {
      await subscription.unsubscribe();
      subscription = null;
    }
    subscription = await registration.pushManager.subscribe({userVisibleOnly:true, applicationServerKey:key});
    await api("enable");
    show(true);
  });

  test.onclick = () => perform(async () => {
    status.textContent = "Sending test…";
    await api("test");
    status.textContent = "Test accepted by the push service. Check your notifications.";
  });
})();
