//! Orbit's own UI for the owner ([17 Phase 1](../../../docs/validation/17-roadmap-risks.md)):
//! browse a belief down to its claims and the exact words behind them, correct or confirm it,
//! and work the review queue.
//!
//! Server-rendered HTML with a nonce-bound streaming script on Chat and the headers of [`page`]. The
//! owner signs in once with the owner key ([`session`]). What the owner does here is their own
//! word: corrections and confirmations are `user_direct` evidence
//! ([`orbit_memory::Memory::correct_as_owner`]), so a confirmed inference becomes `stated`.
//!
//! | Route | Page |
//! |---|---|
//! | `GET /ui` | You, your projects, a search box, the review count |
//! | `GET /ui/brain?focus=&basis=` | The memory drawn as a graph, and what it holds in numbers |
//! | `GET /ui/search?q=` | What recall answers, with its status and the raw turns |
//! | `GET /ui/about/{entity}` | Every current belief about one thing |
//! | `GET /ui/belief/{bl_…}` | One belief: labels, history, claims, quotes; confirm, correct, retract |
//! | `GET /ui/review` | Open review items |
//! | `POST /ui/login`, `/ui/logout` | Sign in and out |

mod backups;
pub mod brain;
mod chat;
pub mod clients;
mod embeddings;
pub mod mac;
pub(crate) mod mac_pair;
pub mod page;
pub mod session;

use crate::AppState;
use axum::{
    Router,
    extract::{Path, Query, RawForm, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use orbit_auth::token::constant_time_eq;
use orbit_memory::{BeliefItem, CorrectAction, CorrectRequest, When};
use orbit_recall::SearchRequest;
use page::{esc, html, query};
use session::Session;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .merge(mac::router())
        .merge(chat::router())
        .merge(clients::router())
        .merge(backups::router())
        .merge(embeddings::router())
        .route("/", get(|| async { Redirect::to("/ui") }))
        .route("/ui", get(home))
        .route("/ui/brain", get(brain_page))
        .route("/ui/login", get(login_page).post(login))
        .route("/ui/logout", post(logout))
        .route("/ui/search", get(search))
        .route("/ui/about/{id}", get(about))
        .route("/ui/belief/{id}", get(belief).post(act))
        .route("/ui/review", get(review))
        .route("/ui/review/{id}", post(dismiss))
}

type Form = HashMap<String, String>;

fn form(body: &[u8]) -> Form {
    form_urlencoded::parse(body).into_owned().collect()
}

/// The signed-in session, with its cookie value.
pub(crate) fn signed_in(state: &AppState, headers: &HeaderMap) -> Option<(String, Session)> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = session::from_header(cookie)?;
    state.ui.get(value).map(|s| (value.to_string(), s))
}

fn to_login() -> Response {
    Redirect::to("/ui/login").into_response()
}

/// A page inside the signed-in layout.
fn layout(title: &str, s: &Session, body: &str) -> Response {
    workspace(StatusCode::OK, title, s, body)
}

fn workspace(status: StatusCode, title: &str, s: &Session, body: &str) -> Response {
    let nav: String = [
        ("/ui", "Overview", "◇", title == "Orbit"),
        ("/ui/chat", "Chat", "◌", title == "Chat"),
        ("/ui/mac", "My Mac", "▣", title == "My Mac"),
        ("/ui/brain", "Brain", "◎", title.starts_with("Brain")),
        ("/ui/review", "Review", "✓", title.starts_with("Review")),
        ("/ui/backups", "Backups", "↓", title.starts_with("Backups")),
        (
            "/ui/clients",
            "Connected clients",
            "↔",
            title.starts_with("Connected clients"),
        ),
        (
            "/ui/settings/embeddings",
            "Settings",
            "⚙",
            title.starts_with("Embeddings"),
        ),
    ]
    .into_iter()
    .map(|(href, name, icon, active)| {
        format!(
            "<a href=\"{href}\"{}><span class=nav-mark aria-hidden=true>{icon}</span>{name}</a>",
            if active { " aria-current=page" } else { "" },
        )
    })
    .collect();
    html(
        status,
        title,
        &format!(
            "<div class=shell><aside class=sidebar>{}<nav aria-label=\"Workspace\">{nav}</nav><footer>\
         <form method=post action=\"/ui/logout\"><input type=hidden name=csrf value=\"{}\"><button>Sign out</button></form>\
         </footer></aside><div class=workspace><header class=topbar><span class=workspace-label>Personal workspace</span>\
         <form method=get action=\"/ui/search\"><input type=search name=q placeholder=\"Search memory…\" aria-label=\"Search memory\">\
         <button class=secondary>Search</button></form></header><main class=content id=main>{body}</main></div></div>",
            page::BRAND,
            esc(&s.csrf),
        ),
    )
}

