//! One belief, down to the words it rests on, and the owner's corrections.

use super::*;

pub(super) async fn belief(State(state): State<Arc<AppState>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Some((_, s)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let detail = match state.memory.belief_detail(&id).await {
        Ok(Some(d)) => d,
        Ok(None) => {
            return failure(
                StatusCode::NOT_FOUND,
                "This memory has been corrected or replaced. Search for its subject to find the current one.",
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
    let fact = |label: &str, html: &str| format!("<div><dt>{label}</dt><dd>{html}</dd></div>");
    let facts = [
        fact(
            "About",
            &format!(
                "<a href=\"/ui/about/{}\">{}</a>",
                b.subject_id.simple(),
                esc(&b.subject)
            ),
        ),
        fact("Value", &esc(&b.value)),
        fact("Applies", &scope),
        fact(
            "True from",
            &format!(
                "{} to {}",
                b.valid_from.format("%-d %b %Y"),
                b.valid_to
                    .map_or("now".to_string(), |t| t.format("%-d %b %Y").to_string())
            ),
        ),
        fact("Kind", &esc(&b.kind)),
        fact("Basis", &format!("{} · {}", esc(&b.basis), esc(&b.standing))),
        fact(
            "Channel",
            &format!("{}, confidence {:.2}", esc(&b.integrity), b.confidence),
        ),
    ]
    .concat();
    let reviews: String = detail
        .open_reviews
        .iter()
        .map(|r| {
            let (_, _, what) = review::explain(&r.reason);
            // The page's own title already says what an identical claim says.
            if r.claim_text == b.text {
                format!("<li>{what}</li>")
            } else {
                format!(
                    "<li>The other version: <b>{}</b><br>{what} Your answer below is about “{}”.</li>",
                    esc(&r.claim_text),
                    esc(&b.text)
                )
            }
        })
        .collect();
    let review_banner = if reviews.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"callout warn\">{}<div><strong>Waiting for your answer</strong><ul class=plain>{reviews}</ul></div></div>",
            icons::ALERT
        )
    };
    let claims: String = detail
        .claims
        .iter()
        .map(|c| {
            let quotes: String = c
                .quotes
                .iter()
                .map(|q| {
                    format!(
                        "<blockquote class=quote>…{}<mark>{}</mark>{}…</blockquote>\
                         <p class=evidence-meta>{} · {} · {} · {}</p>",
                        esc(&q.before),
                        esc(&q.quote),
                        esc(&q.after),
                        esc(&q.author),
                        q.at.format("%-d %b %Y"),
                        esc(q.via.as_deref().unwrap_or("unknown app")),
                        esc(q.conversation.as_deref().unwrap_or("conversation")),
                    )
                })
                .collect();
            let derived = if c.supports > 0 {
                format!(
                    "<p class=evidence-meta>inferred by Orbit from {} of your statements</p>",
                    c.supports
                )
            } else {
                String::new()
            };
            format!(
                "<li class=evidence><p>{}{}</p>{derived}{quotes}\
                 <details><summary>Technical details</summary><p class=evidence-meta>{} · {} · {} · {} · {} · {}</p></details></li>",
                esc(&c.text),
                if c.retracted {
                    " <span class=\"tag danger\">withdrawn</span>"
                } else {
                    ""
                },
                esc(&c.role),
                esc(&c.speaker),
                esc(&c.act),
                esc(&c.integrity),
                esc(&c.explicitness),
                c.at.format("%-d %b %Y"),
            )
        })
        .collect();
    let history: Vec<BeliefItem> = detail.history.iter().filter(|h| h.id != b.id).cloned().collect();
    let history = if history.is_empty() {
        String::new()
    } else {
        kit::section("Earlier versions", "", &belief_list(&history, ""))
    };
    let answers = Answers {
        belief: &b.id,
        text: &b.text,
        csrf: &s.csrf,
        back: "",
    };
    screen(&b.text)
        .back("/ui/search")
        .render(
            &state,
            &format!(
                "<header class=page-head><div><h1>{}</h1><div class=tags>{}</div></div></header>{review_banner}\
                 <section class=\"block card answer\"><h2>Is this right?</h2>\
                 <p class=block-note>Your answer is saved as your own words and outranks anything an AI said.</p>\
                 <div class=actions>{}</div></section>{}\
                 {}{history}\
                 <details class=more><summary>All details</summary><dl class=ask-facts>{facts}</dl></details>",
                esc(&b.text),
                belief_tags(b),
                answers.buttons(),
                answers.sheets(),
                kit::section(
                    "Why Orbit believes it",
                    "",
                    &format!("<ol class=evidence-list>{claims}</ol>")
                ),
            ),
        )
        .await
}

/// The owner's three answers to a belief: right, right with a change, or not true.
pub(super) struct Answers<'a> {
    pub belief: &'a str,
    pub text: &'a str,
    pub csrf: &'a str,
    /// Where an answer returns: `review`, or the belief's subject when empty.
    pub back: &'a str,
}

impl Answers<'_> {
    fn form(&self, class: &str, action: &str, body: &str) -> String {
        format!(
            "<form class=\"{class}\" method=post action=\"/ui/belief/{}\"><input type=hidden name=csrf value=\"{}\">\
             <input type=hidden name=return value=\"{}\"><input type=hidden name=action value={action}>{body}</form>",
            esc(self.belief),
            esc(self.csrf),
            esc(self.back),
        )
    }

    /// Buttons, the main one first. Edit and Not true open the sheets from [`Self::sheets`].
    pub(super) fn buttons(&self) -> String {
        format!(
            "{}<button type=button class=secondary popovertarget=edit-belief>Edit</button>\
             <button type=button class=btn-ghost popovertarget=not-true>Not true</button>",
            self.form(
                "",
                "confirm",
                &format!("<button>{}<span>Correct</span></button>", icons::CHECK)
            )
        )
    }

    pub(super) fn sheets(&self) -> String {
        let claim = format!("<p class=ask-claim>{}</p>", esc(self.text));
        let edit = self.form(
            "form-stack",
            "correct",
            "<div class=field><label for=right-value>The right value</label>\
             <input id=right-value type=text name=replacement required></div>\
             <div class=field><label for=right-words>In your own words (optional)</label>\
             <input id=right-words type=text name=words aria-describedby=right-hint>\
             <span class=field-hint id=right-hint>Include the right value. Leave this empty and Orbit writes it for you.</span></div>\
             <div class=sheet-actions><button>Save</button></div>",
        );
        let wrong = self.form(
            "form-stack",
            "retract",
            "<div class=field><label for=wrong-words>Why, in your own words</label>\
             <input id=wrong-words type=text name=words value=\"That is not right.\" required></div>\
             <p class=field-hint>Orbit stops believing this. Your conversations are kept.</p>\
             <div class=sheet-actions><button class=btn-danger>Mark as not true</button></div>",
        );
        kit::sheet("edit-belief", "Edit this memory", &(claim.clone() + &edit))
            + &kit::sheet("not-true", "Not true?", &(claim + &wrong))
    }
}

pub(super) async fn act(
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
        Ok(None) => return failure(StatusCode::NOT_FOUND, "This memory has been corrected or replaced."),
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
                return failure(StatusCode::BAD_REQUEST, "Enter the right value.");
            };
            let words = get("words").unwrap_or_else(|| format!("The right value is {value}."));
            if !words.contains(&value) {
                return failure(StatusCode::BAD_REQUEST, "Your words must contain the right value.");
            }
            (CorrectAction::Correct, Some(value), words)
        }
        _ => return failure(StatusCode::BAD_REQUEST, "Choose Correct, Edit or Not true."),
    };
    let back = f.get("return").map(String::as_str);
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
            let note = query(&format!("Done: {}", r.note));
            let target = match back {
                Some("home") => "/ui?done=confirmed".into(),
                Some("review") => format!("/ui/review?done={note}"),
                _ => format!("/ui/about/{}?done={note}", detail.belief.subject_id.simple()),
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
