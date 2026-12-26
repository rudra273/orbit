//! The map: every belief as a graph.

use super::*;

#[derive(serde::Deserialize, Default)]
pub(super) struct BrainQuery {
    #[serde(default)]
    focus: Option<String>,
    #[serde(default)]
    basis: Option<String>,
}

/// The most beliefs drawn at once; past this the drawing stops being readable.
const BRAIN_LIMIT: i64 = 400;

pub(super) async fn brain_page(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<BrainQuery>,
) -> Response {
    if signed_in(&state, &headers).await.is_none() {
        return to_login();
    }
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
    let around = focus_name.as_ref().map(|(id, _)| id.as_str());
    let focused = focus_name.as_ref().map_or(String::new(), |(id, name)| {
        format!(
            "<section class=block><div class=block-head><h2>Around <b>{}</b></h2></div>\
             <div class=actions><a class=\"button btn-tonal\" href=\"/ui/about/{id}\">Everything about it</a>\
             <a class=\"button btn-ghost\" href=\"/ui/brain\">Whole map</a></div>{}</section>",
            esc(name),
            brain::around(&graph, id),
        )
    });
    screen("Map")
        .class("is-wide")
        .render(
            &state,
            &format!(
                "{}<h1 class=sr-only>Map of your memory</h1>{}{}{}{}{focused}\
                 <div class=stats>{}</div>{}{}",
                memory_subnav("brain", overview.open_reviews),
                brain::hubs(&overview, around, basis),
                brain::filters(basis, around),
                brain::svg(&graph, around),
                brain::note(graph.edges.len(), graph.omitted),
                brain::stats(&overview),
                kit::section("In plain words", "", &format!("<ul class=\"plain card\">{points}</ul>")),
                brain::cards(&overview),
            ),
        )
        .await
}
