//! Owner chat with optional live rendering and a plain form fallback.
mod live;
mod markdown;
use super::{
    shell::{Screen, Section},
    *,
};
use crate::chat::{Provider, Thread};
use orbit_ledger::secrets::redact_secrets;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/ui/chat", get(open).post(submit))
}

async fn open(State(state): State<Arc<AppState>>, headers: HeaderMap, Query(params): Query<Form>) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let (id, thread) = match params.get("id") {
        None => (
            Uuid::now_v7(),
            Thread {
                project: params.get("project").filter(|v| !v.is_empty()).cloned(),
                ..Default::default()
            },
        ),
        Some(value) => {
            let Ok(id) = Uuid::parse_str(value) else {
                return missing();
            };
            match state.chat.load(id).await {
                Ok(Some(t)) => (id, t),
                Ok(None) => return missing(),
                Err(e) => return internal(e),
            }
        }
    };
    let offset = params.get("offset").and_then(|v| v.parse().ok()).unwrap_or_default();
    render(&state, &session, id, &thread, None, offset).await
}

fn missing() -> Response {
    failure(StatusCode::NOT_FOUND, "Conversation not found.")
}
fn stale() -> Response {
    failure(
        StatusCode::CONFLICT,
        "This conversation changed. Reopen it in Chat before continuing.",
    )
}

async fn submit(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, f) = match checked(&state, &headers, &body).await {
        Ok(v) => v,
        Err(e) => return *e,
    };
    if headers.get(header::ACCEPT).is_some_and(|v| v == "application/x-ndjson") && !f.contains_key("action") {
        return live::start(state, session, f);
    }
    process(state, session, f, None).await
}

async fn process(state: Arc<AppState>, session: Session, f: Form, tx: Option<&live::Sender>) -> Response {
    let Some(id) = f.get("id").and_then(|v| Uuid::parse_str(v).ok()) else {
        return missing();
    };
    let Some(revision) = f.get("revision").and_then(|v| v.parse::<i32>().ok()) else {
        return stale();
    };
    let Some(_permit) = state.writes.enter().await else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, crate::writes::PAUSED_MESSAGE);
    };
    if f.get("action").is_some_and(|v| v == "delete") {
        return match state.chat.delete(id, revision).await {
            Ok(true) => Redirect::to("/ui/chat").into_response(),
            Ok(false) => stale(),
            Err(e) => internal(e),
        };
    }
    let thread = match state.chat.load(id).await {
        Ok(Some(t)) if t.turns.len() as i32 == revision && revision < 60 => t,
        Ok(None) if revision == 0 => {
            let project = f.get("project").filter(|v| !v.is_empty()).cloned();
            if let Some(name) = &project {
                match state.memory.projects().await {
                    Ok(list) if list.iter().any(|(_, n)| n == name) => (),
                    Ok(_) => return failure(StatusCode::BAD_REQUEST, "Choose a project from the list."),
                    Err(e) => return internal(e),
                }
            }
            Thread {
                project,
                ..Default::default()
            }
        }
        Ok(_) => return stale(),
        Err(e) => return internal(e),
    };
    let question = f.get("question").map(|v| v.trim()).unwrap_or_default();
    if question.is_empty() || question.chars().count() > 4000 || question.contains('\0') {
        return failure(StatusCode::BAD_REQUEST, "Enter a message of 1 to 4,000 characters.");
    }
    let Some(selection) = state
        .chat
        .selection(f.get("provider").map(String::as_str).unwrap_or("ollama"))
    else {
        return failure(
            StatusCode::BAD_REQUEST,
            "This model is unavailable. Reload Chat and choose a listed model.",
        );
    };
    let question = redact_secrets(question).0;
    let mut turn = match state.chat.prepare(&state.memory, &thread, question, selection).await {
        Ok(t) => t,
        Err(e) => return internal(e),
    };
    let result = if let Some(tx) = tx {
        tokio::select! {
            _ = tx.closed() => return StatusCode::REQUEST_TIMEOUT.into_response(),
            result = state.chat.generate(&thread, &mut turn, |text| live::preview(tx, text)) => result,
        }
    } else {
        state.chat.generate(&thread, &mut turn, |_| {}).await
    };
    if result.is_err() {
        if tx.is_some() {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        return render(&state, &session, id, &thread, Some(&turn), 0).await;
    }
    match state.chat.append(id, &thread, &turn).await {
        Ok(true) => Redirect::to(&format!("/ui/chat?id={id}#latest")).into_response(),
        Ok(false) => stale(),
        Err(e) => internal(e),
    }
}

