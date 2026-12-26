//! Memory opens here: search, what Orbit knows about the owner, and projects.

use super::*;

#[derive(serde::Deserialize, Default)]
pub(super) struct SearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    mode: String,
}

pub(super) async fn search(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(SearchQuery { q, mode }): Query<SearchQuery>,
) -> Response {
    if signed_in(&state, &headers).await.is_none() {
        return to_login();
    }
    let reviews = state.memory.reviews_waiting().await.unwrap_or(0);
    let exact_mode = mode == "exact";
    let trimmed = q.trim();
    let chip = |on: bool, mode: &str, label: &str| {
        format!(
            "<a class=\"chip{}\" href=\"/ui/search?mode={mode}&amp;q={}\"{}>{label}</a>",
            if on { " on" } else { "" },
            query(trimmed),
            if on { " aria-current=true" } else { "" },
        )
    };
    let search_bar = format!(
        "{}<form class=search method=get action=\"/ui/search\" role=search>\
         <input type=hidden name=mode value=\"{}\">\
         <input type=search name=q value=\"{}\" placeholder=\"{}\" aria-label=\"Search memory\">\
         <button class=icon-btn aria-label=Search>{}</button></form>\
         <div class=\"chips search-modes\">{}{}</div>",
        memory_subnav("search", reviews),
        if exact_mode { "exact" } else { "recall" },
        esc(trimmed),
        if exact_mode {
            "Command, path, link or version"
        } else {
            "Search or ask a question"
        },
        icons::SEARCH,
        chip(!exact_mode, "recall", "By meaning"),
        chip(exact_mode, "exact", "Exact text"),
    );

    if trimmed.is_empty() {
        let known = match known(&state).await {
            Ok(html) => html,
            Err(e) => return internal(e),
        };
        return screen("Memory")
            .render(&state, &format!("<h1 class=sr-only>Memory</h1>{search_bar}{known}"))
            .await;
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
        let cards: String = result
            .matches
            .iter()
            .map(|m| {
                format!(
                    "<li class=evidence><pre><code>{}</code></pre>\
                     <blockquote class=quote>…{}<mark>{}</mark>{}…</blockquote>\
                     <p class=evidence-meta>{} · {} · {} · {}</p></li>",
                    esc(&m.exact),
                    esc(&m.context_before),
                    esc(&m.exact),
                    esc(&m.context_after),
                    esc(&m.kind),
                    esc(&m.role),
                    m.at.format("%-d %b %Y"),
                    esc(m.via.as_deref().unwrap_or("unknown app")),
                )
            })
            .collect();
        let body = if cards.is_empty() {
            "<p class=empty>No saved text contains exactly that. Try <strong>By meaning</strong>.</p>".into()
        } else {
            format!("<ul class=evidence-list>{cards}</ul>")
        };
        return screen("Memory")
            .render(
                &state,
                &format!(
                    "<h1 class=sr-only>Exact text: {}</h1>{search_bar}{}",
                    esc(trimmed),
                    kit::section("Exact matches", "", &body)
                ),
            )
            .await;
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
    let (class, verdict) = match status.as_str() {
        "grounded" => ("callout ok", "Orbit remembers this."),
        "partial" => (
            "callout",
            "Nothing settled. These are the closest memories and conversations.",
        ),
        "conflicting" => ("callout danger", "Your sources disagree about this."),
        _ => ("callout", "Orbit has nothing about this."),
    };
    let gaps: String = result.gaps.iter().map(|g| format!("<li>{}</li>", esc(g))).collect();
    let gaps = if gaps.is_empty() {
        String::new()
    } else {
        format!("<details><summary>What is missing</summary><ul class=plain>{gaps}</ul></details>")
    };
    let hits: String = result
        .hits
        .iter()
        .map(|h| {
            format!(
                "<li class=evidence><blockquote class=quote>{}</blockquote><p class=evidence-meta>{} · {} · {}</p></li>",
                esc(&h.text),
                esc(&h.author),
                h.at.format("%-d %b %Y"),
                esc(h.conversation.as_deref().unwrap_or("conversation")),
            )
        })
        .collect();
    let mut found = String::new();
    if !result.beliefs.is_empty() {
        found += &kit::section("What Orbit remembers", "", &belief_list(&result.beliefs, ""));
    }
    if !result.path.is_empty() {
        found += &kit::section("Related memories", "", &belief_list(&result.path, ""));
    }
    if !hits.is_empty() {
        found += &kit::section(
            "From your conversations",
            "",
            &format!("<ul class=evidence-list>{hits}</ul>"),
        );
    }
    screen("Memory")
        .render(
            &state,
            &format!(
                "<h1 class=sr-only>Search: {}</h1>{search_bar}\
                 <div class=\"{class}\" role=status><p>{verdict}</p>{gaps}</div>{found}\
                 <a class=\"button btn-tonal\" href=\"/ui/chat\">{}<span>Ask in Chat</span></a>",
                esc(trimmed),
                icons::CHAT,
            ),
        )
        .await
}

/// What Orbit holds before anything is searched for: the owner's facts, its guesses, the things it
/// knows most about, and projects.
async fn known(state: &AppState) -> Result<String, orbit_memory::MemoryError> {
    let memory = &state.memory;
    let me = memory
        .mentioned("I")
        .await?
        .into_iter()
        .find(|m| m.kind == orbit_memory::entity::SELF_TYPE);
    let about_me = match me {
        Some(m) => memory.beliefs(&[m.entity_id], &[], When::Now).await?,
        None => vec![],
    };
    let (facts, guesses): (Vec<BeliefItem>, Vec<BeliefItem>) = about_me.into_iter().partition(BeliefItem::servable);
    let overview = memory.overview().await?;
    let projects = memory.projects().await?;
    let guesses = if guesses.is_empty() {
        String::new()
    } else {
        kit::section(
            "Orbit's guesses about you",
            "<a class=\"button btn-ghost\" href=\"/ui/review\">Review</a>",
            &format!(
                "<p class=block-note>Not shared as fact until you confirm them.</p>{}",
                belief_list(&guesses, "")
            ),
        )
    };
    let link = |icon: &str, id: Uuid, name: &str, support: &str| {
        Row {
            icon,
            title: name,
            support,
            trailing: "",
            opens: Opens::Page(&format!("/ui/about/{}", id.simple())),
        }
        .html()
    };
    let hubs: Vec<String> = overview
        .hubs
        .iter()
        .filter(|h| h.2 != orbit_memory::entity::SELF_TYPE)
        .take(5)
        .map(|(id, name, _, n)| {
            let count = format!("{n} {}", if *n == 1 { "memory" } else { "memories" });
            link(icons::BRAIN, *id, name, &count)
        })
        .collect();
    let hubs = if hubs.is_empty() {
        String::new()
    } else {
        kit::section("Orbit knows most about", "", &kit::list(&hubs.concat()))
    };
    let rows: Vec<String> = projects
        .iter()
        .map(|(id, name)| link(icons::FOLDER, *id, name, ""))
        .collect();
    let projects = if rows.is_empty() {
        "<p class=empty>No projects yet. They appear once a connected AI app works in one.</p>".into()
    } else {
        folded(&rows, "projects")
    };
    Ok(format!(
        "<div class=columns><div>{}{guesses}</div><div>{hubs}<div id=projects>{}</div></div></div>",
        kit::section(
            "About you",
            "",
            &belief_list(
                &facts,
                "Nothing yet. Connect an AI app, and what you tell it lands here."
            )
        ),
        kit::section("Projects", "", &projects),
    ))
}
