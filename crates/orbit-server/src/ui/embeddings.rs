//! Embedding settings for the owner.

use super::{checked, components::system_subnav, esc, failure, internal, render_layout, signed_in, to_login};
use crate::AppState;
use axum::{
    Router,
    extract::{RawForm, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use std::sync::Arc;

const PATH: &str = "/ui/settings/embeddings";

pub fn router() -> Router<Arc<AppState>> {
    Router::new().route(PATH, get(page).post(save))
}

async fn page(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&state, &headers).await else {
        return to_login();
    };
    let settings = state.embeddings.as_deref();
    let selected = settings.and_then(|settings| settings.selected());
    let (status, notice_cls) = match (settings, selected) {
        (Some(settings), Some(space)) => {
            let (index, cls) = match settings.caught_up(space).await {
                Ok(true) => ("Index up to date", "callout ok"),
                Ok(false) => ("Indexing in the background", "callout warn"),
                Err(error) => return internal(error),
            };
            (format!("{} · {index}", space_name(space)), cls)
        }
        _ => ("Embeddings are off".into(), "callout"),
    };
    let mut options = format!(
        "<option value=\"\"{}>Off · keyword and exact search</option>",
        selected_attr(selected.is_none())
    );
    if let Some(settings) = settings {
        for (hosted, label) in [(false, "On this Mac"), (true, "OpenRouter")] {
            let models = settings
                .spaces()
                .filter(|space| space.hosted == hosted)
                .map(|space| {
                    format!(
                        "<option value=\"{}\"{}>{}</option>",
                        esc(&space.id),
                        selected_attr(selected == Some(space)),
                        space_name(space)
                    )
                })
                .collect::<String>();
            if !models.is_empty() {
                options.push_str(&format!("<optgroup label=\"{label}\">{models}</optgroup>"));
            }
        }
    }
    render_layout(
        &state,
        "Embeddings · Orbit",
        &session,
        &format!(
            "{}<header class=page-head><div class=page-head-main><p class=eyebrow>System</p><h1>Embeddings</h1>\
             <p class=lede>Choose how Orbit searches your memories by semantic meaning.</p></div></header>\
             <section class=panel>\
               <h2>Search model</h2>\
               <div class=\"{notice_cls}\" role=status>{status}</div>\
               <form class=form-stack method=post action=\"{PATH}\"><input type=hidden name=csrf value=\"{}\">\
                 <div class=field>\
                   <label for=embedding-space>Model and dimensions</label>\
                   <select id=embedding-space name=space aria-describedby=embedding-help>{options}</select>\
                   <span class=field-hint id=embedding-help>On this Mac keeps all embedding requests local. OpenRouter sends eligible memory text and search queries to a hosted provider. Keyword and exact search remain available while a new index builds.</span>\
                 </div>\
                 <div class=actions><button>Save embedding settings</button></div>\
               </form>\
             </section>{LOCAL_MODELS}",
            system_subnav("embeddings"),
            esc(&session.csrf),
        ),
    )
    .await
}

fn selected_attr(selected: bool) -> &'static str {
    if selected { " selected" } else { "" }
}

fn space_name(space: &orbit_embed::Space) -> String {
    let name = match space.model.as_str() {
        "google/embeddinggemma-2" => "EmbeddingGemma 2",
        "qwen/qwen3-embedding-4b" => "Qwen3 Embedding 4B",
        "qwen/qwen3-embedding-8b" => "Qwen3 Embedding 8B",
        model => model,
    };
    format!("{} · {}d", esc(name), space.dims)
}

async fn save(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, form) = match checked(&state, &headers, &body).await {
        Ok(values) => values,
        Err(response) => return *response,
    };
    let Some(space) = form.get("space") else {
        return failure(StatusCode::BAD_REQUEST, "Select an embedding model or choose Off.");
    };
    let selected = (!space.is_empty()).then_some(space.as_str());
    match &state.embeddings {
        Some(settings) => match settings.select(selected).await {
            Ok(true) => {}
            Ok(false) => {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "That embedding model and size are unavailable.",
                );
            }
            Err(error) => return internal(error),
        },
        None if selected.is_some() => return failure(StatusCode::BAD_REQUEST, "No embedding models are configured."),
        None => {}
    }
    Redirect::to(PATH).into_response()
}

const LOCAL_MODELS: &str = "<section class=panel><h2>Local model reference</h2>\
    <div class=table-scroll><table aria-label=\"Local embedding model comparison\"><thead><tr>\
    <th scope=col>Model</th><th scope=col>Parameters</th><th scope=col>4-bit file</th>\
    <th scope=col>MTEB English</th><th scope=col>Orbit answer hit@5</th></tr></thead><tbody>\
    <tr><th scope=row>EmbeddingGemma 2</th><td class=num>270M text</td><td class=num>174 MB</td><td class=num>68.46</td><td class=num>52% · local</td></tr>\
    <tr><th scope=row>Qwen3 Embedding 4B</th><td class=num>4B</td><td class=num>2.50 GB</td><td class=num>74.60</td><td>Unmeasured</td></tr>\
    <tr><th scope=row>Qwen3 Embedding 8B</th><td class=num>8B</td><td class=num>4.68 GB</td><td class=num>75.22</td><td class=num>66% · hosted</td></tr>\
    </tbody></table></div>\
    <p class=muted style=\"margin-top:.75rem;font-size:.82rem\">File sizes are for sample Q4_K_M GGUF weights. MTEB scores are publisher-reported task averages. \
    Orbit hit@5 measures whether the expected answer appeared in the top five results.</p>\
    <div class=home-quick-links>\
      <a class=quick-pill href=\"https://gemma.ai/models/embeddinggemma/model-card-v2/\">Google model card</a>\
      <a class=quick-pill href=\"https://huggingface.co/Qwen/Qwen3-Embedding-4B#evaluation\">Qwen model card</a>\
      <a class=quick-pill href=\"https://huggingface.co/yan2026/embeddinggemma-2-GGUF\">Gemma weights</a>\
      <a class=quick-pill href=\"https://huggingface.co/Qwen/Qwen3-Embedding-4B-GGUF/tree/main\">Qwen 4B weights</a>\
      <a class=quick-pill href=\"https://huggingface.co/Qwen/Qwen3-Embedding-8B-GGUF/tree/main\">Qwen 8B weights</a>\
    </div></section>";