async fn render(
    state: &AppState,
    s: &Session,
    id: Uuid,
    thread: &Thread,
    retry: Option<&crate::chat::Turn>,
    offset: u32,
) -> Response {
    let rows = match state.chat.recent(offset).await {
        Ok(rows) => rows,
        Err(e) => return internal(e),
    };
    let mut recent = String::new();
    if offset > 0 {
        recent.push_str(&format!(
            "<a class=chat-thread-link href=/ui/chat?offset={}>← Newer chats</a>",
            offset.saturating_sub(50)
        ));
    }
    for (key, title) in rows.iter().take(50) {
        recent.push_str(&format!(
            "<a class=chat-thread-link href=\"/ui/chat?id={key}&amp;offset={offset}\"{}>{}</a>",
            if *key == id { " aria-current=page" } else { "" },
            esc(title)
        ));
    }
    if rows.len() > 50 {
        recent.push_str(&format!(
            "<a class=chat-thread-link href=/ui/chat?offset={}>Older chats →</a>",
            offset.saturating_add(50)
        ));
    }
    if recent.is_empty() {
        recent.push_str("<p class=block-note>No chats yet.</p>");
    }

    let revision = thread.turns.len();
    let hidden = format!(
        "<input type=hidden name=csrf value=\"{}\"><input type=hidden name=id value=\"{id}\"><input type=hidden name=revision value=\"{revision}\">",
        esc(&s.csrf)
    );
    let projects = if revision == 0 {
        match state.memory.projects().await {
            Ok(p) => p,
            Err(e) => return internal(e),
        }
    } else {
        vec![]
    };
    let heading = match thread.project.as_deref() {
        Some(name) => esc(name),
        None if revision == 0 => "New chat".into(),
        None => "Chat".into(),
    };

    let mut stream = if revision == 0 { intro() } else { String::new() };
    for (i, turn) in thread.turns.iter().enumerate() {
        stream.push_str(&exchange(turn, i + 1 == revision));
    }
    let status = if let Some(turn) = retry {
        stream.push_str(match turn.provider {
            Provider::Ollama => {
                "<div class=\"callout danger chat-error\" role=alert>Ollama couldn’t reply. Check that Ollama is running and the model is installed, then send again.</div>"
            }
            Provider::OpenRouter => {
                "<div class=\"callout danger chat-error\" role=alert>OpenRouter couldn’t reply. Check the connection, API key, model and available credits, or switch to Ollama.</div>"
            }
        });
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::OK
    };

    let composer = if revision < 60 {
        let (chip, options) = options(state, thread, retry, &projects, revision == 0);
        format!(
            "<form class=composer method=post action=/ui/chat>{hidden}\
             <textarea name=question aria-label=\"Message Orbit\" placeholder=\"Ask your memory\" rows=1 maxlength=4000 required>{}</textarea>\
             <button class=\"icon-btn composer-send\" aria-label=Send>{}</button>\
             <div class=composer-bar>{chip}<p class=chat-footnote>\
             <span class=note-local>Runs on your Mac.</span>\
             <span class=note-hosted>Sends this and related memories to OpenRouter.</span></p></div>{options}</form>",
            esc(retry.map(|turn| turn.question.as_str()).unwrap_or_default()),
            icons::SEND,
        )
    } else {
        "<div class=callout>This chat has reached 60 replies. <a href=/ui/chat>Start another chat</a>.</div>"
            .to_string()
    };

    // The bottom bar is hidden inside a conversation, so the way back is here.
    let lead = if revision > 0 {
        format!(
            "<a class=\"icon-btn chat-back\" href=/ui/chat aria-label=\"Back to Chat\">{}</a>",
            icons::BACK
        )
    } else {
        String::new()
    };
    let (delete_item, delete_sheet) = if revision > 0 {
        (
            "<button type=button class=danger popovertarget=delete-chat>Delete chat</button>",
            kit::sheet(
                "delete-chat",
                "Delete this chat?",
                &format!(
                    "<p>Every message in it is removed for good. Your memories are not affected.</p>\
                     <form method=post action=/ui/chat>{hidden}<div class=sheet-actions>\
                     <button class=btn-danger name=action value=delete>Delete permanently</button></div></form>"
                ),
            ),
        )
    } else {
        ("", String::new())
    };

    let body = format!(
        "<div class=chat>\
           <aside class=chat-threads aria-label=\"Recent chats\">\
             <a class=\"button btn-tonal btn-block\" href=/ui/chat>{plus}<span>New chat</span></a>\
             <div class=chat-threads-list>{recent}</div>\
           </aside>\
           <section class=chat-main>\
             <header class=\"app-bar chat-header\">{lead}\
               <h1 class=app-bar-title>{heading}</h1>\
               <button type=button class=\"icon-btn chat-drawer-btn\" popovertarget=chat-threads-sheet aria-label=\"Recent chats\">{history}</button>\
               <button type=button class=icon-btn popovertarget=chat-menu aria-label=\"More options\">{more}</button>\
             </header>\
             <div id=chat-menu popover class=menu><a href=/ui/chat>New chat</a>{delete_item}\
               <a href=/ui/search>Search memory</a><a href=/ui/settings>Settings</a></div>\
             <div class=chat-stream><div class=chat-stream-inner>{stream}</div></div>\
             <div class=chat-dock><div class=chat-dock-inner>{composer}</div></div>\
           </section>{threads}{delete_sheet}\
         </div>",
        plus = icons::PLUS,
        history = icons::HISTORY,
        more = icons::MORE_VERT,
        threads = kit::sheet(
            "chat-threads-sheet",
            "Recent chats",
            &format!(
                "<a class=\"button btn-tonal btn-block\" href=/ui/chat>{}<span>New chat</span></a>\
                 <div class=chat-threads-list>{recent}</div>",
                icons::PLUS
            ),
        ),
    );

    Screen::new(Section::Chat, "Chat")
        .status(status)
        .class("is-chat")
        .script(page::Script::Chat)
        .own_bar()
        .focused(revision > 0)
        .render(state, &body)
        .await
}

