//! Home: what needs the owner, what is running, and where to pick up again.

use super::{
    approvals::Ask,
    kit::{self, Opens, Row},
    memory,
    page::Script,
    shell::{self, Screen, Section},
    *,
};
use orbit_memory::review::ReviewItem;
use std::time::Duration;

/// Memory questions shown on Home. The rest are one tap away in Review.
const REVIEWS: i64 = 3;
/// Home refreshes every few seconds; a Mac scan this recent is good enough for it.
const SCAN: Duration = Duration::from_secs(10);

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui", get(home))
        .route("/ui/home/live", get(live))
        .route("/ui/home/approval", post(approval))
}

#[derive(serde::Deserialize, Default)]
pub(super) struct Notice {
    #[serde(default)]
    done: String,
}

impl Notice {
    pub(super) fn snackbar(&self) -> String {
        match notice(&self.done) {
            "" => String::new(),
            text => format!("<div class=snackbar role=status>{text}</div>"),
        }
    }
}

/// What a finished action says. The address names it, so it can only be one of these.
fn notice(done: &str) -> &'static str {
    match done {
        "approved" => "Approved.",
        "denied" => "Denied.",
        "confirmed" => "Saved as your own word.",
        "dismissed" => "Dismissed.",
        "skipped" => "Skipped. It’s in Settings whenever you want it.",
        _ => "",
    }
}

async fn home(State(state): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<Notice>) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    // The first paint never waits for a scan of the Mac; the page's script asks for one next.
    let (live, chats) = match (now(&state, &session, None).await, state.chat.recent(0).await) {
        (Ok(live), Ok(chats)) => (live, chats),
        (Err(e), _) => return internal(e),
        (_, Err(e)) => return internal(e),
    };
    let snackbar = q.snackbar();
    let body = format!(
        "<h1 class=sr-only>Home</h1>{snackbar}\
         <div class=home-grid>\
           <p id=home-news class=sr-only role=status></p>\
           <div id=home-live class=home-now>{live}</div>\
           <div class=home-side>\
             {}{}\
             <a class=ask-bar href=\"/ui/chat\">{}<span>Ask your memory</span></a>\
             {}{}\
           </div>\
         </div>",
        quick_links(),
        first_run::checklist(&state, &session.csrf).await,
        icons::CHAT,
        mac(&state),
        recent(&state, &chats),
    );
    Screen::new(Section::Home, "Home")
        .class("is-home")
        .script(Script::Home)
        .render(&state, &body)
        .await
}