fn failure(status: StatusCode, message: &str) -> Response {
    html(
        status,
        "Orbit",
        &format!(
            "<main class=standalone>{}<div class=panel><h1>Request could not be completed</h1>\
         <p class=warn>{}</p><a href=\"/ui\">Back to Orbit</a></div></main>",
            page::BRAND,
            esc(message),
        ),
    )
}

fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "ui request failed");
    failure(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong; see the server log.",
    )
}

// --- sign-in ---------------------------------------------------------------------------------

async fn login_page(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if signed_in(&state, &headers).is_some() {
        return Redirect::to("/ui").into_response();
    }
    login_form(StatusCode::OK, None)
}

fn login_form(status: StatusCode, error: Option<&str>) -> Response {
    let error = error
        .map(|e| format!("<p class=\"notice warn\" role=alert>{}</p>", esc(e)))
        .unwrap_or_default();
    html(
        status,
        "Sign in to Orbit",
        &format!(
            "<main class=auth-frame><div class=auth-art>{}{}<div><h2>Your second brain.</h2>\
         <p>Keep track of what you learn, decide, and want to remember. Share context with the AI tools you choose.</p></div></div>\
         <div class=auth-content><div class=auth-form><p class=eyebrow>Owner access</p><h1>Sign in to Orbit</h1>\
         <p class=lede>Open your personal memory workspace.</p>{error}<form method=post action=\"/ui/login\">\
         <label for=owner-key>Owner key</label><input id=owner-key type=password name=owner_key autocomplete=current-password \
         aria-describedby=key-hint required autofocus><p class=\"muted hint\" id=key-hint>Use your <code>ORBIT_TOKEN</code> from Orbit’s configuration.</p>\
         <button>Sign in</button></form><p><a href='/ui/mac/pair'>Use a phone pairing code</a></p></div></div></main>",
            page::BRAND,
            page::ORBIT_ART,
        ),
    )
}

async fn login(State(state): State<Arc<AppState>>, RawForm(body): RawForm) -> Response {
    let f = form(&body);
    let key = f.get("owner_key").map(String::as_str).unwrap_or_default();
    if !constant_time_eq(key.as_bytes(), state.owner_key.as_bytes()) {
        return login_form(StatusCode::UNAUTHORIZED, Some("That is not the owner key."));
    }
    let value = state.ui.start();
    with_cookie(Redirect::to("/ui").into_response(), &value, &state)
}

async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    if let Some((value, s)) = signed_in(&state, &headers) {
        if !s.csrf_ok(form(&body).get("csrf").map(String::as_str).unwrap_or_default()) {
            return failure(
                StatusCode::FORBIDDEN,
                "This form has expired; reload the page and try again.",
            );
        }
        state.ui.end(&value);
    }
    with_cookie(to_login(), "", &state)
}

pub(crate) fn with_cookie(mut response: Response, value: &str, state: &AppState) -> Response {
    let secure = state.issuer.starts_with("https://");
    if let Ok(v) = HeaderValue::from_str(&session::set_cookie(value, secure)) {
        response.headers_mut().insert(header::SET_COOKIE, v);
    }
    response
}