/// What an empty chat shows: what it is for, and three questions to start with.
fn intro() -> String {
    let starters: String = [
        (
            "Recent decisions",
            "What decisions have I made recently across my projects?",
        ),
        (
            "My preferences",
            "Summarize what you currently know about my preferences.",
        ),
        ("Where we left off", "Where did we leave off on my active project?"),
    ]
    .iter()
    .map(|(label, prompt)| {
        format!("<button type=button class=\"chip chat-starter\" data-prompt=\"{prompt}\">{label}</button>")
    })
    .collect();
    format!(
        "<div class=chat-intro><h2>Ask your memory</h2>\
         <p>Answers come from what Orbit remembers, with the sources shown.</p>\
         <div class=chat-starters>{starters}</div></div>"
    )
}

/// One question and its answer, with the memories behind it folded below.
fn exchange(t: &crate::chat::Turn, latest: bool) -> String {
    let sources: String = t
        .sources
        .iter()
        .map(|src| {
            let text = esc(&src.text);
            match &src.belief {
                Some(key) => format!("<li><a href=\"/ui/belief/{}\">{text}</a></li>", query(key)),
                None => format!("<li>{text}</li>"),
            }
        })
        .collect();
    let sources = if sources.is_empty() {
        String::new()
    } else {
        format!(
            "<details class=chat-sources><summary>Sources ({})</summary><ol>{sources}</ol></details>",
            t.sources.len()
        )
    };
    format!(
        "<article{}><div class=chat-question>{}</div><h2 class=sr-only>Orbit</h2>\
         <div class=chat-answer>{}</div>{sources}\
         <details><summary>How this was answered</summary><p class=block-note>{} · {}</p><pre>{}</pre></details></article>",
        if latest { " id=latest" } else { "" },
        esc(&t.question),
        markdown::render(&t.answer),
        t.provider.label(),
        esc(&t.model),
        esc(&t.context),
    )
}

/// The chip that names the model, and the sheet that chooses it and the project.
fn options(
    state: &AppState,
    thread: &Thread,
    retry: Option<&crate::chat::Turn>,
    projects: &[(Uuid, String)],
    new: bool,
) -> (String, String) {
    let selected = retry
        .or_else(|| thread.turns.last())
        .filter(|turn| turn.provider == Provider::OpenRouter)
        .map(|turn| turn.model.as_str());
    let local = format!("Ollama · {}", esc(state.chat.model()));
    let models = state.chat.hosted_models();
    let mut current = local.clone();
    let mut hosted = String::new();
    for (model, name) in &models {
        let name = format!("OpenRouter · {}", esc(name));
        let on = selected == Some(*model);
        hosted.push_str(&format!(
            "<option value=\"openrouter:{}\"{}>{name}</option>",
            esc(model),
            if on { " selected" } else { "" },
        ));
        if on {
            current = name;
        }
    }
    let (hosted, note) = if models.is_empty() {
        (
            "<option value=openrouter disabled>OpenRouter · key required</option>".to_string(),
            "To use OpenRouter, set <code>OPENROUTER_API_KEY</code> and restart Orbit.",
        )
    } else {
        (
            format!("<optgroup label=OpenRouter>{hosted}</optgroup>"),
            "OpenRouter gets your question, the memories found for it and up to five earlier exchanges. Charges may apply.",
        )
    };
    let project = if new {
        let list: String = projects
            .iter()
            .map(|(_, name)| {
                format!(
                    "<option value=\"{}\"{}>{}</option>",
                    esc(name),
                    if thread.project.as_ref() == Some(name) {
                        " selected"
                    } else {
                        ""
                    },
                    esc(name)
                )
            })
            .collect();
        format!("<label>Project<select name=project><option value=\"\">Any project</option>{list}</select></label>")
    } else {
        String::new()
    };
    (
        format!(
            "<button type=button class=\"chip chat-options-btn\" popovertarget=chat-options>\
             <span class=sr-only>Chat options: </span><span class=chat-model>{current}</span></button>"
        ),
        kit::sheet(
            "chat-options",
            "Chat options",
            &format!(
                "<div class=form-stack><label>Model<select name=provider><option value=ollama>{local}</option>{hosted}</select></label>{project}\
                 <p class=block-note>Ollama runs on your Mac and sends nothing out. {note}</p>\
                 <p class=block-note>Chats are kept apart from your memories.</p>\
                 <div class=sheet-actions><button type=button popovertarget=chat-options popovertargetaction=hide>Done</button></div></div>"
            ),
        ),
    )
}
