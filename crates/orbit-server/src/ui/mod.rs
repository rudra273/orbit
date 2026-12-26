//! Orbit's own UI for the owner ([17 Phase 1](../../../docs/validation/17-roadmap-risks.md)):
//! browse a belief down to its claims and the exact words behind them, correct or confirm it,
//! and work the review queue.
//!
//! Server-rendered HTML with a nonce-bound streaming script on Chat and Auth/Security, and the
//! security headers of [`page`]. The owner signs in through [`security`]. What the owner does
//! here is their own word: corrections and confirmations are `user_direct` evidence
//! ([`orbit_memory::Memory::correct_as_owner`]), so a confirmed inference becomes `stated`.

pub mod activity;
pub mod agents;
mod assets;
mod backups;
pub mod brain;
mod chat;
pub mod clients;
pub(crate) mod components;
mod embeddings;
pub(crate) mod icons;
pub mod live;
pub mod mac;
pub(crate) mod mac_pair;
mod pad;
pub mod page;
pub mod security;
pub mod session;

use crate::AppState;
use axum::{
    Router,
    extract::{Path, Query, RawForm, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use components::{belief_list, belief_tags, memory_subnav};
use orbit_auth::token::constant_time_eq;
use orbit_memory::{BeliefItem, CorrectAction, CorrectRequest, When};
use orbit_recall::{ExactRequest, SearchRequest};
use page::{esc, html, html_class, query};
use session::Session;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .merge(assets::router())
        .merge(agents::router())
        .merge(security::router())
        .merge(mac::router())
        .merge(activity::router())
        .merge(pad::router())
        .merge(live::router())
        .merge(chat::router())
        .merge(clients::router())
        .merge(backups::router())
        .merge(embeddings::router())
        .route("/", get(|| async { Redirect::to("/ui") }))
        .route("/ui", get(home))
        .route("/ui/brain", get(brain_page))
        .route(
            "/ui/login",
            get(security::login_page)
                .post(security::login)
                .layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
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
pub(crate) async fn signed_in(state: &AppState, headers: &HeaderMap) -> Option<(String, Session)> {
    let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
    let value = session::from_header(cookie)?;
    state
        .ui
        .get(value, &state.owner_key)
        .await
        .map(|s| (value.to_string(), s))
}

fn to_login() -> Response {
    Redirect::to("/ui/login").into_response()
}

/// Contextual shell metadata computed for the signed-in workspace chrome.
pub(super) struct ShellMeta {
    pub reviews: i64,
    pub approvals: usize,
    pub agents_running: bool,
    pub agents_approvals: usize,
    pub https: bool,
    pub body_class: &'static str,
    pub mobile_title: String,
    pub mobile_action: String,
}

impl ShellMeta {
    pub(super) async fn load(state: &AppState, title: &str) -> Self {
        let reviews = state.memory.reviews_waiting().await.unwrap_or(0);
        Self::with_reviews(state, title, reviews)
    }

    pub(super) fn with_reviews(state: &AppState, title: &str, reviews: i64) -> Self {
        let approvals = state.mac.pending_count();
        let (agents_running, agents_approvals) = state.agents.nav_status();
        let mobile_title = title.split(" · ").next().unwrap_or(title).to_string();
        let mobile_action = if title == "My Mac" {
            format!(
                "<a class=icon-btn href=\"/ui/mac\" aria-label=\"Refresh My Mac\">{}</a>",
                icons::REFRESH
            )
        } else if title == "Chat" {
            format!(
                "<a class=icon-btn href=\"/ui/chat\" aria-label=\"New chat\">{}</a>",
                icons::PLUS
            )
        } else if title == "Agents" {
            format!(
                "<a class=icon-btn href=\"/ui/agents?new\" aria-label=\"New task\">{}</a>",
                icons::PLUS
            )
        } else {
            format!(
                "<button type=button class=icon-btn popovertarget=mobile-search-sheet aria-label=\"Search memory\">{}</button>",
                icons::SEARCH
            )
        };
        Self {
            reviews,
            approvals,
            agents_running,
            agents_approvals,
            https: state.has_https(),
            body_class: if title == "Chat" {
                "is-chat"
            } else if title == "Agents" {
                "is-agents"
            } else if title.starts_with("Brain") {
                "is-wide"
            } else {
                ""
            },
            mobile_title,
            mobile_action,
        }
    }
}

/// A page inside the signed-in shell (async wrapper fetching live review/approval indicators).
pub(super) async fn render_layout(state: &AppState, title: &str, s: &Session, body: &str) -> Response {
    let meta = ShellMeta::load(state, title).await;
    workspace_with(StatusCode::OK, title, s, &meta, body)
}

/// A page inside the signed-in shell with explicit HTTP status and live indicators.
pub(super) async fn render_workspace(
    state: &AppState,
    status: StatusCode,
    title: &str,
    s: &Session,
    body: &str,
) -> Response {
    let meta = ShellMeta::load(state, title).await;
    workspace_with(status, title, s, &meta, body)
}

/// Renders the signed-in desktop rail + mobile bottom tab bar + native popover sheets.
pub(super) fn workspace_with(status: StatusCode, title: &str, s: &Session, meta: &ShellMeta, body: &str) -> Response {
    let is_home = title == "Orbit";
    let is_agents = title == "Agents";
    let is_chat = title == "Chat";
    let is_mac = title == "My Mac";
    let is_brain = title.starts_with("Brain");
    let is_review = title.starts_with("Review");
    let is_search = title.starts_with("Search");
    let is_memory_section = is_brain
        || is_review
        || is_search
        || (!is_home
            && !is_agents
            && !is_chat
            && !is_mac
            && !matches!(title, "Activity" | "Prompt Pad")
            && !title.starts_with("Connected clients")
            && !title.starts_with("Backups")
            && !title.starts_with("Embeddings")
            && title != "Projects"
            && title != "Security");
    let is_clients = title.starts_with("Connected clients");
    let is_projects = title == "Projects";
    let is_security = title == "Security";
    let is_embeddings = title.starts_with("Embeddings");
    let is_backups = title.starts_with("Backups");
    let is_more_active = matches!(title, "Activity" | "Prompt Pad")
        || is_projects
        || is_home
        || is_review
        || is_search
        || is_clients
        || is_security
        || is_embeddings
        || is_backups;

    let review_badge = if meta.reviews > 0 {
        format!("<span class=\"nav-badge urgent\">{}</span>", meta.reviews)
    } else {
        String::new()
    };
    let agents_dot = if meta.agents_approvals > 0 {
        "<span class=nav-dot title=\"Approval waiting\" aria-label=\"Approval waiting\"></span>"
    } else if meta.agents_running {
        "<span class=\"nav-dot live\" title=\"Task running\" aria-label=\"Task running\"></span>"
    } else {
        ""
    };
    let mobile_agents_dot = if meta.agents_approvals > 0 {
        "<span class=tab-dot aria-hidden=true></span>"
    } else if meta.agents_running {
        "<span class=\"tab-dot live\" aria-hidden=true></span>"
    } else {
        ""
    };
    let mac_dot = if meta.approvals > 0 {
        "<span class=nav-dot title=\"Approval waiting\" aria-label=\"Approval waiting\"></span>"
    } else {
        ""
    };
    let mobile_mac_dot = if meta.approvals > 0 {
        "<span class=tab-dot aria-hidden=true></span>"
    } else {
        ""
    };
    let mobile_more_badge = if meta.reviews > 0 {
        format!("<span class=tab-count>{}</span>", meta.reviews.min(99))
    } else {
        String::new()
    };

    let nav_link = |href: &str, icon: &str, label: &str, active: bool, trailing: &str| {
        format!(
            "<a class=rail-link href=\"{href}\"{}>{icon}<span>{label}</span>{trailing}</a>",
            if active { " aria-current=page" } else { "" },
        )
    };

    let workspace_links = [
        nav_link("/ui", icons::HOME, "Home", is_home, ""),
        nav_link("/ui/chat", icons::CHAT, "Chat", is_chat, ""),
        nav_link("/ui/agents", icons::AGENTS, "Agents", is_agents, agents_dot),
        nav_link("/ui/pad", icons::CHAT, "Prompt Pad", title == "Prompt Pad", ""),
        nav_link("/ui/activity", icons::MAC, "Activity", title == "Activity", ""),
        nav_link("/ui/brain", icons::BRAIN, "Brain", is_brain, ""),
        nav_link("/ui/review", icons::REVIEW, "Review", is_review, &review_badge),
        nav_link("/ui/live", icons::MAC, "Orbit Live", false, ""),
        nav_link("/ui/mac", icons::MAC, "My Mac", is_mac, mac_dot),
    ]
    .concat();

    let system_links = [
        nav_link("/ui/settings/projects", icons::FOLDER, "Projects", is_projects, ""),
        nav_link("/ui/clients", icons::CLIENTS, "Clients", is_clients, ""),
        nav_link("/ui/settings/security", icons::SECURITY, "Security", is_security, ""),
        nav_link(
            "/ui/settings/embeddings",
            icons::EMBEDDINGS,
            "Embeddings",
            is_embeddings,
            "",
        ),
        nav_link("/ui/backups", icons::BACKUPS, "Backups", is_backups, ""),
    ]
    .concat();

    let sheet_link = |href: &str, icon: &str, label: &str, active: bool, trailing: &str| {
        format!(
            "<a class=sheet-item href=\"{href}\"{}>{icon}<span>{label}</span>{trailing}</a>",
            if active { " aria-current=page" } else { "" },
        )
    };

    let more_items = [
        sheet_link("/ui/pad", icons::CHAT, "Prompt Pad", title == "Prompt Pad", ""),
        sheet_link("/ui/activity", icons::MAC, "Activity", title == "Activity", ""),
        sheet_link("/ui/live", icons::MAC, "Orbit Live", false, ""),
        sheet_link("/ui", icons::HOME, "Home", is_home, ""),
        "<div class=sheet-section>Memory</div>".to_string(),
        sheet_link("/ui/review", icons::REVIEW, "Review queue", is_review, &review_badge),
        sheet_link("/ui/search", icons::SEARCH, "Search memory", is_search, ""),
        "<div class=sheet-divider></div><div class=sheet-section>System</div>".to_string(),
        sheet_link("/ui/settings/projects", icons::FOLDER, "Projects", is_projects, ""),
        sheet_link("/ui/clients", icons::CLIENTS, "Connected clients", is_clients, ""),
        sheet_link("/ui/settings/security", icons::SECURITY, "Security", is_security, ""),
        sheet_link(
            "/ui/settings/embeddings",
            icons::EMBEDDINGS,
            "Embeddings",
            is_embeddings,
            "",
        ),
        sheet_link("/ui/backups", icons::BACKUPS, "Backups", is_backups, ""),
    ]
    .concat();

    let csrf = esc(&s.csrf);
    let conn_label = if meta.https {
        "Tailscale HTTPS"
    } else {
        "Local workspace"
    };
    let tab_cur = |active: bool| if active { " aria-current=page" } else { "" };

    html_class(
        status,
        title,
        meta.body_class,
        &format!(
            "<div class=shell>\
             <aside class=rail>\
               <div class=rail-head>{brand}</div>\
               <form class=rail-search method=get action=\"/ui/search\">\
                 {search_ico}<input type=search name=q placeholder=\"Search memory…\" aria-label=\"Search memory\">\
               </form>\
               <nav class=rail-nav aria-label=\"Workspace\">\
                 <div class=nav-group><div class=nav-group-label>Workspace</div>{workspace_links}</div>\
                 <div class=nav-group><div class=nav-group-label>System</div>{system_links}</div>\
               </nav>\
               <footer class=rail-footer>\
                 <div class=rail-meta><span class=rail-meta-dot aria-hidden=true></span><span>{conn_label}</span></div>\
                 <form method=post action=\"/ui/logout\"><input type=hidden name=csrf value=\"{csrf}\">\
                 <button class=rail-signout>{logout_ico}<span>Sign out</span></button></form>\
               </footer>\
             </aside>\
             <div class=workspace>\
               <header class=mobile-top>\
                 <div class=mobile-top-left>\
                   <a class=brand href=\"/ui\" aria-label=\"Orbit Home\"><span class=brand-mark aria-hidden=true>{brand_svg}</span></a>\
                   <span class=mobile-top-title>{mobile_title}</span>\
                 </div>\
                 <div class=mobile-top-actions>{mobile_action}</div>\
               </header>\
               <main class=content id=main>{body}</main>\
             </div>\
             <nav class=mobile-tabs aria-label=\"Primary navigation\">\
               <a class=tab-item href=\"/ui/chat\"{chat_cur}>{chat_ico}<span>Chat</span></a>\
               <a class=tab-item href=\"/ui/agents\"{agents_cur}>{agents_ico}{mobile_agents_dot}<span>Agents</span></a>\
               <a class=tab-item href=\"/ui/brain\"{brain_cur}>{brain_ico}<span>Brain</span></a>\
               <a class=tab-item href=\"/ui/mac\"{mac_cur}>{mac_ico}{mobile_mac_dot}<span>Mac</span></a>\
               <button type=button class=tab-item popovertarget=more-sheet{more_cur}>{more_ico}{mobile_more_badge}<span>More</span></button>\
             </nav>\
             <div id=more-sheet popover class=\"sheet sheet-bottom\">\
               <div class=sheet-panel>\
                 <div class=sheet-handle aria-hidden=true></div>\
                 <div class=sheet-head><strong>Orbit</strong><button type=button class=sheet-close popovertarget=more-sheet popovertargetaction=hide aria-label=\"Close menu\">{close_ico}</button></div>\
                 <nav class=sheet-list aria-label=\"More sections\">{more_items}</nav>\
                 <div class=sheet-divider></div>\
                 <form method=post action=\"/ui/logout\"><input type=hidden name=csrf value=\"{csrf}\">\
                 <button class=sheet-signout>{logout_ico}<span>Sign out</span></button></form>\
               </div>\
             </div>\
             <div id=mobile-search-sheet popover class=\"sheet sheet-bottom\">\
               <div class=sheet-panel>\
                 <div class=sheet-handle aria-hidden=true></div>\
                 <div class=sheet-head><strong>Search memory</strong><button type=button class=sheet-close popovertarget=mobile-search-sheet popovertargetaction=hide aria-label=\"Close search\">{close_ico}</button></div>\
                 <form class=form-stack method=get action=\"/ui/search\">\
                   <input type=search name=q placeholder=\"Beliefs, decisions, projects, or exact commands…\" aria-label=\"Search memory\" autofocus>\
                   <div class=actions><button class=btn-block>Search</button></div>\
                 </form>\
               </div>\
             </div>\
             </div>",
            brand = page::BRAND,
            brand_svg = icons::BRAND_SVG,
            search_ico = icons::SEARCH,
            logout_ico = icons::LOGOUT,
            chat_ico = icons::CHAT,
            agents_ico = icons::AGENTS,
            brain_ico = icons::BRAIN,
            mac_ico = icons::MAC,
            more_ico = icons::MORE,
            close_ico = icons::CLOSE,
            mobile_title = esc(&meta.mobile_title),
            mobile_action = meta.mobile_action,
            chat_cur = tab_cur(is_chat),
            agents_cur = tab_cur(is_agents),
            brain_cur = tab_cur(is_memory_section),
            mac_cur = tab_cur(is_mac),
            more_cur = tab_cur(is_more_active),
        ),
    )
}

fn failure(status: StatusCode, message: &str) -> Response {
    html(
        status,
        "Orbit",
        &format!(
            "<main class=standalone><div class=standalone-head>{}</div>\
             <div class=panel><h1>Request could not be completed</h1>\
             <div class=\"callout danger\"><span>{}</span></div>\
             <div class=actions><a class=button href=\"/ui\">Back to Orbit</a></div></div></main>",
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

async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    if let Some((_, s)) = signed_in(&state, &headers).await {
        if !s.csrf_ok(form(&body).get("csrf").map(String::as_str).unwrap_or_default()) {
            return failure(
                StatusCode::FORBIDDEN,
                "This form has expired; reload the page and try again.",
            );
        }
        if let Err(e) = state.ui.end(s.id).await {
            return internal(e);
        }
    }
    with_cookie(to_login(), "", &state, 0)
}

pub(crate) fn with_cookie(mut response: Response, value: &str, state: &AppState, age: i32) -> Response {
    let secure = state.has_https();
    if let Ok(v) = HeaderValue::from_str(&session::set_cookie(value, secure, age)) {
        response.headers_mut().insert(header::SET_COOKIE, v);
    }
    response
}

/// The posted form, once the session and its CSRF token check out.
async fn checked(state: &AppState, headers: &HeaderMap, body: &[u8]) -> Result<(Session, Form), Box<Response>> {
    let Some((_, s)) = signed_in(state, headers).await else {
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

async fn home(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, s)) = signed_in(&state, &headers).await else {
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
    let total_about = facts.len() + guesses.len();
    let project_count = projects.len();
    let approvals = state.mac.pending_count();

    let mut attention = String::new();
    if approvals > 0 {
        attention.push_str(&format!(
            "<a class=attention-item href=\"/ui/mac\"><span class=attention-item-left>{}<span>{} Codex approval{} waiting on My Mac</span></span><span class=attention-cta>Review now</span></a>",
            icons::ALERT,
            approvals,
            if approvals == 1 { "" } else { "s" },
        ));
    }
    if reviews > 0 {
        attention.push_str(&format!(
            "<a class=attention-item href=\"/ui/review\"><span class=attention-item-left>{}<span>{reviews} memory item{} waiting for your confirmation</span></span><span class=attention-cta>Review queue</span></a>",
            icons::REVIEW,
            if reviews == 1 { "" } else { "s" },
        ));
    }
    let attention_block = if attention.is_empty() {
        String::new()
    } else {
        format!("<div class=attention-list>{attention}</div>")
    };

    let projects_html = if projects.is_empty() {
        "<p class=empty>No projects yet. Bind a repository with <code>orbit project bind</code> or import sessions.</p>"
            .to_string()
    } else {
        let cards: String = projects
            .iter()
            .map(|(id, name)| {
                format!(
                    "<a class=project-card href=\"/ui/about/{}\"><span class=project-card-main>{}<span>{}</span></span>{}</a>",
                    id.simple(),
                    icons::FOLDER,
                    esc(name),
                    icons::ARROW_RIGHT,
                )
            })
            .collect();
        format!("<div class=project-grid>{cards}</div>")
    };

    let guesses_section = if guesses.is_empty() {
        String::new()
    } else {
        format!(
            "<section class=\"panel panel-warn\"><div class=panel-head><div><h2>Orbit's guesses about you</h2>\
             <p class=panel-sub>Review inferences before Orbit shares them as fact.</p></div>\
             <a class=\"button secondary btn-sm\" href=\"/ui/review\">Review all</a></div>{}</section>",
            belief_list(&guesses, "No unconfirmed guesses.")
        )
    };

    let meta = ShellMeta::with_reviews(&state, "Orbit", reviews);
    workspace_with(
        StatusCode::OK,
        "Orbit",
        &s,
        &meta,
        &format!(
            "<header class=page-head><div class=page-head-main><p class=eyebrow>Home</p><h1>Your memory</h1>\
             <p class=lede>Revisit what you’ve learned, decisions you’ve made, and active projects.</p></div>\
             <div class=actions><a class=button href=\"/ui/chat\">{}<span>Ask Orbit</span></a>\
             <a class=\"button secondary\" href=\"/ui/brain\">{}<span>Open Brain</span></a></div></header>\
             {attention_block}\
             <section class=\"panel home-search-card\">\
               <form class=home-search-form method=get action=\"/ui/search\">\
                 <input type=search name=q placeholder=\"Search beliefs, decisions, projects, or exact commands…\" aria-label=\"Search memory\">\
                 <button>Search</button>\
               </form>\
               <div class=home-quick-links>\
                 <a class=quick-pill href=\"/ui/clients\">{}<span>Connect a client</span></a>\
                 <a class=quick-pill href=\"/ui/mac\">{}<span>My Mac</span></a>\
                 <a class=quick-pill href=\"/ui/search?mode=exact\">{}<span>Exact literal lookup</span></a>\
               </div>\
             </section>\
             <div class=summary>\
               <a class=kpi-card href=\"/ui/brain\"><b>{total_about}</b><span class=kpi-card-label>memories about you</span></a>\
               <div class=kpi-card><b>{project_count}</b><span class=kpi-card-label>projects</span></div>\
               <a class=kpi-card href=\"/ui/review\"><b>{reviews}</b> waiting for your review</a>\
             </div>\
             <div class=columns>\
               <div>\
                 <section class=panel><div class=panel-head><h2>About you</h2><span class=pill>{}</span></div>{}</section>\
                 {guesses_section}\
               </div>\
               <section class=panel><div class=panel-head><h2>Projects</h2><span class=pill>{project_count}</span></div>{projects_html}</section>\
             </div>",
            icons::CHAT,
            icons::BRAIN,
            icons::CLIENTS,
            icons::MAC,
            icons::SEARCH,
            facts.len(),
            belief_list(&facts, "Nothing recorded yet."),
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
    let Some((_, s)) = signed_in(&state, &headers).await else {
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
    let meta = ShellMeta::with_reviews(&state, "Brain · Orbit", overview.open_reviews);
    workspace_with(
        StatusCode::OK,
        "Brain · Orbit",
        &s,
        &meta,
        &format!(
            "{subnav}<header class=page-head><div class=page-head-main><p class=eyebrow>Memory</p><h1>Your brain</h1>\
             <p class=lede>Explore connections between people, projects, and decisions Orbit remembers.</p></div></header>\
             <div class=stats>{stats}</div>\
             <section class=brain-card>{toolbar}{hubs}<div class=brain-viewport>{svg}</div>{note}</section>\
             <section class=panel><h2>Memory overview</h2><ul class=points>{points}</ul></section>{cards}",
            subnav = memory_subnav("brain", overview.open_reviews),
            stats = brain::stats(&overview),
            toolbar = brain::toolbar(basis, focus_name.as_ref().map(|(id, n)| (id.as_str(), n.as_str())),),
            hubs = brain::focus_pills(&overview, focus_name.as_ref().map(|(id, _)| id.as_str()), basis,),
            svg = brain::svg(&graph, focus_name.as_ref().map(|(id, _)| id.as_str())),
            note = brain::note(graph.edges.len(), graph.omitted),
            cards = brain::cards(&overview),
        ),
    )
}

#[derive(serde::Deserialize, Default)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    mode: String,
}

async fn search(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(SearchQuery { q, mode }): Query<SearchQuery>,
) -> Response {
    let Some((_, s)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let reviews = state.memory.reviews_waiting().await.unwrap_or(0);
    let exact_mode = mode == "exact";
    let trimmed = q.trim();
    let search_bar = format!(
        "<section class=\"panel search-bar-card\">\
         <form class=search-bar-form method=get action=\"/ui/search\">\
           <input type=hidden name=mode value=\"{}\">\
           <input type=search name=q value=\"{}\" placeholder=\"{}\" aria-label=\"Search memory\" autofocus>\
           <button>Search</button>\
         </form>\
         <div class=home-quick-links>\
           <a class=\"chip{}\" href=\"/ui/search?q={}\">Recall (beliefs &amp; context)</a>\
           <a class=\"chip{}\" href=\"/ui/search?mode=exact&amp;q={}\">Exact literal (commands, paths, URLs)</a>\
         </div>\
         </section>",
        if exact_mode { "exact" } else { "recall" },
        esc(trimmed),
        if exact_mode {
            "Command, file path, URL, version, or description…"
        } else {
            "Ask a question or search beliefs and past conversations…"
        },
        if !exact_mode { " on" } else { "" },
        query(trimmed),
        if exact_mode { " on" } else { "" },
        query(trimmed),
    );

    if trimmed.is_empty() {
        let meta = ShellMeta::with_reviews(&state, "Search · Orbit", reviews);
        return workspace_with(
            StatusCode::OK,
            "Search · Orbit",
            &s,
            &meta,
            &format!(
                "{}<header class=page-head><div class=page-head-main><p class=eyebrow>Memory</p><h1>Search memory</h1>\
                 <p class=lede>Query stored beliefs, raw conversation history, or byte-exact commands and paths.</p></div></header>\
                 {search_bar}\
                 <section class=panel><p class=empty>Enter a question, project name, or exact literal to search your brain.</p></section>",
                memory_subnav("search", reviews),
            ),
        );
    }

    if exact_mode {
        let result = match state
            .recall
            .exact(&ExactRequest {
                what: trimmed.to_string(),
                kind: None,
                role: None,
                limit: 10,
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
        let matches_html = if result.matches.is_empty() {
            "<p class=empty>No exact literals matched that query.</p>".to_string()
        } else {
            let cards: String = result
                .matches
                .iter()
                .map(|m| {
                    format!(
                        "<li class=claim-card>\
                         <div class=belief-meta><span class=\"tag b-observed\">{}</span><span class=tag>{}</span>\
                         <span class=muted>{} · {}</span></div>\
                         <pre><code>{}</code></pre>\
                         <div class=quote>…{}<mark>{}</mark>{}…</div>\
                         </li>",
                        esc(&m.kind),
                        esc(&m.role),
                        m.at.date_naive(),
                        esc(m.via.as_deref().unwrap_or("unknown client")),
                        esc(&m.exact),
                        esc(&m.context_before),
                        esc(&m.exact),
                        esc(&m.context_after),
                    )
                })
                .collect();
            format!("<ul class=claim-list>{cards}</ul>")
        };
        let meta = ShellMeta::with_reviews(&state, "Search · Orbit", reviews);
        return workspace_with(
            StatusCode::OK,
            "Search · Orbit",
            &s,
            &meta,
            &format!(
                "{}<header class=page-head><div class=page-head-main><p class=eyebrow>Exact literal lookup</p><h1>{}</h1></div>\
                 <span class=tag>{}</span></header>{search_bar}\
                 <section class=panel><div class=panel-head><h2>Byte-exact matches</h2><span class=pill>{}</span></div>{matches_html}</section>",
                memory_subnav("search", reviews),
                esc(trimmed),
                esc(&status),
                result.matches.len(),
            ),
        );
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
    let status_cls = match status.as_str() {
        "grounded" => "tag ok",
        "partial" => "tag warn",
        "conflicting" => "tag danger",
        _ => "tag",
    };
    let gaps: String = result.gaps.iter().map(|g| format!("<li>{}</li>", esc(g))).collect();
    let hits: String = result
        .hits
        .iter()
        .map(|h| {
            format!(
                "<div class=quote><span class=quote-meta>{} · {} · {}</span>{}</div>",
                esc(&h.author),
                h.at.date_naive(),
                esc(h.conversation.as_deref().unwrap_or("conversation")),
                esc(&h.text)
            )
        })
        .collect();
    let meta = ShellMeta::with_reviews(&state, "Search · Orbit", reviews);
    workspace_with(
        StatusCode::OK,
        "Search · Orbit",
        &s,
        &meta,
        &format!(
            "{}<header class=page-head><div class=page-head-main><p class=eyebrow>Search memory</p><h1>{}</h1></div>\
             <span class=\"{status_cls}\">{}</span></header>{search_bar}\
             <section class=panel><div class=panel-head><h2>Beliefs</h2><span class=pill>{}</span></div>{}{}{}</section>\
             <section class=panel><div class=panel-head><h2>Conversation excerpts</h2><span class=pill>{}</span></div>{}</section>",
            memory_subnav("search", reviews),
            esc(&q),
            esc(&status),
            result.beliefs.len(),
            belief_list(&result.beliefs, "No beliefs matched directly."),
            if result.path.is_empty() {
                String::new()
            } else {
                format!("<hr><h3>On the way there</h3>{}", belief_list(&result.path, ""))
            },
            if gaps.is_empty() {
                String::new()
            } else {
                format!("<div class=callout><ul>{gaps}</ul></div>")
            },
            result.hits.len(),
            if hits.is_empty() {
                "<p class=empty>No conversation turns matched.</p>".into()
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
    let Some((_, s)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let Ok(entity) = Uuid::parse_str(&id) else {
        return failure(StatusCode::NOT_FOUND, "There is no such thing in your memory.");
    };
    let beliefs = match state.memory.beliefs(&[entity], &[], When::Now).await {
        Ok(b) => b,
        Err(e) => return internal(e),
    };
    let projects = match state.memory.projects().await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let project_match = projects.iter().find(|(p, _)| *p == entity).map(|(_, n)| n.clone());
    let name = match beliefs.first() {
        Some(b) => b.subject.clone(),
        None => project_match.clone().unwrap_or_else(|| "Unknown".into()),
    };

    let mut project_blocks = String::new();
    if let Some(proj_name) = &project_match {
        if let Ok(brief) = state.memory.brief(entity, proj_name).await
            && !brief.sections.is_empty()
        {
            let sections: String = brief
                .sections
                .iter()
                .map(|sec| {
                    let lines: String = sec
                        .lines
                        .iter()
                        .map(|line| {
                            let cites: String = line
                                .cites
                                .iter()
                                .take(2)
                                .map(|cid| format!(" <a class=tag href=\"/ui/belief/{}\">source</a>", esc(cid)))
                                .collect();
                            format!("<li>{}{cites}</li>", esc(&line.text))
                        })
                        .collect();
                    format!(
                        "<div class=brief-box><h3>{}</h3><ul>{lines}</ul></div>",
                        esc(&sec.title)
                    )
                })
                .collect();
            project_blocks.push_str(&format!(
                "<section class=panel><div class=panel-head><div><h2>Living brief</h2>\
                 <p class=panel-sub>Assembled deterministically from current project beliefs.</p></div>\
                 <span class=\"pill mono\">v{}</span></div><div class=brief-grid>{sections}</div></section>",
                esc(&brief.version[..brief.version.len().min(8)])
            ));
        }
        if let Ok(checkpoints) = state.memory.checkpoints(entity, 2).await
            && !checkpoints.is_empty()
        {
            let items: String = checkpoints
                .iter()
                .map(|cp| {
                    let next: String = if cp.next_steps.is_empty() {
                        String::new()
                    } else {
                        let lis: String = cp.next_steps.iter().map(|st| format!("<li>{}</li>", esc(st))).collect();
                        format!("<p class=muted style=\"margin:.5rem 0 .2rem\">Next steps</p><ul>{lis}</ul>")
                    };
                    format!(
                        "<li class=claim-card><div class=belief-meta><span class=tag>{}</span>\
                         <span class=belief-date>{}</span></div><p style=\"margin:.4rem 0 0\">{}</p>{next}</li>",
                        esc(&cp.client),
                        cp.at.format("%d %b %Y · %H:%M UTC"),
                        esc(&cp.summary),
                    )
                })
                .collect();
            project_blocks.push_str(&format!(
                "<section class=panel><h2>Latest checkpoints</h2><ul class=claim-list>{items}</ul></section>"
            ));
        }
    }

    let notice = notice
        .done
        .map(|d| {
            format!(
                "<div class=\"callout ok\">{}<span>{}</span></div>",
                icons::CHECK,
                esc(&d)
            )
        })
        .unwrap_or_default();

    let chat_href = match &project_match {
        Some(proj) => format!("/ui/chat?project={}", query(proj)),
        None => "/ui/chat".to_string(),
    };

    let title = format!("{name} · Orbit");
    render_layout(
        &state,
        &title,
        &s,
        &format!(
            "<header class=page-head><div class=page-head-main>\
               <nav class=breadcrumb aria-label=Breadcrumb><a href=\"/ui\">Home</a> / <a href=\"/ui/brain\">Brain</a> / <span>{}</span></nav>\
               <h1>{}</h1>\
             </div>\
             <div class=actions>\
               <a class=\"button secondary btn-sm\" href=\"/ui/brain?focus={}\">{}<span>View in Brain</span></a>\
               <a class=\"button btn-sm\" href=\"{chat_href}\">{}<span>Chat</span></a>\
             </div></header>\
             {notice}{project_blocks}\
             <section class=panel><div class=panel-head><h2>Current beliefs</h2><span class=pill>{}</span></div>{}</section>",
            esc(&name),
            esc(&name),
            entity.simple(),
            icons::BRAIN,
            icons::CHAT,
            beliefs.len(),
            belief_list(&beliefs, "Nothing recorded yet."),
        ),
    )
    .await
}

async fn belief(State(state): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some((_, s)) = signed_in(&state, &headers).await else {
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
        "Everywhere".to_string()
    } else {
        b.scope
            .iter()
            .map(|(k, v)| format!("{}: {}", esc(k), esc(v)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let facts = format!(
        "<dl class=def-grid>\
           <div class=def-item><dt>About</dt><dd><a href=\"/ui/about/{subject}\">{name}</a></dd></div>\
           <div class=def-item><dt>Value</dt><dd><code>{value}</code></dd></div>\
           <div class=def-item><dt>Applies</dt><dd>{scope}</dd></div>\
           <div class=def-item><dt>Valid window</dt><dd class=num>{from} – {to}</dd></div>\
           <div class=def-item><dt>Channel</dt><dd>{integrity}, confidence <span class=num>{conf:.2}</span></dd></div>\
           <div class=def-item><dt>Kind</dt><dd>{kind}</dd></div>\
         </dl>",
        subject = b.subject_id.simple(),
        name = esc(&b.subject),
        value = esc(&b.value),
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
                "<li><span class=\"tag warn\">{}</span> {}</li>",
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
                        "<div class=quote><span class=quote-meta>{} · {} · {} · {}</span>…{}<mark>{}</mark>{}…</div>",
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
                "<li class=claim-card><div class=claim-text>{}{derived}</div>\
                 <div class=belief-meta><span class=tag>{}</span><span class=tag>{}</span><span class=tag>{}</span>\
                 <span class=tag>{}</span><span class=tag>{}</span>{}<span class=belief-date>{}</span></div>{quotes}</li>",
                esc(&c.text),
                esc(&c.role),
                esc(&c.speaker),
                esc(&c.act),
                esc(&c.integrity),
                esc(&c.explicitness),
                if c.retracted {
                    "<span class=\"tag danger\">retracted</span>"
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
        "<div class=panel-head><div><h2>Your word</h2>\
         <p class=panel-sub>Saved as your own words (<code>user_direct</code>), outranking anything relayed by an AI.</p></div></div>\
         <div class=seg-panel>\
           <div class=seg-bar role=tablist aria-label=\"Choose action\">\
             <label><input type=radio name=belief_tab value=tab-confirm checked>Confirm</label>\
             <label><input type=radio name=belief_tab value=tab-correct>Correct</label>\
             <label class=seg-danger><input type=radio name=belief_tab value=tab-retract>Retract</label>\
           </div>\
           <div class=\"seg-pane seg-pane-confirm\">\
             <form class=form-stack method=post><input type=hidden name=csrf value=\"{csrf}\">\
               <input type=hidden name=action value=confirm>\
               <div class=field><label for=confirm-words>In your words</label>\
               <input id=confirm-words type=text name=words value=\"Yes, that is right.\"></div>\
               <div class=actions><button>{check_ico}<span>Confirm belief</span></button></div>\
             </form>\
           </div>\
           <div class=\"seg-pane seg-pane-correct\">\
             <form class=form-stack method=post><input type=hidden name=csrf value=\"{csrf}\">\
               <input type=hidden name=action value=correct>\
               <div class=field><label for=correct-val>The right value</label>\
               <input id=correct-val type=text name=replacement required placeholder=\"Enter corrected value\"></div>\
               <div class=field><label for=correct-words>In your words (optional; must contain the value)</label>\
               <input id=correct-words type=text name=words placeholder=\"Leave blank to generate a clear statement\"></div>\
               <div class=actions><button>Save correction</button></div>\
             </form>\
           </div>\
           <div class=\"seg-pane seg-pane-retract\">\
             <form class=form-stack method=post><input type=hidden name=csrf value=\"{csrf}\">\
               <input type=hidden name=action value=retract>\
               <div class=field><label for=retract-words>Why, in your words</label>\
               <input id=retract-words type=text name=words value=\"That is not right.\" required></div>\
               <div class=actions><button class=btn-danger>Retract belief</button></div>\
             </form>\
           </div>\
         </div>",
        check_ico = icons::CHECK,
    );
    let title = format!("{} · Orbit", b.text);
    render_layout(
        &state,
        &title,
        &s,
        &format!(
            "<header class=page-head><div class=page-head-main>\
               <nav class=breadcrumb aria-label=Breadcrumb><a href=\"/ui\">Home</a> / <a href=\"/ui/about/{subject}\">{subj_name}</a> / <span>Belief</span></nav>\
               <h1>{}</h1>\
               <div class=belief-meta style=\"margin-top:.55rem\">{tags}</div>\
             </div></header>\
             {review_banner}\
             <section class=panel>{facts}</section>\
             <section class=panel>{forms}</section>\
             <section class=panel><div class=panel-head><h2>Why Orbit believes it</h2><span class=pill>{} claim{}</span></div>\
               <ol class=claim-list>{claims}</ol></section>\
             <section class=panel><h2>History</h2>{}</section>",
            esc(&b.text),
            detail.claims.len(),
            if detail.claims.len() == 1 { "" } else { "s" },
            if history.is_empty() {
                "<p class=empty>No older versions of this belief.</p>".into()
            } else {
                belief_list(&history, "No older versions.")
            },
            subject = b.subject_id.simple(),
            subj_name = esc(&b.subject),
            tags = belief_tags(b),
            review_banner = if reviews.is_empty() {
                String::new()
            } else {
                format!("<div class=\"callout warn\">{}<div><strong>Waiting for your review</strong><ul style=\"margin:.35rem 0 0;padding-left:1.1rem\">{reviews}</ul></div></div>", icons::ALERT)
            },
        ),
    )
    .await
}

async fn act(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let (_, f) = match checked(&state, &headers, &body).await {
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
    let return_review = f.get("return").is_some_and(|v| v == "review");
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
        Ok(r) if r.status == "applied" => {
            let target = if return_review {
                format!("/ui/review?done={}", query(&format!("Done: {}", r.note)))
            } else {
                format!(
                    "/ui/about/{}?done={}",
                    detail.belief.subject_id.simple(),
                    query(&format!("Done: {}", r.note))
                )
            };
            Redirect::to(&target).into_response()
        }
        Ok(r) => failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("Nothing changed: {}", r.claim.reason.unwrap_or(r.note)),
        ),
        Err(orbit_memory::MemoryError::Invalid(m)) => failure(StatusCode::BAD_REQUEST, &m),
        Err(e) => internal(e),
    }
}

async fn review(State(state): State<Arc<AppState>>, headers: HeaderMap, Query(notice): Query<Notice>) -> Response {
    let Some((_, s)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let items = match state.memory.reviews(200).await {
        Ok(i) => i,
        Err(e) => return internal(e),
    };
    let count = items.len() as i64;
    let csrf = esc(&s.csrf);
    let cards: String = items
        .iter()
        .map(|r| {
            let (badge_cls, what) = match r.reason.as_str() {
                "inference" => (
                    "tag warn",
                    "Orbit inferred this from your repeated choices. Is it right?",
                ),
                "dispute" => ("tag danger", "Two sources disagree and neither outranks the other."),
                "weak_correction" => (
                    "tag warn",
                    "An AI client relayed a correction to something you said yourself.",
                ),
                _ => ("tag", ""),
            };
            let (quick_confirm, open_link) = match &r.belief_id {
                Some(b) => (
                    format!(
                        "<form method=post action=\"/ui/belief/{}\"><input type=hidden name=csrf value=\"{csrf}\">\
                         <input type=hidden name=action value=confirm><input type=hidden name=return value=review>\
                         <button class=btn-sm>{}<span>Confirm</span></button></form>",
                        esc(b),
                        icons::CHECK,
                    ),
                    format!(
                        "<a class=\"button secondary btn-sm\" href=\"/ui/belief/{}\">Inspect &amp; edit</a>",
                        esc(b)
                    ),
                ),
                None => (String::new(), "<span class=muted>no longer believed</span>".to_string()),
            };
            format!(
                "<article class=triage-card>\
                   <div class=triage-top><span class=\"{badge_cls}\">{}</span><span class=\"muted num\">{}</span></div>\
                   <div class=triage-claim>{}</div>\
                   <p class=triage-explain>{what}</p>\
                   <div class=triage-actions>{quick_confirm}{open_link}\
                     <form method=post action=\"/ui/review/{}\"><input type=hidden name=csrf value=\"{csrf}\">\
                     <button class=\"btn-ghost btn-sm\">Dismiss</button></form>\
                   </div>\
                 </article>",
                esc(&r.reason.replace('_', " ")),
                r.created_at.date_naive(),
                esc(&r.claim_text),
                r.id.simple(),
            )
        })
        .collect();
    let notice = notice
        .done
        .map(|d| {
            format!(
                "<div class=\"callout ok\">{}<span>{}</span></div>",
                icons::CHECK,
                esc(&d)
            )
        })
        .unwrap_or_default();
    let meta = ShellMeta::with_reviews(&state, "Review · Orbit", count);
    workspace_with(
        StatusCode::OK,
        "Review · Orbit",
        &s,
        &meta,
        &format!(
            "{}<header class=page-head><div class=page-head-main><p class=eyebrow>Memory</p><h1>Waiting for your review</h1>\
             <p class=lede>Confirm inferences, resolve disagreements, or dismiss items you don’t want stored.</p></div></header>\
             {notice}{}",
            memory_subnav("review", count),
            if cards.is_empty() {
                "<section class=panel><p class=empty>Nothing waiting. Your memory is up to date.</p></section>"
                    .to_string()
            } else {
                format!("<div class=triage-list>{cards}</div>")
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
    if let Err(page) = checked(&state, &headers, &body).await {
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
