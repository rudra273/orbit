(() => {
  const $ = id => document.getElementById(id);
  const draft=$("draft"), project=$("project"), context=$("context"), model=$("model"), output=$("output");
  let listId=0;
  let requestId=0, revision=0, loading=false, busy=false;
  function resetConsent(){ $("share").checked=false; }
  function sync(){
    $("consent").hidden=model.value==="ollama";
    $("improve").disabled=busy||loading||!draft.value.trim();
    $("improve").textContent=busy?"Working…":$("goal").selectedOptions[0].textContent;
    $("preview").disabled=busy||!draft.value.trim();
    $("save").disabled=busy||!project.value;
  }
  async function post(action,fields){
    const body=new URLSearchParams({action,csrf:$("pad").dataset.csrf,project:project.value,...fields});
    const response=await fetch("/ui/pad",{method:"POST",body,cache:"no-store"});
    if(response.redirected) throw Error("Session expired. Sign in again in a new tab.");
    if(!response.ok) throw Error(response.status===422?await response.text():"Request failed. Your draft is intact.");
    return (await response.json()).text;
  }
  function changed(){revision++; resetConsent();sync();}
  async function load(){
    listId++;$("bookmarks").replaceChildren();
    changed(); const request=++requestId;
    context.value=""; context.disabled=true; output.value=""; $("result").hidden=true; loading=true; sync();
    $("notice").textContent="Reading project memory…";
    try{
      const text=await post("context",{});
      if(request!==requestId)return;
      context.value=text; $("sources").open=!!text; $("notice").textContent=text?"Review project context before generation.":"";
    }catch(e){if(request===requestId)$("notice").textContent=e.message;}
    finally{if(request===requestId){loading=false;context.disabled=false;changed();}}
  }
  function useDraft(text,goal){
    if(draft.value.trim()&&!confirm("Replace the current draft?"))return;
    draft.value=text;if(goal)$("goal").value=goal;
    output.value="";$("result").hidden=true;changed();draft.focus();
  }
  async function library(action,fields={}){
    const seq=++listId,box=$("bookmarks");
    try{
      const items=JSON.parse(await post(action,fields));
      if(seq!==listId)return;
      box.replaceChildren();
      for(const item of items){
        const row=document.createElement("div");row.className="actions";
        function add(label,fn){
          const b=document.createElement("button");b.className="secondary";b.textContent=label;b.onclick=fn;row.append(b);
        }
        add(new Date(item.saved*1000).toLocaleDateString()+" · "+item.draft.slice(0,64),()=>useDraft(item.draft));
        add(item.favorite?"Unfavorite":"Favorite",()=>library("favorite",{id:item.id}));
        add("Delete",()=>{if(confirm("Delete this saved prompt?"))return library("remove",{id:item.id});});
        box.append(row);
      }
      $("notice").textContent=items.length?items.length+" saved for this selection.":"No saved prompts for this selection.";
    }catch(e){if(seq===listId)$("notice").textContent=e.message;}
  }
  $("bookmark").onclick=()=>{if(draft.value.trim()&&confirm("Save this draft locally for the current project selection?"))return library("bookmark",{draft:draft.value});};
  $("reload").onclick=()=>library("library");
  $("feature").onclick=()=>useDraft("Feature goal\n\nUser workflow\n\nConstraints\n\nAcceptance tests\n","plan");
  $("debug").onclick=()=>useDraft("Problem\n\nExpected behavior\n\nActual behavior\n\nSteps to reproduce\n\nVerify the root cause and add a regression test.","rewrite");
  $("briefing").onclick=()=>useDraft("Prepare my project briefing for "+new Date().toLocaleDateString()+". Use the reviewed context from memory and flag missing information.","briefing");
  $("transfer").onsubmit=()=>{$("brain-target").value=project.value;};
  $("goal").value=$("pad").dataset.mode;
  project.onchange=load; model.onchange=changed; $("goal").onchange=changed;
  draft.oninput=context.oninput=changed;
  $("reset").onclick=()=>{draft.value="";output.value="";$("result").hidden=true;changed();draft.focus();};
  $("preview").onclick=()=>{
    if(busy||!draft.value.trim())return;
    resetConsent();output.value=draft.value;$("result").hidden=false;
    $("notice").textContent="Draft ready for review. No model was called.";output.focus();
  };
  $("improve").onclick=async()=>{
    if(busy||loading)return;
    if(model.value!=="ollama"&&!$("share").checked){$("notice").textContent="Confirm sharing with the selected provider first.";return;}
    const current=revision;
    busy=true;sync();$("notice").textContent="Generating…";
    try{
      const text=await post("generate",{draft:draft.value,context:context.value,model:model.value,goal:$("goal").value,share:$("share").checked?"yes":"no"});
      if(current!==revision){$("notice").textContent="Inputs changed. Generate again.";return;}
      output.value=text;$("result").hidden=false;$("notice").textContent="Ready for review.";output.focus();
    }catch(e){$("notice").textContent=e.message;}
    finally{busy=false;resetConsent();sync();}
  };
  $("copy").onclick=async()=>{try{await navigator.clipboard.writeText(output.value);$("copy").textContent="Copied";setTimeout(()=>$("copy").textContent="Copy",1400);}catch{output.select();$("notice").textContent="Use the system Copy command."; }};
  $("revise").onclick=()=>{draft.value=output.value;changed();draft.focus();};
  $("save").onclick=async()=>{
    if(!project.value||!confirm("Save this to memory as a checkpoint for "+project.selectedOptions[0].textContent+"?"))return;
    busy=true;sync();
    try{$("notice").textContent=await post("save",{draft:output.value});}catch(e){$("notice").textContent=e.message;}
    finally{busy=false;sync();}
  };
  sync();if(project.value)load();
})();
