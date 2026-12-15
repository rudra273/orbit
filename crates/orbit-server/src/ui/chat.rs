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
        None => (Uuid::now_v7(), Thread::default()),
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
            _=tx.closed()=>return StatusCode::REQUEST_TIMEOUT.into_response(),
            result=state.chat.generate(&thread,&mut turn,|text|live::preview(tx,text))=>result,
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
            "<a href=/ui/chat?offset={}>← Newer chats</a>",
            offset.saturating_sub(50)
        ));
    }
    for (key, title) in rows.iter().take(50) {
        recent.push_str(&format!(
            "<a href=\"/ui/chat?id={key}&amp;offset={offset}\" {}>{}</a>",
            if *key == id { "aria-current=page" } else { "" },
            esc(title)
        ));
    }
    if rows.len() > 50 {
        recent.push_str(&format!(
            "<a href=/ui/chat?offset={}>Older chats →</a>",
            offset.saturating_add(50)
        ));
    }
    let revision = thread.turns.len();
    let hidden = format!(
        "<input type=hidden name=csrf value=\"{}\"><input type=hidden name=id value=\"{id}\"><input type=hidden name=revision value=\"{revision}\">",
        esc(&s.csrf)
    );
    let mut body = String::new();
    let selected = retry
        .or_else(|| thread.turns.last())
        .filter(|turn| turn.provider == Provider::OpenRouter)
        .map(|turn| turn.model.as_str());
    let mut controls = format!(
        "<label>Model <select name=provider><option value=ollama>Ollama · {}</option>",
        esc(state.chat.model())
    );
    let models = state.chat.hosted_models();
    if models.is_empty() {
        controls.push_str("<option value=openrouter disabled>OpenRouter · key required</option>");
    } else {
        controls.push_str("<optgroup label=OpenRouter>");
        for (id, name) in models {
            controls.push_str(&format!(
                "<option value=\"openrouter:{}\"{}>OpenRouter · {}</option>",
                esc(id),
                if selected == Some(id) { " selected" } else { "" },
                esc(name)
            ));
        }
        controls.push_str("</optgroup>");
    }
    controls.push_str("</select></label>");
    let mut delete = String::new();
    if revision == 0 {
        body.push_str("<div class=chat-intro><span class=brand-mark aria-hidden=true></span><h1>Ask Orbit</h1><p class=muted>Pick up where you left off, revisit a decision or plan your next step.</p></div>");
        let projects = match state.memory.projects().await {
            Ok(p) => p,
            Err(e) => return internal(e),
        };
        controls.push_str("<label>Project <select name=project><option value=\"\">Auto-detect</option>");
        for (_, name) in projects {
            controls.push_str(&format!(
                "<option value=\"{}\" {}>{}</option>",
                esc(&name),
                if thread.project.as_ref() == Some(&name) {
                    "selected"
                } else {
                    ""
                },
                esc(&name)
            ));
        }
        controls.push_str("</select></label>");
    } else {
        delete = format!(
            "<details><summary>Delete chat</summary><form method=post action=/ui/chat>{hidden}<p>Remove all messages in this chat?</p><button name=action value=delete>Delete permanently</button></form></details>"
        );
        body.push_str(&format!(
            "<h1>{}</h1>",
            thread.project.as_deref().map(esc).unwrap_or_else(|| "Chat".into())
        ));
    }
    for (i, t) in thread.turns.iter().enumerate() {
        let sources = t
            .sources
            .iter()
            .enumerate()
            .map(|(n, src)| {
                let text = esc(&src.text);
                let item = match &src.belief {
                    Some(key) => format!("<a href=\"/ui/belief/{}\">{text}</a>", query(key)),
                    None => text,
                };
                format!("<p>[{}] {item}</p>", n + 1)
            })
            .collect::<String>();
        body.push_str(&format!("<article {}><div class=chat-question>{}</div><h2>Orbit <small class=muted>· {} · {}</small></h2><div class=chat-answer>{}</div><details><summary>Memory context</summary>{sources}<pre>{}</pre></details></article>",
            if i+1==revision {"id=latest"}else{""},esc(&t.question),t.provider.label(),esc(&t.model),markdown::render(&t.answer),esc(&t.context)));
    }
    let status = if let Some(turn) = retry {
        body.push_str(match turn.provider {
            Provider::Ollama=>"<p class=warn role=alert>Ollama couldn’t reply. Check that Ollama is running and the model is installed, then send again.</p>",
            Provider::OpenRouter=>"<p class=warn role=alert>OpenRouter couldn’t reply. Check the connection, API key, model and available credits, or switch to Ollama.</p>",
        });
        StatusCode::BAD_GATEWAY
    } else {
        StatusCode::OK
    };
    if revision < 60 {
        body.push_str(&format!("<form class=\"panel composer\" method=post action=/ui/chat>{hidden}<textarea name=question aria-label=\"Message Orbit\" placeholder=\"What would you like to know?\" rows=3 maxlength=4000 required>{}</textarea><div class=actions>{controls}<button>Send ↑</button></div></form>",esc(retry.map(|turn|turn.question.as_str()).unwrap_or_default())));
    } else {
        body.push_str("<p>This chat has reached 60 replies. <a href=/ui/chat>Start another chat</a>.</p>");
    }
    workspace(
        status,
        "Chat",
        s,
        &format!(
            "<div class=chat><section>{body}<p class=muted>{} Chats stay separate from memory. Check important answers against the sources.</p></section><aside><a class=\"button secondary\" href=/ui/chat>＋ New chat</a><h2>Recent chats</h2>{recent}{delete}</aside></div>",
            if !state.chat.hosted_models().is_empty() {
                "Ollama runs locally. OpenRouter sends your question, retrieved memories and up to five prior exchanges to external providers. Charges may apply."
            } else {
                "Set OPENROUTER_API_KEY and restart Orbit to enable OpenRouter."
            }
        ),
    )
}