/// The posted form, once the session and its CSRF token check out.
fn checked(state: &AppState, headers: &HeaderMap, body: &[u8]) -> Result<(Session, Form), Box<Response>> {
    let Some((_, s)) = signed_in(state, headers) else {
        return Err(Box::new(to_login()));
    };
    let f = form(body);
    if !s.csrf_ok(f.get("csrf").map(String::as_str).unwrap_or_default()) {
        return Err(Box::new(failure(
            StatusCode::FORBIDDEN,
            "This form has expired; reload the page and try again.",
        )));
    }
    Ok((s, f))
}

// --- pages ------------------------------------------------------------------------------------

fn tags(b: &BeliefItem) -> String {
    let mut t = format!(
        "<span class=tag>{}</span><span class=tag>{}</span>",
        esc(&b.basis),
        esc(&b.standing)
    );
    if b.lifecycle != "current" {
        t.push_str(&format!("<span class=tag>{}</span>", esc(&b.lifecycle)));
    }
    if !b.servable() {
        t.push_str("<span class=\"tag warn\">needs your confirmation</span>");
    }
    t
}

fn belief_row(b: &BeliefItem) -> String {
    let scope: String = b
        .scope
        .iter()
        .map(|(k, v)| format!(" <span class=muted>{}: {}</span>", esc(k), esc(v)))
        .collect();
    format!(
        "<tr><td><a href=\"/ui/belief/{id}\">{text}</a>{scope}</td><td>{tags}</td><td class=muted>{from}</td></tr>",
        id = esc(&b.id),
        text = esc(&b.text),
        tags = tags(b),
        from = b.valid_from.date_naive(),
    )
}

fn belief_table(items: &[BeliefItem]) -> String {
    if items.is_empty() {
        return "<p class=empty>Nothing recorded yet.</p>".into();
    }
    format!(
        "<table><tr><th>Belief</th><th>Labels</th><th>Since</th></tr>{}</table>",
        items.iter().map(belief_row).collect::<String>()
    )
}

async fn home(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, s)) = signed_in(&state, &headers) else {
        return to_login();
    };
    let memory = &state.memory;
    let me = match memory.mentioned("I").await {
        Ok(m) => m.into_iter().find(|m| m.kind == orbit_memory::entity::SELF_TYPE),
        Err(e) => return internal(e),
    };
    let about_me = match &me {
        Some(m) => match memory.beliefs(&[m.entity_id], &[], When::Now).await {
            Ok(b) => b,
            Err(e) => return internal(e),
        },
        None => Vec::new(),
    };
    let (projects, reviews) = match (memory.projects().await, memory.reviews_waiting().await) {
        (Ok(p), Ok(r)) => (p, r),
        (Err(e), _) | (_, Err(e)) => return internal(e),
    };
    let (facts, guesses): (Vec<BeliefItem>, Vec<BeliefItem>) = about_me.into_iter().partition(BeliefItem::servable);
    let project_count = projects.len();
    let projects: String = if projects.is_empty() {
        "<p class=empty>No projects yet.</p>".into()
    } else {
        format!(
            "<ul class=project-list>{}</ul>",
            projects
                .iter()
                .map(|(id, name)| format!("<li><a href=\"/ui/about/{}\">{}</a></li>", id.simple(), esc(name)))
                .collect::<String>()
        )
    };
    layout(
        "Orbit",
        &s,
        &format!(
            "<header class=page-head><p class=eyebrow>Overview</p><h1>Your memory</h1>\
         <p class=lede>Revisit what you’ve learned, the decisions you’ve made, and the projects you’re working on.</p></header>\
         <section class=\"panel hero\">{}<h2>Explore your brain</h2>\
         <p>Follow the connections between the people, projects, and decisions Orbit remembers.</p>\
         <div class=actions><a class=button href=\"/ui/brain\">Open Brain <span aria-hidden=true>→</span></a>\
         <a class=hero-link href=\"/ui/clients\">Connect a client</a></div></section>\
         <div class=summary><a class=panel href=\"/ui/brain\"><b>{}</b> memories about you</a>\
         <div class=panel><b>{project_count}</b> projects</div><a class=panel href=\"/ui/review\"><b>{reviews}</b> waiting for your review</a></div>\
         <div class=columns><div><section class=panel><h2>About you</h2>{}</section>{}</div>\
         <section class=panel><h2>Projects</h2>{projects}</section></div>",
            page::ORBIT_ART,
            facts.len() + guesses.len(),
            belief_table(&facts),
            if guesses.is_empty() {
                String::new()
            } else {
                format!(
                    "<section class=panel><h2>Orbit's guesses about you</h2>\
                     <p class=muted>Review inferences before they become part of what Orbit shares as fact.</p>{}</section>",
                    belief_table(&guesses)
                )
            },
        ),
    )
}

