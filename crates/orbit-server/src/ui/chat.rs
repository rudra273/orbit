//! Owner chat with optional live rendering and a plain form fallback.
mod live;
mod markdown;
use super::*;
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
        recent.push_str("<p class=muted style=\"padding:.5rem .6rem;font-size:.83rem\">No previous chats yet.</p>");
    }

    let revision = thread.turns.len();
    let hidden = format!(
        "<input type=hidden name=csrf value=\"{}\"><input type=hidden name=id value=\"{id}\"><input type=hidden name=revision value=\"{revision}\">",
        esc(&s.csrf)
    );
    let selected = retry
        .or_else(|| thread.turns.last())
        .filter(|turn| turn.provider == Provider::OpenRouter)
        .map(|turn| turn.model.as_str());

    let mut controls = format!(
        "<label class=composer-select><span>Model</span><select name=provider aria-label=\"Model\"><option value=ollama>Ollama · {}</option>",
        esc(state.chat.model())
    );
    let models = state.chat.hosted_models();
    if models.is_empty() {
        controls.push_str("<option value=openrouter disabled>OpenRouter · key required</option>");
    } else {
        controls.push_str("<optgroup label=OpenRouter>");
        for (model_id, name) in models {
            controls.push_str(&format!(
                "<option value=\"openrouter:{}\"{}>OpenRouter · {}</option>",
                esc(model_id),
                if selected == Some(model_id) { " selected" } else { "" },
                esc(name)
            ));
        }
        controls.push_str("</optgroup>");
    }
    controls.push_str("</select></label>");

    let mut stream_body = String::new();
    let mut delete_control = String::new();
    let thread_heading = thread.project.as_deref().map(esc).unwrap_or_else(|| {
        if revision == 0 {
            "New chat".into()
        } else {
            "Chat".into()
        }
    });

    if revision == 0 {
        stream_body.push_str(&format!(
            "<div class=chat-intro>\
               <span class=brand-mark aria-hidden=true>{}</span>\
               <h1>Ask Orbit</h1>\
               <p class=muted>Query your decisions, revisit a project’s context, or plan what comes next.</p>\
               <div class=chat-starters>\
                 <button type=button class=chat-starter data-prompt=\"What decisions have I made recently across my projects?\">Recent decisions</button>\
                 <button type=button class=chat-starter data-prompt=\"Summarize what you currently know about my preferences.\">My preferences</button>\
                 <button type=button class=chat-starter data-prompt=\"Where did we leave off on my active project?\">Where we left off</button>\
               </div>\
             </div>",
            icons::BRAND_SVG
        ));
        let projects = match state.memory.projects().await {
            Ok(p) => p,
            Err(e) => return internal(e),
        };
        controls.push_str(
            "<label class=composer-select><span>Project</span><select name=project aria-label=\"Project\"><option value=\"\">Auto-detect</option>",
        );
        for (_, name) in projects {
            controls.push_str(&format!(
                "<option value=\"{}\"{}>{}</option>",
                esc(&name),
                if thread.project.as_ref() == Some(&name) {
                    " selected"
                } else {
                    ""
                },
                esc(&name)
            ));
        }
        controls.push_str("</select></label>");
    } else {
        delete_control = format!(
            "<details><summary class=\"muted\">Delete</summary>\
             <form method=post action=/ui/chat style=\"margin-top:.55rem\">{hidden}\
             <p class=muted style=\"font-size:.82rem\">Remove all messages in this chat?</p>\
             <button class=\"btn-danger btn-sm\" name=action value=delete>Delete permanently</button></form></details>"
        );
    }

    for (i, t) in thread.turns.iter().enumerate() {
        let cite_chips: String = t
            .sources
            .iter()
            .enumerate()
            .map(|(n, src)| {
                let text = esc(&src.text);
                match &src.belief {
                    Some(key) => format!(
                        "<a class=cite-chip href=\"/ui/belief/{}\"><span class=cite-num>[{}]</span><span>{text}</span></a>",
                        query(key),
                        n + 1
                    ),
                    None => format!(
                        "<span class=cite-chip><span class=cite-num>[{}]</span><span>{text}</span></span>",
                        n + 1
                    ),
                }
            })
            .collect();
        let cites_row = if cite_chips.is_empty() {
            String::new()
        } else {
            format!("<div class=chat-cites>{cite_chips}</div>")
        };
        stream_body.push_str(&format!(
            "<article{}><div class=chat-question>{}</div>\
             <h2>Orbit <small class=muted>· {} · {}</small></h2>\
             <div class=chat-answer>{}</div>\
             {cites_row}\
             <details><summary>Memory context</summary><pre>{}</pre></details></article>",
            if i + 1 == revision { " id=latest" } else { "" },
            esc(&t.question),
            t.provider.label(),
            esc(&t.model),
            markdown::render(&t.answer),
            esc(&t.context),
        ));
    }

    let status = if let Some(turn) = retry {
        stream_body.push_str(match turn.provider {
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
        format!(
            "<form class=composer method=post action=/ui/chat>{hidden}\
             <textarea name=question aria-label=\"Message Orbit\" placeholder=\"Ask Orbit anything about your memory…\" rows=2 maxlength=4000 required>{}</textarea>\
             <div class=composer-bar>{controls}<button class=composer-send>Send ↑</button></div></form>",
            esc(retry.map(|turn| turn.question.as_str()).unwrap_or_default())
        )
    } else {
        "<div class=callout>This chat has reached 60 replies. <a href=/ui/chat>Start another chat</a>.</div>"
            .to_string()
    };

    let footnote = if !state.chat.hosted_models().is_empty() {
        "Ollama runs locally. OpenRouter sends your question, retrieved memories and up to five prior exchanges externally. Charges may apply."
    } else {
        "Ollama runs locally. Set OPENROUTER_API_KEY and restart Orbit to enable OpenRouter."
    };

    let body = format!(
        "<div class=chat>\
           <aside class=chat-threads aria-label=\"Recent chats\">\
             <a class=\"button secondary btn-block\" href=/ui/chat>{plus_ico}<span>New chat</span></a>\
             <div class=chat-threads-label>Recent chats</div>\
             <div class=chat-threads-list>{recent}</div>\
           </aside>\
           <section class=chat-main>\
             <header class=chat-header>\
               <div class=chat-header-left>\
                 <button type=button class=\"icon-btn chat-drawer-btn\" popovertarget=chat-threads-sheet aria-label=\"Recent chats\">{menu_ico}</button>\
                 <h1>{thread_heading}</h1>\
               </div>\
               <div>{delete_control}</div>\
             </header>\
             <div class=chat-stream><div class=chat-stream-inner>{stream_body}</div></div>\
             <div class=chat-dock>\
               <div class=chat-dock-inner>\
                 {composer}\
                 <p class=chat-footnote>{footnote} Chats stay separate from memory.</p>\
               </div>\
             </div>\
           </section>\
           <div id=chat-threads-sheet popover class=\"sheet sheet-left\">\
             <div class=sheet-panel>\
               <div class=sheet-head><strong>Recent chats</strong>\
                 <button type=button class=sheet-close popovertarget=chat-threads-sheet popovertargetaction=hide aria-label=\"Close chats\">{close_ico}</button>\
               </div>\
               <a class=\"button secondary btn-block\" href=/ui/chat>{plus_ico}<span>New chat</span></a>\
               <div class=chat-threads-list>{recent}</div>\
             </div>\
           </div>\
         </div>",
        plus_ico = icons::PLUS,
        menu_ico = icons::MENU,
        close_ico = icons::CLOSE,
    );

    render_workspace(state, status, "Chat", s, &body).await
}
