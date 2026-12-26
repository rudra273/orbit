//! Beliefs waiting for the owner's word.

use super::{belief::Answers, *};

#[derive(serde::Deserialize, Default)]
pub(super) struct Asked {
    done: Option<String>,
    /// The item to show first. Anything else shows the oldest one waiting.
    item: Option<String>,
}

/// One question at a time, with the rest listed below it.
pub(super) async fn review(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(asked): Query<Asked>,
) -> Response {
    let Some((_, s)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let (items, total) = match (state.memory.reviews(200).await, state.memory.reviews_waiting().await) {
        (Ok(items), Ok(total)) => (items, total),
        (Err(e), _) | (_, Err(e)) => return internal(e),
    };
    let wanted = asked.item.as_deref().and_then(|v| Uuid::parse_str(v).ok());
    let at = items.iter().position(|r| Some(r.id) == wanted).unwrap_or(0);
    let body = match items.get(at) {
        None => format!(
            "<div class=all-clear>{}<div><h2>Nothing waiting</h2><p>Orbit asks here when it needs your word.</p></div></div>",
            icons::CHECK
        ),
        Some(item) => {
            let (class, label, what) = explain(&item.reason);
            let belief = item.belief_id.as_deref();
            let answers = belief.filter(|_| answerable(item)).map(|belief| Answers {
                belief,
                text: &item.claim_text,
                csrf: &s.csrf,
                back: "review",
            });
            let open = |class: &str, label: &str, belief: &str| {
                format!(
                    "<a class=\"button {class}\" href=\"/ui/belief/{}\">{label}</a>",
                    esc(belief)
                )
            };
            let (buttons, sheets, why) = match (&answers, belief) {
                (Some(a), _) => (a.buttons(), a.sheets(), open("btn-ghost", "See why", a.belief)),
                (None, Some(belief)) => (open("", "Compare and decide", belief), String::new(), String::new()),
                (None, None) => (
                    "<p class=block-note>Orbit no longer believes this, so there is nothing to correct.</p>".into(),
                    String::new(),
                    String::new(),
                ),
            };
            let rest: Vec<String> = items
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != at)
                .map(|(_, r)| {
                    let (_, label, _) = explain(&r.reason);
                    Row {
                        icon: icons::BRAIN,
                        title: &r.claim_text,
                        support: &format!("{label} · {}", r.created_at.format("%-d %b %Y")),
                        trailing: "",
                        opens: Opens::Page(&format!("/ui/review?item={}", r.id.simple())),
                    }
                    .html()
                })
                .collect();
            let rest = if rest.is_empty() {
                String::new()
            } else {
                kit::section("Also waiting", "", &folded(&rest, "questions"))
            };
            format!(
                "<article class=\"card question\"><div class=question-top><span class=\"{class}\">{label}</span>\
                 <span class=block-note>{} of {}</span></div>\
                 <h2 class=question-claim>{}</h2><p>{what}</p><div class=actions>{buttons}</div>\
                 <div class=question-more>{why}<form method=post action=\"/ui/review/{}\">\
                 <input type=hidden name=csrf value=\"{}\"><button class=btn-ghost>Dismiss question</button></form></div></article>\
                 {sheets}{rest}",
                at + 1,
                total,
                esc(&item.claim_text),
                item.id.simple(),
                esc(&s.csrf),
            )
        }
    };
    screen("Review")
        .render(
            &state,
            &format!(
                "{}<h1 class=sr-only>Review</h1>{}<div class=narrow>{body}</div>",
                memory_subnav("review", total),
                done(asked.done.as_deref()),
            ),
        )
        .await
}

pub(super) async fn dismiss(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let (_, fields) = match checked(&state, &headers, &body).await {
        Ok(ok) => ok,
        Err(page) => return *page,
    };
    let Some(_permit) = state.writes.enter().await else {
        return failure(StatusCode::SERVICE_UNAVAILABLE, crate::writes::PAUSED_MESSAGE);
    };
    let Ok(id) = Uuid::parse_str(&id) else {
        return failure(StatusCode::NOT_FOUND, "This question was already answered.");
    };
    match state.memory.resolve_review(id, "dismissed by the owner").await {
        Ok(_) if fields.get("return").is_some_and(|v| v == "home") => {
            Redirect::to("/ui?done=dismissed").into_response()
        }
        Ok(_) => Redirect::to("/ui/review?done=Dismissed.").into_response(),
        Err(e) => internal(e),
    }
}

/// Whether the text of a review is the belief its answers would change. Only Orbit's own guesses
/// are. In a dispute or a relayed correction the text is the new claim and the belief is the older
/// one it challenges, so an answer given beside that text would change the wrong memory.
pub(in crate::ui) fn answerable(item: &orbit_memory::ReviewItem) -> bool {
    item.reason == "inference" && item.belief_id.is_some()
}

/// How serious a review is as a tag class, its name, and what the owner is being asked.
pub(in crate::ui) fn explain(reason: &str) -> (&'static str, &'static str, &'static str) {
    match reason {
        "inference" => (
            "tag warn",
            "Orbit's guess",
            "Orbit inferred this from your repeated choices. Is it right?",
        ),
        "dispute" => (
            "tag danger",
            "Sources disagree",
            "Another source disagrees with this and neither outranks the other. Compare them, then decide.",
        ),
        "weak_correction" => (
            "tag warn",
            "An AI wants to change this",
            "An AI app says this replaces something you told Orbit. Your own memory stays until you decide.",
        ),
        _ => ("tag", "Question", ""),
    }
}
