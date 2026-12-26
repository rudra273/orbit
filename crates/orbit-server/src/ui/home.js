// Keeps "Needs you" and "Running now" current while Home is open. It only reads: answers are
// ordinary forms. Rows open a sheet, so a list that moves under a finger can never approve.
(() => {
  "use strict";
  const box = document.getElementById("home-live");
  const PAUSE = 5000;
  const news = document.getElementById("home-news");
  const asks = html => [...html.matchAll(/id="?(ask-\w+)"?[ >]/g)].map(found => found[1]);
  let timer, tick, last = "", known = asks(box.innerHTML);

  const open = () => box.querySelector(".sheet:popover-open");

  function countdown() {
    for (const line of box.querySelectorAll("[data-seconds]")) {
      line.dataset.until ||= Date.now() + line.dataset.seconds * 1000;
      const left = Math.max(0, Math.round((line.dataset.until - Date.now()) / 1000));
      line.textContent = left ? "Denied automatically in " + left + " seconds." : "Time ran out. This was denied.";
    }
  }

  function withdraw(sheet) {
    const actions = sheet.querySelector(".sheet-actions");
    if (!actions || sheet.dataset.gone) return;
    sheet.dataset.gone = "true";
    for (const button of actions.querySelectorAll("button")) button.disabled = true;
    const note = document.createElement("p");
    note.className = "ask-expiry";
    note.setAttribute("role", "status");
    note.textContent = "This is no longer waiting. It expired or was answered elsewhere.";
    actions.before(note);
  }

  async function refresh() {
    clearTimeout(timer);
    if (document.hidden) return;
    try {
      const response = await fetch("/ui/home/live", {cache: "no-store", signal: AbortSignal.timeout(25000)});
      if (response.status === 401) return location.assign("/ui/login");
      if (response.ok) {
        const html = await response.text();
        const sheet = open();
        // Said once per request. The list itself changes too often to be read out.
        const waiting = asks(html), fresh = waiting.filter(id => !known.includes(id)).length;
        known = waiting;
        if (fresh) news.textContent = (fresh === 1 ? "An agent needs" : fresh + " agents need") + " your approval.";
        else if (!waiting.length) news.textContent = "";
        // Never replace what the owner is reading. Only say when it stopped waiting.
        if (sheet) {
          if (!html.includes('id="' + sheet.id + '"')) withdraw(sheet);
        } else if (html !== last) {
          const at = box.contains(document.activeElement) && document.activeElement;
          const target = at && (at.getAttribute("popovertarget") || at.getAttribute("href"));
          box.innerHTML = last = html;
          if (target) [...box.querySelectorAll("[popovertarget], a")].find(n =>
            [n.getAttribute("popovertarget"), n.getAttribute("href")].includes(target))?.focus({preventScroll: true});
        }
      }
    } catch { /* Offline. The next round tries again. */ }
    clearTimeout(timer);
    if (!document.hidden) timer = setTimeout(refresh, PAUSE);
  }

  // One answer per request, even on a double tap.
  box.addEventListener("submit", event => {
    const form = event.target;
    if (form.dataset.sent) return event.preventDefault();
    form.dataset.sent = "true";
  });
  document.addEventListener("visibilitychange", () => document.hidden ? clearTimeout(timer) : refresh());
  addEventListener("pageshow", event => { if (event.persisted) refresh(); });
  addEventListener("online", refresh);
  tick = setInterval(countdown, 1000);
  addEventListener("pagehide", event => { if (!event.persisted) clearInterval(tick); });
  if (location.search) history.replaceState(null, "", "/ui");
  refresh();
})();
