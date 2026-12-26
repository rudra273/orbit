//! Everything Orbit believes about one person, project or thing.

use super::*;

pub(super) async fn about(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(notice): Query<Notice>,
) -> Response {
    if signed_in(&state, &headers).await.is_none() {
        return to_login();
    }
    let Ok(entity) = Uuid::parse_str(&id) else {
        return failure(StatusCode::NOT_FOUND, "Orbit has no memories about this.");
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
                            let source = line.cites.first().map_or(String::new(), |id| {
                                format!(" <a href=\"/ui/belief/{}\">Why</a>", esc(id))
                            });
                            format!("<li>{}{source}</li>", esc(&line.text))
                        })
                        .collect();
                    format!(
                        "<div class=brief><h3>{}</h3><ul class=plain>{lines}</ul></div>",
                        esc(&sec.title)
                    )
                })
                .collect();
            project_blocks.push_str(&kit::section(
                "In short",
                "",
                &format!("<div class=brief-grid>{sections}</div>"),
            ));
        }
        if let Ok(checkpoints) = state.memory.checkpoints(entity, 2).await
            && !checkpoints.is_empty()
        {
            let items: String = checkpoints
                .iter()
                .map(|cp| {
                    let steps: String = cp.next_steps.iter().map(|st| format!("<li>{}</li>", esc(st))).collect();
                    let next = if steps.is_empty() {
                        String::new()
                    } else {
                        format!("<h3>Next steps</h3><ul class=plain>{steps}</ul>")
                    };
                    format!(
                        "<li class=evidence><p>{}</p>{next}<p class=evidence-meta>{} · {}</p></li>",
                        esc(&cp.summary),
                        esc(&cp.client),
                        cp.at.format("%-d %b %Y, %H:%M UTC"),
                    )
                })
                .collect();
            project_blocks.push_str(&kit::section(
                "Where you left off",
                "",
                &format!("<ul class=evidence-list>{items}</ul>"),
            ));
        }
    }

    let chat_href = match &project_match {
        Some(proj) => format!("/ui/chat?project={}", query(proj)),
        None => "/ui/chat".to_string(),
    };

    screen(&name)
        .back("/ui/search")
        .render(
            &state,
            &format!(
                "<header class=page-head><h1>{}</h1><div class=actions>\
                   <a class=\"button btn-tonal\" href=\"{chat_href}\">{}<span>Ask about this</span></a>\
                   <a class=\"button secondary\" href=\"/ui/brain?focus={}\">{}<span>See on map</span></a>\
                 </div></header>{}{project_blocks}{}",
                esc(&name),
                icons::CHAT,
                entity.simple(),
                icons::BRAIN,
                done(notice.done.as_deref()),
                kit::section("Memories", "", &belief_list(&beliefs, "Nothing recorded yet.")),
            ),
        )
        .await
}