#[derive(serde::Deserialize, Default)]
struct BrainQuery {
    #[serde(default)]
    focus: Option<String>,
    #[serde(default)]
    basis: Option<String>,
}

/// The most beliefs drawn at once; past this the drawing stops being readable.
const BRAIN_LIMIT: i64 = 400;

async fn brain_page(State(state): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<BrainQuery>) -> Response {
    let Some((_, s)) = signed_in(&state, &headers) else {
        return to_login();
    };
    let focus = q.focus.as_deref().and_then(|f| Uuid::parse_str(f).ok());
    let basis = q
        .basis
        .as_deref()
        .filter(|b| ["stated", "observed", "reported", "inferred", "assumed"].contains(b));
    let (graph, overview) = match (
        state.memory.brain(BRAIN_LIMIT, focus).await,
        state.memory.overview().await,
    ) {
        (Ok(g), Ok(o)) => (g, o),
        (Err(e), _) | (_, Err(e)) => return internal(e),
    };
    let mut graph = graph;
    if let Some(b) = basis {
        graph.edges.retain(|e| e.basis == b);
        let used: std::collections::HashSet<&str> = graph
            .edges
            .iter()
            .flat_map(|e| [e.from.as_str(), e.to.as_str()])
            .collect();
        let keep: Vec<_> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == "self" || used.contains(n.id.as_str()))
            .cloned()
            .collect();
        graph.nodes = keep;
    }
    let focus_name = focus.and_then(|f| {
        graph.nodes.iter().find(|n| n.entity == Some(f)).map(|n| {
            (
                f.simple().to_string(),
                if n.kind == "self" {
                    "You".to_string()
                } else {
                    n.label.clone()
                },
            )
        })
    });
    let points: String = brain::points(&overview)
        .into_iter()
        .map(|p| format!("<li>{p}</li>"))
        .collect();
    layout(
        "Brain · Orbit",
        &s,
        &format!(
            "{style}<header class=page-head><h1>Your brain</h1><p class=lede>Explore connections between the things Orbit remembers.</p></header>\
             <div class=stats>{stats}</div>\
             <div class=brain-wrap>{svg}{bar}</div>\
             <div class=panel><h2>Memory overview</h2><ul class=points>{points}</ul></div>{cards}",
            style = brain::STYLE,
            stats = brain::stats(&overview),
            svg = brain::svg(&graph, focus_name.as_ref().map(|(id, _)| id.as_str())),
            bar = brain::bar(
                basis,
                focus_name.as_ref().map(|(id, n)| (id.as_str(), n.as_str())),
                graph.edges.len(),
                graph.omitted
            ),
            cards = brain::cards(&overview),
        ),
    )
}

#[derive(serde::Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

