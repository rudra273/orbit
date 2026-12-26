(() => {
  "use strict";
  const $ = id => document.getElementById(id);
  const stage = $("stage"), canvas = $("desktop"), ctx = canvas.getContext("2d");
  const csrf = $("live").dataset.csrf;
  const limit = (x,a,b) => Math.max(a,Math.min(b,x));
  let live = null, zoom = 1, left = 0, top = 0, width = 0, height = 0;
  let mode = "", gesture, pinch, swipe, lastTap, hold;
  const fingers = new Map();
  let trackpad = false, cursor = {x:.5,y:.5};
  function showPointer() {
    $("pointer").hidden = !trackpad;
    if (!trackpad) return;
    $("pointer").style.left = left+width*cursor.x+"px";
    $("pointer").style.top = top+height*cursor.y+"px";
  }
  function selectPointer(pad) {
    if (fingers.size || !live?.ready || pad === trackpad) return;
    trackpad = pad;
    setMode("");
    lastTap = null;
    $("touch").setAttribute("aria-pressed",String(!pad));
    $("trackpad").setAttribute("aria-pressed",String(pad));
    if (pad) {
      cursor = remote({x:stage.clientWidth/2,y:stage.clientHeight/2},true);
      input({kind:"move",...cursor});
    }
    showPointer();
  }
  $("touch").onclick = () => selectPointer(false);
  $("trackpad").onclick = () => selectPointer(true);
  function movePointer(p,prev) {
    const dx=p.x-prev.x, dy=p.y-prev.y;
    const gain=limit(.8+Math.hypot(dx,dy)/16,.8,2.2);
    cursor = {x:limit(cursor.x+dx*gain/width,0,1), y:limit(cursor.y+dy*gain/height,0,1)};
    const x=left+width*cursor.x, y=top+height*cursor.y;
    const to = {x:limit(x,10,stage.clientWidth-10),y:limit(y,10,stage.clientHeight-10)};
    if (x !== to.x || y !== to.y) layout(zoom,{x,y},to);
    else showPointer();
    input({kind:"move",...cursor});
  }

  function layout(z = zoom, anchor, destination) {
    if (!canvas.width || !stage.clientWidth || !stage.clientHeight) return;
    const w = stage.clientWidth, h = stage.clientHeight;
    const s = Math.min(w/canvas.width,h/canvas.height);
    const center = {x:w/2,y:h/2};
    const from = anchor || center, to = destination || from;
    const u = width ? (from.x-left)/width : .5, v = height ? (from.y-top)/height : .5;
    zoom = limit(z,1,6);
    width = canvas.width*s*zoom;
    height = canvas.height*s*zoom;
    left = width <= w ? (w-width)/2 : limit(to.x-u*width,w-width,0);
    top = height <= h ? (h-height)/2 : limit(to.y-v*height,h-height,0);
    canvas.style.transform = 'translate('+left+'px,'+top+'px) scale('+(s*zoom)+')';
    showPointer();
    $("fit").textContent = zoom === 1 ? "Fit" : zoom.toFixed(1)+"×";
  }
  function remote(p, clamp=false) {
    const x = (p.x-left)/width, y = (p.y-top)/height;
    if (!width || !height || (!clamp && (x<0 || x>1 || y<0 || y>1))) return null;
    return {x:limit(x,0,1),y:limit(y,0,1)};
  }
  const distance = (a,b) => Math.hypot(a.x-b.x,a.y-b.y);
  function pair() {
    const [a,b] = fingers.values();
    return {size:Math.max(1,distance(a,b)),center:{x:(a.x+b.x)/2,y:(a.y+b.y)/2}};
  }
  function local(e) {
    const r = stage.getBoundingClientRect();
    return {x:e.clientX-r.left,y:e.clientY-r.top};
  }
  function request(action, data={}, signal, keepalive=false) {
    return fetch("/ui/live",{method:"POST",cache:"no-store",keepalive,signal,
      body:new URLSearchParams({csrf,action,...data})});
  }
  async function check(response) {
    if (response.redirected) throw Error("Sign in again to start Live.");
    if (!response.ok) {
      if (response.headers.get("x-orbit-verify") === "live") {
        $("start").hidden = true;
        $("verify").hidden = false;
        throw Error("Your verification expired.");
      }
      const text = await response.text();
      throw Error(!text || text.startsWith("<") ? "Live session ended. Reconnect to try again." : text);
    }
    return response;
  }
  const device = window.navigator;
  $("buzzOption").hidden = !device?.vibrate;
  function vibrate() {
    if (!$("buzz").checked) return;
    try { device?.vibrate?.(12); } catch { /* Optional device feature. */ }
  }

  // No background sync. Loading and replacing a clipboard are separate taps.
  let panel;
  const clip = $("clipText");
  const actions = ["fromMac","fromPhone","toMac","toPhone"];
  function clipBusy(busy) {
    for (const id of actions) $(id).disabled = busy;
    clip.readOnly = busy;
  }
  function closePanel() {
    panel?.abort();
    panel = null;
    clip.blur();
    clip.value = "";
    $("clipStatus").textContent = "";
    if (!$("clipPanel").hidden) {
      $("clipPanel").hidden = true;
      $("clipboard").focus({preventScroll:true});
    }
  }
  $("clipboard").onclick = () => {
    if (!live?.ready || fingers.size || panel) return;
    keyboard(false);
    panel = new AbortController();
    clipBusy(false);
    $("clipStatus").textContent = "Plain text up to 32 KiB. Copy replaces the destination clipboard.";
    $("clipPanel").hidden = false;
    $("clipClose").focus({preventScroll:true});
  };
  $("clipClose").onclick = closePanel;
  $("clipPanel").onkeydown = event => { if (event.key === "Escape") { event.stopPropagation(); closePanel(); } };
  function validateText(text) {
    if (!text || text.includes("\0")) throw Error("Load or paste plain text first.");
    if (text.length > 32768 || new TextEncoder().encode(text).length > 32768)
      throw Error("Text exceeds 32 KiB. Select a shorter excerpt.");
    return text;
  }
  async function transfer(action) {
    const current = panel, session = live;
    if (!current || !session?.ready || clip.readOnly) return;
    const status = $("clipStatus");
    const loading = action.startsWith("from");
    const phone = action.endsWith("Phone");
    clipBusy(true);
    status.textContent = loading ? "Loading…" : "Copying…";
    try {
      const text = loading ? undefined : validateText(clip.value);
      let result;
      if (phone) {
        if (loading) result = await device.clipboard.readText();
        else await device.clipboard.writeText(text);
      } else {
        const res = await check(await request(loading ? "clip-read" : "clip-write",
          loading ? {id:session.id} : {id:session.id,text},
          AbortSignal.any([current.signal,AbortSignal.timeout(5000)])));
        if (loading) result = (await res.json()).text;
      }
      if (current !== panel || live !== session) return;
      if (loading) clip.value = validateText(result);
      status.textContent = loading ? "Review the text, then choose where to copy it." :
        phone ? "Copied to phone." : "Copied to Mac. Use ⌘V to paste.";
      vibrate();
    } catch (err) {
      if (current !== panel) return;
      if (phone && (err.name === "NotAllowedError" || err.name === "SecurityError" || err instanceof TypeError)) {
        status.textContent = loading ? "Touch and hold the text box to paste manually." :
          "Select the text and use your phone’s Copy command.";
      } else status.textContent = err.message || "Clipboard unavailable.";
    } finally {
      if (panel === current) clipBusy(false);
    }
  }
  for (const action of actions) $(action).onclick = () => transfer(action);

  let closing, leftPage = false;
  async function stopRemote(id, message) {
    try {
      const res = await request("end",{id},AbortSignal.timeout(5000),true);
      if (res.status === 204 || res.status === 410) return message;
    } catch { /* The server also expires sessions without frame requests. */ }
    return "Disconnected. Mac shutdown unconfirmed. Check the Mac’s Stop button. Idle sessions expire after 15 seconds.";
  }
  function end(message="Session ended.") {
    const session = live;
    live = null;
    closePanel();
    if (session) {
      session.wake?.();
      session.abort.abort();
      session.queue.length = 0;
      closing = stopRemote(session.id, message).then(result => {
        $("notice").textContent = result;
        closing = null;
        $("start").disabled = false;
      });
    }
    clearTimeout(hold);
    clearTimeout(hintTimer);
    $("gestureHint").hidden = true;
    fingers.clear();
    trackpad = false;
    $("touch").setAttribute("aria-pressed","true");
    $("trackpad").setAttribute("aria-pressed","false");
    showPointer();
    gesture = pinch = swipe = lastTap = null;
    setMode("");
    keyboard(false);
    $("viewer").hidden = true;
    $("lobby").hidden = false;
    $("waiting").hidden = false;
    $("quality").textContent = "Connecting…";
    $("notice").textContent = session ? "Ending session…" : message;
    canvas.width = canvas.height = width = height = 0;
    zoom = 1;
    if (document.fullscreenElement) document.exitFullscreen().catch(()=>{});
  }
  // One outstanding frame at most. Wait only the unused part of the budget.
  // Input interrupts the idle wait so we immediately fetch the newest frame.
  async function pace(session, started, transferMs) {
    if (live !== session) return;
    const now = performance.now();
    session.slow = limit((session.slow || 0) + (transferMs > 140 ? 1 : -1),0,3);
    const idle = now-session.activeAt > 3000 || Boolean(panel);
    const interval = idle ? 250 : device?.connection?.saveData ? 200 : session.slow >= 2 ? 167 : 0;
    const delay = interval-(now-started);
    if (delay <= 0) return;
    await new Promise(resolve => {
      const timer = setTimeout(finish,delay);
      function finish() {
        clearTimeout(timer);
        session.wake = null;
        resolve();
      }
      session.wake = finish;
    });
  }
  async function frames(session) {
    let after = "0", last = performance.now(), count = 0;
    while (live === session) {
      const started = performance.now();
      const res = await check(await request("frame",{id:session.id,after},
        AbortSignal.any([session.abort.signal,AbortSignal.timeout(10000)])));
      if (live !== session) return;
      if (res.status === 204) {
        if (!session.ready && performance.now()-last>9000) throw Error("No display frames. Check Screen Recording and wake your Mac.");
        $("quality").textContent = "Connected";
        continue;
      }
      after = res.headers.get("x-orbit-frame");
      const received = performance.now();
      const blob = await res.blob();
      if (live !== session) return;
      const image = await createImageBitmap(blob);
      try {
        if (live !== session) return;
        if (canvas.width !== image.width || canvas.height !== image.height) {
          canvas.width = image.width;
          canvas.height = image.height;
          layout(1);
        }
        ctx.drawImage(image,0,0);
      } finally { image.close(); }
      session.ready = true;
      $("waiting").hidden = true;
      count++;
      const now = performance.now();
      if (now-last>=1000 || after === "1") {
        $("quality").textContent = now-last>=1000 ? Math.round(count*1000/(now-last))+" fps" : "Connected";
        last = now; count = 0;
      }
      await pace(session,started,now-received);
    }
  }
  $("start").onclick = async () => {
    if (live || closing || $("start").disabled) return;
    leftPage = false;
    $("start").disabled = true;
    $("verify").hidden = true;
    $("notice").textContent = "Connecting to the Mac…";
    let session;
    try {
      const res = await check(await request("start",{},AbortSignal.timeout(12000)));
      const {id} = await res.json();
      live = session = {id,activeAt:performance.now(),abort:new AbortController(),ready:false,seq:0,queue:[],sending:false};
      if (leftPage || document.hidden) {end();return;}
      $("viewer").hidden = false;
      $("lobby").hidden = true;
      $("end").focus({preventScroll:true});
      await frames(session);
    } catch (err) {
      if (!session || live === session) end(err.message);
    } finally { if (!closing && !live) $("start").disabled = false; }
  };
  function leave() {
    leftPage = true;
    if (live) end();
  }
  $("end").onclick = leave;
  window.addEventListener("pagehide",leave);
  document.addEventListener("visibilitychange",()=>{if(document.hidden) leave();});

  // Serialize batches. Never replay a click or a keystroke after a network failure.
  async function input(event) {
    const s = live;
    if (!s?.ready) return;
    if (panel) return;
    s.activeAt = performance.now();
    s.wake?.();
    if (["click","right","key","down"].includes(event.kind)) vibrate();
    const tail = s.queue.at(-1);
    if (tail?.kind === "move" && event.kind === "move") s.queue.pop();
    if (tail?.kind === "scroll" && event.kind === "scroll") {
      tail.dx = limit(tail.dx+event.dx,-800,800);
      tail.dy = limit(tail.dy+event.dy,-800,800);
    } else {
      if (s.queue.length >= 64) { end("Connection too slow. Session stopped."); return; }
      s.queue.push(event);
    }
    if (s.sending) return;
    s.sending = true;
    try {
      while (live === s && s.queue.length) {
        // Isolate large Unicode text so a batch cannot exceed the form limit.
        const nextText = s.queue.findIndex(e=>e.kind==="text");
        const events = s.queue.splice(0,nextText===0 ? 1 : nextText<0 ? 16 : Math.min(16,nextText));
        await check(await request("input",{id:s.id,seq:++s.seq,events:JSON.stringify(events)},
          AbortSignal.any([s.abort.signal,AbortSignal.timeout(4000)])));
      }
    } catch(err) { if (live === s) end(err.message); }
    finally { s.sending = false; }
  }
  function setMode(next) {
    mode = next;
    for (const name of ["scroll","drag"]) $(name).setAttribute("aria-pressed",String(mode===name));
  }
  for (const name of ["scroll","drag"]) $(name).onclick = () => setMode(mode===name ? "" : name);
  // Reserve the entire contact sequence once a third finger joins. Never
  // turn the remaining fingers into a pinch or a tap as they lift.
  let hintTimer;
  function hint(label) {
    clearTimeout(hintTimer);
    $("gestureHint").textContent = label;
    $("gestureHint").hidden = false;
    hintTimer = setTimeout(()=>{ $("gestureHint").hidden = true; },1100);
  }
  // Recognize while moving. Some browsers deliver the final coordinates
  // only on pointerup, and individual fingers may lift at different times.
  function recognizeSwipe() {
    const deltas = Array.from(swipe.starts, ([id, start]) => {
      const p = swipe.ends.get(id) || fingers.get(id);
      return {x:p.x-start.x, y:p.y-start.y};
    });
    const average = axis => deltas.reduce((sum,p)=>sum+p[axis],0)/3;
    const x = average("x"), y = average("y");
    const horizontal = Math.abs(x) > Math.abs(y);
    const axis = horizontal ? "x" : "y", delta = horizontal ? x : y;
    if (Math.abs(delta) < 32 || Math.abs(delta) < 1.35*Math.abs(horizontal ? y : x)) return;
    if (!deltas.every(p => p[axis]*Math.sign(delta) >= 10)) return;
    const key = horizontal ? (x<0 ? "Right" : "Left") : (y<0 ? "Up" : "Down");
    swipe.done = true;
    hint({Right:"Next desktop",Left:"Previous desktop",Up:"Mission Control",Down:"App windows"}[key]);
    input({kind:"key",key,modifiers:["ctrl"]});
  }
  stage.oncontextmenu = e => e.preventDefault();
  stage.onpointerdown = e => {
    if (!live?.ready || panel) return;
    e.preventDefault();
    stage.setPointerCapture(e.pointerId);
    const p = local(e), pos = trackpad ? cursor : remote(p);
    fingers.set(e.pointerId,p);
    clearTimeout(hold);
    if (fingers.size > 1) {
      if (gesture?.drag) {input({kind:"up"}); setMode("");}
      gesture = lastTap = null;
      if (swipe || fingers.size >= 3) {
        if (swipe) swipe.done = true;
        else {
          swipe = {starts:new Map(fingers),ends:new Map(),done:false};
          hint("3 fingers");
        }
        pinch = null;
      } else {
        const start = pair();
        pinch = {start,prev:start,kind:null,pos:trackpad ? cursor : remote(start.center,true)};
      }
      return;
    }
    if (!pos) return;
    gesture = {start:p,prev:p,pos,drag:mode==="drag",moved:false};
    if (e.button===2) { input({kind:"right",...pos}); gesture=null; return; }
    if (gesture.drag) input({kind:"down",...pos});
    else hold = setTimeout(()=>{
      if (gesture && !gesture.moved) {input({kind:"right",...pos});gesture=null;}
    },550);
  };
  stage.onpointermove = e => {
    if (!fingers.has(e.pointerId)) return;
    const p = local(e);
    fingers.set(e.pointerId,p);
    if (swipe) {
      if (!swipe.done) recognizeSwipe();
      return;
    }
    if (pinch && fingers.size>1) {
      const next = pair();
      const {start,prev,pos} = pinch;
      if (!pinch.kind) {
        const spread = Math.abs(next.size-start.size);
        const travel = distance(next.center,start.center);
        if (Math.max(spread,travel)<10) return;
        pinch.kind = spread > travel*1.4 ? "zoom" : "scroll";
      }
      if (pinch.kind==="zoom") {
        const anchor = trackpad ? {x:left+width*cursor.x,y:top+height*cursor.y} : prev.center;
        layout(zoom*next.size/prev.size,anchor,trackpad ? anchor : next.center);
      } else {
        input({kind:"scroll",...pos,dx:limit(Math.round((next.center.x-prev.center.x)*2),-800,800),
          dy:limit(Math.round((next.center.y-prev.center.y)*2),-800,800)});
      }
      pinch.prev = next;
      return;
    }
    if (!gesture) return;
    const g = gesture;
    if (!g.drag && !g.moved && distance(p,g.start)<6) return;
    clearTimeout(hold);
    g.moved = true;
    if (trackpad && mode!=="scroll") movePointer(p,g.prev);
    else if (g.drag) input({kind:"move",...remote(p,true)});
    else if (mode==="scroll" || zoom===1) {
      input({kind:"scroll",...g.pos,dx:limit(Math.round((p.x-g.prev.x)*2),-800,800),
        dy:limit(Math.round((p.y-g.prev.y)*2),-800,800)});
    } else layout(zoom,g.prev,p);
    g.prev = p;
  };
  function finish(e) {
    if (!fingers.has(e.pointerId)) return;
    if (swipe) {
      if (!swipe.done) {
        if (e.type === "pointerup") {
          swipe.ends.set(e.pointerId,local(e));
          recognizeSwipe();
        } else {
          swipe.done = true;
          hint("Swipe cancelled · use shortcut bar");
        }
      }
      fingers.delete(e.pointerId);
      if (!fingers.size) swipe = null;
      return;
    }
    fingers.delete(e.pointerId);
    clearTimeout(hold);
    if (fingers.size<2) pinch=null;
    const g=gesture;
    gesture=null;
    if (!g) return;
    if (g.drag) {input({kind:"up"}); setMode("");}
    else if (!g.moved && e.type==="pointerup") {
      const now=performance.now();
      const twice=lastTap && now-lastTap.time<400 && distance(g.start,lastTap.p)<20;
      input({kind:"click",...g.pos,count:twice?2:1});
      lastTap=twice ? null : {time:now,p:g.start};
    }
  }
  stage.onpointerup = stage.onpointercancel = stage.onlostpointercapture = finish;
  $("plus").onclick = () => layout(zoom*1.5);
  $("minus").onclick = () => layout(zoom/1.5);
  $("fit").onclick = () => layout(1);
  new ResizeObserver(()=>{if(live?.ready) layout(1);}).observe(stage);
  $("expand").onclick = async () => {
    try {
      if (document.fullscreenElement) await document.exitFullscreen();
      else {await $("viewer").requestFullscreen(); await screen.orientation?.lock?.("landscape");}
    } catch { $("quality").textContent = "Rotate phone"; }
  };
  document.addEventListener("fullscreenchange",()=>{$("expand").textContent = document.fullscreenElement?"Exit full":"Full screen";});
  function keyboard(on) {
    $("keys").hidden = !on;
    $("keyboard").setAttribute("aria-pressed",String(on));
    if (on) $("words").focus();
    else { $("words").blur(); $("words").value=""; }
  }
  $("keyboard").onclick = () => keyboard($("keys").hidden);
  $("hideKeys").onclick = () => keyboard(false);
  $("typing").onsubmit = e => {
    e.preventDefault();
    const text = $("words").value;
    if (!live?.ready) return;
    if (text) input({kind:"text",text});
    else input({kind:"key",key:"Enter",modifiers:[]});
    $("words").value="";
    $("words").focus();
  };
  for (const button of document.querySelectorAll("[data-key]")) {
    const key = button.dataset.key;
    button.onpointerdown = e=>e.preventDefault();
    const modifier = button.dataset.mod || (key.length===1 ? "cmd" : null);
    button.onclick = ()=>input({kind:"key",key,modifiers:modifier?[modifier]:[]});
  }
  function viewport() {
    $("viewer").style.height = (window.visualViewport?.height || window.innerHeight)+"px";
    $("viewer").style.top = (window.visualViewport?.offsetTop || 0)+"px";
  }
  window.visualViewport?.addEventListener("resize",viewport);
  window.visualViewport?.addEventListener("scroll",viewport);
  viewport();
})();
