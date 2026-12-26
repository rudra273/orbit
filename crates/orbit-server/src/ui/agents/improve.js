// "Improve prompt" in the composer. Sends the draft to the chosen model and puts the result back
// in the composer, where the owner reads and edits it before anything starts.
(() => {
  "use strict";
  const $ = name => document.getElementById("improve-" + name);
  const prompt = document.getElementById("agent-prompt"), opener = document.getElementById("agent-improve");
  const undo = document.getElementById("agent-undo"), sheet = document.getElementById("improve-sheet");
  const csrf = document.getElementById("agent-compose").elements.csrf.value;
  let busy = false, loaded = null, before = null;

  const say = text => { $("status").textContent = text; };
  const hosted = () => $("model").value !== "ollama";
  function sync() {
    $("consent").hidden = !hosted();
    $("run").disabled = busy || !prompt.value.trim();
  }
  async function pad(fields) {
    const response = await fetch("/ui/pad", {method: "POST", cache: "no-store", signal: AbortSignal.timeout(180000),
      body: new URLSearchParams({csrf, project: opener.dataset.brain || "", ...fields})});
    if (response.redirected) throw Error("Your session expired. Sign in again in a new tab, then retry.");
    if (!response.ok) throw Error(response.status === 422 ? await response.text() : "That did not work. Your draft is unchanged.");
    return (await response.json()).text;
  }
  function write(text) {
    prompt.value = text;
    prompt.dispatchEvent(new Event("input"));
  }

  sheet.addEventListener("toggle", async event => {
    if (event.newState !== "open") return;
    $("share").checked = false;
    sync();
    say(prompt.value.trim() ? "" : "Write a draft first.");
    const brain = opener.dataset.brain || "";
    if (loaded === brain) return;
    $("context").value = "";
    $("sources").hidden = true;
    if (!brain) { loaded = brain; return; }
    try {
      const text = await pad({action: "context"});
      if (brain !== (opener.dataset.brain || "")) return;
      $("context").value = text;
      $("sources").hidden = !text;
      loaded = brain;
    } catch (error) { say(error.message); }
  });
  $("model").onchange = () => { $("share").checked = false; sync(); };
  // Consent covers exactly what was on screen when it was given.
  $("context").oninput = () => { $("share").checked = false; };

  $("form").onsubmit = async event => {
    event.preventDefault();
    if (busy || !prompt.value.trim()) return;
    if (hosted() && !$("share").checked) return say("Confirm sharing with the selected provider first.");
    const draft = prompt.value;
    busy = true;
    sync();
    say("Improving…");
    try {
      const text = await pad({action: "generate", draft, context: $("context").value, model: $("model").value,
        goal: $("goal").value, share: hosted() ? "yes" : "no"});
      if (prompt.value !== draft) return say("The draft changed while waiting. Try again.");
      before = draft;
      write(text);
      undo.hidden = false;
      say("");
      sheet.hidePopover();
      prompt.focus();
    } catch (error) { say(error.message); }
    finally { busy = false; $("share").checked = false; sync(); }
  };
  undo.onclick = () => {
    if (before === null) return;
    write(before);
    before = null;
    undo.hidden = true;
    prompt.focus();
  };
})();