async fn search(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(SearchQuery { q }): Query<SearchQuery>,
) -> Response {
    let Some((_, s)) = signed_in(&state, &headers) else {
        return to_login();
    };
    if q.trim().is_empty() {
        return Redirect::to("/ui").into_response();
    }
    let result = match state
        .recall
        .search(&SearchRequest {
            query: q.clone(),
            limit: 8,
            include_tool_activity: false,
            as_of: None,
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    let status = serde_json::to_value(result.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let gaps: String = result.gaps.iter().map(|g| format!("<li>{}</li>", esc(g))).collect();
    let hits: String = result
        .hits
        .iter()
        .map(|h| {
            format!(
                "<div class=quote><span class=muted>{} · {} · {}</span>\n{}</div>",
                esc(&h.author),
                h.at.date_naive(),
                esc(h.conversation.as_deref().unwrap_or("conversation")),
                esc(&h.text)
            )
        })
        .collect();
    layout(
        "Search · Orbit",
        &s,
        &format!(
            "<header class=page-head><p class=eyebrow>Search memory</p><h1>{}</h1><span class=tag>{}</span></header><section class=panel><h2>Beliefs</h2>{}{}{}</section><section class=panel><h2>Conversation</h2>{}</section>",
            esc(&q),
            esc(&status),
            belief_table(&result.beliefs),
            if result.path.is_empty() {
                String::new()
            } else {
                format!("<h2>On the way there</h2>{}", belief_table(&result.path))
            },
            if gaps.is_empty() {
                String::new()
            } else {
                format!("<ul class=muted>{gaps}</ul>")
            },
            if hits.is_empty() {
                "<p class=empty>No turns matched.</p>".into()
            } else {
                hits
            }
        ),
    )
}

#[derive(serde::Deserialize, Default)]
struct Notice {
    #[serde(default)]
    done: Option<String>,
}

async fn about(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(notice): Query<Notice>,
) -> Response {
    let Some((_, s)) = signed_in(&state, &headers) else {
        return to_login();
    };
    let Ok(entity) = Uuid::parse_str(&id) else {
        return failure(StatusCode::NOT_FOUND, "There is no such thing in your memory.");
    };
    let beliefs = match state.memory.beliefs(&[entity], &[], When::Now).await {
        Ok(b) => b,
        Err(e) => return internal(e),
    };
    let name = match beliefs.first() {
        Some(b) => b.subject.clone(),
        None => match state.memory.projects().await {
            Ok(p) => p
                .into_iter()
                .find(|(p, _)| *p == entity)
                .map(|(_, n)| n)
                .unwrap_or_else(|| "Unknown".into()),
            Err(e) => return internal(e),
        },
    };
    let notice = notice
        .done
        .map(|d| format!("<p class=ok>{}</p>", esc(&d)))
        .unwrap_or_default();
    layout(
        &format!("{name} · Orbit"),
        &s,
        &format!(
            "<header class=page-head><h1>{}</h1></header>{notice}<section class=panel>{}</section>",
            esc(&name),
            belief_table(&beliefs)
        ),
    )
}

async fn belief(State(state): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some((_, s)) = signed_in(&state, &headers) else {
        return to_login();
    };
    let detail = match state.memory.belief_detail(&id).await {
        Ok(Some(d)) => d,
        Ok(None) => {
            return failure(
                StatusCode::NOT_FOUND,
                "That belief is not believed any more; it may have been corrected. Start from its subject.",
            );
        }
        Err(e) => return internal(e),
    };
    let b = &detail.belief;
    let scope = if b.scope.is_empty() {
        "everywhere".to_string()
    } else {
        b.scope
            .iter()
            .map(|(k, v)| format!("{}: {}", esc(k), esc(v)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let facts = format!(
        "<table><tr><th>About</th><td><a href=\"/ui/about/{subject}\">{name}</a></td></tr>\
         <tr><th>Value</th><td><code>{value}</code></td></tr><tr><th>Labels</th><td>{tags}</td></tr>\
         <tr><th>Applies</th><td>{scope}</td></tr><tr><th>Valid</th><td>{from} – {to}</td></tr>\
         <tr><th>Channel</th><td>{integrity}, confidence {conf:.2}</td></tr><tr><th>Kind</th><td>{kind}</td></tr></table>",
        subject = b.subject_id.simple(),
        name = esc(&b.subject),
        value = esc(&b.value),
        tags = tags(b),
        from = b.valid_from.date_naive(),
        to = b.valid_to.map_or("now".to_string(), |t| t.date_naive().to_string()),
        integrity = esc(&b.integrity),
        conf = b.confidence,
        kind = esc(&b.kind),
    );
    let reviews: String = detail
        .open_reviews
        .iter()
        .map(|r| {
            format!(
                "<li><span class=tag>{}</span> {}</li>",
                esc(&r.reason.replace('_', " ")),
                esc(&r.claim_text)
            )
        })
        .collect();
    let claims: String = detail
        .claims
        .iter()
        .map(|c| {
            let quotes: String = c
                .quotes
                .iter()
                .map(|q| {
                    format!(
                        "<div class=quote><span class=muted>{} · {} · {} · {}</span>\n…{}<mark>{}</mark>{}…</div>",
                        esc(&q.author),
                        q.at.date_naive(),
                        esc(q.via.as_deref().unwrap_or("unknown client")),
                        esc(q.conversation.as_deref().unwrap_or("conversation")),
                        esc(&q.before),
                        esc(&q.quote),
                        esc(&q.after)
                    )
                })
                .collect();
            let derived = if c.supports > 0 {
                format!(
                    " <span class=muted>(inferred by Orbit from {} of your statements)</span>",
                    c.supports
                )
            } else {
                String::new()
            };
            format!(
                "<li><p>{}{derived}<br><span class=tag>{}</span><span class=tag>{}</span><span class=tag>{}</span>\
                 <span class=tag>{}</span><span class=tag>{}</span>{}<span class=muted>{}</span></p>{quotes}</li>",
                esc(&c.text),
                esc(&c.role),
                esc(&c.speaker),
                esc(&c.act),
                esc(&c.integrity),
                esc(&c.explicitness),
                if c.retracted {
                    "<span class=\"tag warn\">retracted</span>"
                } else {
                    ""
                },
                c.at.date_naive(),
            )
        })
        .collect();
    let history: Vec<BeliefItem> = detail.history.iter().filter(|h| h.id != b.id).cloned().collect();
    let csrf = esc(&s.csrf);
    let forms = format!(
        "<h2>Your word</h2><p class=muted>What you write here is stored as your own words, and outranks what any AI \
         relayed.</p>\
         <fieldset><legend>Confirm</legend><form method=post><input type=hidden name=csrf value=\"{csrf}\">\
         <input type=hidden name=action value=confirm><label>In your words<br>\
         <input type=text name=words value=\"Yes, that is right.\"></label><p><button>Confirm</button></p></form></fieldset>\
         <fieldset><legend>Correct</legend><form method=post><input type=hidden name=csrf value=\"{csrf}\">\
         <input type=hidden name=action value=correct><label>The right value<br><input type=text name=replacement required>\
         </label><label>In your words (optional; it must contain the value)<br><input type=text name=words></label>\
         <p><button>Correct</button></p></form></fieldset>\
         <fieldset><legend>Retract</legend><form method=post><input type=hidden name=csrf value=\"{csrf}\">\
         <input type=hidden name=action value=retract><label>Why, in your words<br>\
         <input type=text name=words value=\"That is not right.\" required></label><p><button>Retract</button></p></form>\
         </fieldset>"
    );
    layout(
        &format!("{} · Orbit", b.text),
        &s,
        &format!(
            "<header class=page-head><p class=eyebrow>Belief details</p><h1>{}</h1></header><section class=panel>{facts}{}<h2>Why Orbit believes it</h2><ol>{claims}</ol></section><section class=panel><h2>History</h2>{}</section><section class=panel>{forms}</section>",
            esc(&b.text),
            if reviews.is_empty() {
                String::new()
            } else {
                format!("<h2>Waiting for you</h2><ul>{reviews}</ul>")
            },
            if history.is_empty() {
                "<p class=muted>No other versions.</p>".into()
            } else {
                belief_table(&history)
            },
        ),
    )
}

async fn act(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let (_, f) = match checked(&state, &headers, &body) {
        Ok(ok) => ok,
        Err(page) => return *page,
    };
    let Some(_permit) = state.writes.enter().await else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, crate::writes::PAUSED_MESSAGE);
    };
    let detail = match state.memory.belief_detail(&id).await {
        Ok(Some(d)) => d,
        Ok(None) => return failure(StatusCode::NOT_FOUND, "That belief is not believed any more."),
        Err(e) => return internal(e),
    };
    let get = |k: &str| f.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let (action, replacement, words) = match f.get("action").map(String::as_str) {
        Some("confirm") => (
            CorrectAction::Confirm,
            None,
            get("words").unwrap_or_else(|| "Yes, that is right.".into()),
        ),
        Some("retract") => (
            CorrectAction::Retract,
            None,
            get("words").unwrap_or_else(|| "That is not right.".into()),
        ),
        Some("correct") => {
            let Some(value) = get("replacement") else {
                return failure(StatusCode::BAD_REQUEST, "Give the right value.");
            };
            let words = get("words").unwrap_or_else(|| format!("The right value is {value}."));
            if !words.contains(&value) {
                return failure(StatusCode::BAD_REQUEST, "Your words must contain the right value.");
            }
            (CorrectAction::Correct, Some(value), words)
        }
        _ => return failure(StatusCode::BAD_REQUEST, "Unknown action."),
    };
    let result = state
        .memory
        .correct_as_owner(&CorrectRequest {
            memory_id: id,
            action,
            replacement,
            user_quote: words,
            client: Some("orbit-ui".into()),
        })
        .await;
    match result {
        Ok(r) if r.status == "applied" => Redirect::to(&format!(
            "/ui/about/{}?done={}",
            detail.belief.subject_id.simple(),
            query(&format!("Done: {}", r.note))
        ))
        .into_response(),
        Ok(r) => failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("Nothing changed: {}", r.claim.reason.unwrap_or(r.note)),
        ),
        Err(orbit_memory::MemoryError::Invalid(m)) => failure(StatusCode::BAD_REQUEST, &m),
        Err(e) => internal(e),
    }
}

async fn review(State(state): State<Arc<AppState>>, headers: HeaderMap, Query(notice): Query<Notice>) -> Response {
    let Some((_, s)) = signed_in(&state, &headers) else {
        return to_login();
    };
    let items = match state.memory.reviews(200).await {
        Ok(i) => i,
        Err(e) => return internal(e),
    };
    let csrf = esc(&s.csrf);
    let rows: String = items
        .iter()
        .map(|r| {
            let what = match r.reason.as_str() {
                "inference" => "Orbit inferred this from your repeated choices. Is it right?",
                "dispute" => "Two sources disagree and neither outranks the other.",
                "weak_correction" => "An AI client relayed a correction to something you said yourself.",
                _ => "",
            };
            let open = r
                .belief_id
                .as_ref()
                .map(|b| format!("<a href=\"/ui/belief/{}\">Open</a>", esc(b)))
                .unwrap_or_else(|| "<span class=muted>no longer believed</span>".into());
            format!(
                "<tr><td><span class=tag>{}</span><br><span class=muted>{}</span></td><td>{}<br><span class=muted>{what}</span></td>\
                 <td>{open}<form method=post action=\"/ui/review/{}\" style=\"margin:.3rem 0 0\">\
                 <input type=hidden name=csrf value=\"{csrf}\"><button>Dismiss</button></form></td></tr>",
                esc(&r.reason.replace('_', " ")),
                r.created_at.date_naive(),
                esc(&r.claim_text),
                r.id.simple(),
            )
        })
        .collect();
    let notice = notice
        .done
        .map(|d| format!("<p class=ok>{}</p>", esc(&d)))
        .unwrap_or_default();
    layout(
        "Review · Orbit",
        &s,
        &format!(
            "<header class=page-head><h1>Waiting for your review</h1><p class=lede>Check inferences, disagreements, and corrections.</p></header>\
             {notice}<section class=panel>{}</section>",
            if rows.is_empty() {
                "<p class=empty>Nothing waiting.</p>".to_string()
            } else {
                format!("<table><tr><th>Why</th><th>What</th><th></th></tr>{rows}</table>")
            }
        ),
    )
}

async fn dismiss(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    if let Err(page) = checked(&state, &headers, &body) {
        return *page;
    }
    let Some(_permit) = state.writes.enter().await else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, crate::writes::PAUSED_MESSAGE);
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return failure(StatusCode::NOT_FOUND, "No such review item.");
    };
    match state.memory.resolve_review(id, "dismissed by the owner").await {
        Ok(_) => Redirect::to("/ui/review?done=Dismissed.").into_response(),
        Err(e) => internal(e),
    }
}