/// The part of Home that changes by itself.
async fn live(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    match now(&state, &session, Some(SCAN)).await {
        Ok(html) => page::fragment(html),
        Err(error) => {
            tracing::warn!(%error, "home refresh failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn approval(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&state, &headers, &body).await {
        Ok(ok) => ok,
        Err(page) => return *page,
    };
    match state.agents.answer(&fields) {
        Ok(true) => Redirect::to("/ui?done=approved").into_response(),
        Ok(false) => Redirect::to("/ui?done=denied").into_response(),
        Err(e) => failure(StatusCode::CONFLICT, &e.to_string()),
    }
}

async fn now(state: &AppState, session: &Session, scan: Option<Duration>) -> Result<String, orbit_memory::MemoryError> {
    let running = state.agents.running(scan).await;
    // Read requests last, so the newest ones are on the page.
    let total = state.memory.reviews_waiting().await?;
    let reviews = if total > 0 {
        state.memory.reviews(REVIEWS).await?
    } else {
        vec![]
    };
    let mut asks = state.mac.waiting();
    asks.extend(state.agents.asks());
    Ok(needs_you(&asks, &reviews, total, &session.csrf) + &running_now(&running))
}

fn needs_you(asks: &[Ask], reviews: &[ReviewItem], total: i64, csrf: &str) -> String {
    let waiting = asks.len() as i64 + total;
    if waiting == 0 {
        return format!(
            "<section class=\"block all-clear\">{}<div><h2>Nothing needs you</h2>\
             <p>Agent approvals and memory questions appear here.</p></div></section>",
            icons::CHECK
        );
    }
    let mut rows: String = asks.iter().map(Ask::row).collect();
    let mut sheets: String = asks.iter().map(|a| a.sheet(csrf, true)).collect();
    for item in reviews {
        let id = format!("review-{}", item.id.simple());
        rows += &Row {
            icon: icons::BRAIN,
            title: &item.claim_text,
            support: memory::explain(&item.reason).2,
            trailing: "<span class=row-cta>Answer</span>",
            opens: Opens::Sheet(&id),
        }
        .html();
        sheets += &review_sheet(&id, item, csrf);
    }
    let more = if total > reviews.len() as i64 {
        format!("<a class=\"button btn-ghost\" href=\"/ui/review\">All {total} memory questions</a>")
    } else {
        String::new()
    };
    let section = kit::section(
        "Needs you",
        &format!("<span class=badge-count>{waiting}</span>"),
        &(kit::list(&rows) + &more),
    );
    format!("<div class=needs-you>{section}</div>{sheets}")
}

fn review_sheet(id: &str, item: &ReviewItem, csrf: &str) -> String {
    let hidden = format!(
        "<input type=hidden name=csrf value=\"{}\"><input type=hidden name=return value=home>",
        esc(csrf)
    );
    let guess = memory::answerable(item);
    let why = item.belief_id.as_ref().map_or(String::new(), |b| {
        format!(
            "<a class=\"button{}\" href=\"/ui/belief/{}\">{}</a>",
            if guess { " btn-ghost" } else { "" },
            esc(b),
            if guess { "See why" } else { "Compare" },
        )
    });
    let confirm = item.belief_id.as_ref().filter(|_| guess).map_or(String::new(), |b| {
        format!(
            "<form method=post action=\"/ui/belief/{b}\">{hidden}<button name=action value=confirm>Correct</button></form>",
            b = esc(b)
        )
    });
    // The main action comes last.
    let (first, main) = if guess { (why, confirm) } else { (String::new(), why) };
    kit::sheet(
        id,
        if guess {
            "Is this right?"
        } else {
            memory::explain(&item.reason).1
        },
        &format!(
            "<p class=ask-claim>{}</p><p class=ask-reason>{}</p>\
             <div class=sheet-actions>{first}<form method=post action=\"/ui/review/{}\">{hidden}\
             <button class=secondary>Dismiss</button></form>{main}</div>",
            esc(&item.claim_text),
            memory::explain(&item.reason).2,
            item.id.simple(),
        ),
    )
}

fn running_now(sessions: &[agents::Running]) -> String {
    if sessions.is_empty() {
        return String::new();
    }
    let minutes = |since: i64| ((chrono::Utc::now().timestamp() - since) / 60).max(0);
    let rows: String = sessions
        .iter()
        .map(|s| {
            let time = match minutes(s.since) {
                0 => "just started".into(),
                m @ 1..60 => format!("{m} min"),
                m => format!("{} h {} min", m / 60, m % 60),
            };
            let state = if s.waiting {
                "Waiting for you on the Mac"
            } else {
                "Working"
            };
            let href = s.task.map_or("/ui/agents".into(), |id| format!("/ui/agents?id={id}"));
            Row {
                icon: if s.waiting { icons::ALERT } else { icons::AGENTS },
                title: if s.title.is_empty() { "Untitled task" } else { &s.title },
                support: &format!("{state} · {time} · {}", s.place),
                trailing: if s.waiting {
                    ""
                } else {
                    "<span class=badge-dot aria-hidden=true></span>"
                },
                opens: Opens::Page(&href),
            }
            .html()
        })
        .collect();
    kit::section("Running now", "", &kit::list(&rows))
}

/// The navigation's tools, one tap from Home on a phone. Wider windows show them in the rail.
fn quick_links() -> String {
    let links: String = shell::TOOLS
        .iter()
        .map(|(href, label, _, icon)| format!("<a href=\"{href}\">{icon}<span>{label}</span></a>"))
        .collect();
    let section = kit::section("Quick links", "", &format!("<div class=quick-links>{links}</div>"));
    format!("<div class=phone-only>{section}</div>")
}

fn mac(state: &AppState) -> String {
    let status = state
        .mac
        .summary()
        .unwrap_or_else(|| "Open to check battery, heat and load".into());
    let row = Row {
        icon: icons::MAC,
        title: "My Mac",
        support: &status,
        trailing: "",
        opens: Opens::Page("/ui/mac"),
    }
    .html();
    kit::section("Mac", "", &kit::list(&row))
}

fn recent(state: &AppState, chats: &[(Uuid, String)]) -> String {
    let tasks = state.agents.recent(3).into_iter().map(|(id, title, place)| {
        Row {
            icon: icons::AGENTS,
            title: if title.is_empty() { "Untitled task" } else { &title },
            support: &place,
            trailing: "",
            opens: Opens::Page(&format!("/ui/agents?id={id}")),
        }
        .html()
    });
    let chats = chats.iter().take(3).map(|(id, title)| {
        Row {
            icon: icons::CHAT,
            title,
            support: "Chat",
            trailing: "",
            opens: Opens::Page(&format!("/ui/chat?id={id}")),
        }
        .html()
    });
    let rows: String = tasks.chain(chats).collect();
    if rows.is_empty() {
        return String::new();
    }
    kit::section("Pick up where you left off", "", &kit::list(&rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_says_when_nothing_waits_and_only_known_notices_appear() {
        assert!(needs_you(&[], &[], 0, "t").contains("Nothing needs you"));
        assert_eq!(notice("<b>"), "");
        assert_eq!(notice("denied"), "Denied.");
    }
}
