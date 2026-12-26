//! Embedding settings for the owner.

use super::{checked, esc, failure, internal, shell::Screen, signed_in, to_login};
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
                Ok(true) => ("Ready", "callout ok"),
                Ok(false) => ("Getting your memories ready in the background", "callout warn"),
                Err(error) => return internal(error),
            };
            (format!("{} · {index}", space_name(space)), cls)
        }
        _ => ("Search by meaning is off".into(), "callout"),
    };
    let mut options = format!(
        "<option value=\"\"{}>Off · match words only</option>",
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
    Screen::setting("Memory search").render(
        &state,
        &format!(
            "<header class=page-head><h1>Memory search</h1></header><div class=narrow>\
             <section class=\"block card\"><h2>Search by meaning</h2>\
               <p>A model lets Orbit find memories that use different words from your question.</p>\
               <div class=\"{notice_cls}\" role=status>{status}</div>\
               <form class=form-stack method=post action=\"{PATH}\"><input type=hidden name=csrf value=\"{}\">\
                 <div class=field>\
                   <label for=embedding-space>Model</label>\
                   <select id=embedding-space name=space aria-describedby=embedding-help>{options}</select>\
                   <span class=field-hint id=embedding-help>A model on this Mac keeps everything here. With OpenRouter, memory text and your searches are sent to a company that runs the model. Searching by words keeps working while Orbit switches.</span>\
                 </div>\
                 <div class=actions><button>Save</button></div>\
               </form>\
             </section>{LOCAL_MODELS}</div>",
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
    format!("{} · size {}", esc(name), space.dims)
}

async fn save(State(state): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, form) = match checked(&state, &headers, &body).await {
        Ok(values) => values,
        Err(response) => return *response,
    };
    let Some(space) = form.get("space") else {
        return failure(StatusCode::BAD_REQUEST, "Choose a model, or Off.");
    };
    let selected = (!space.is_empty()).then_some(space.as_str());
    match &state.embeddings {
        Some(settings) => match settings.select(selected).await {
            Ok(true) => {}
            Ok(false) => {
                return failure(
                    StatusCode::BAD_REQUEST,
                    "That model is no longer available. Choose another.",
                );
            }
            Err(error) => return internal(error),
        },
        None if selected.is_some() => return failure(StatusCode::BAD_REQUEST, "This Orbit has no models set up."),
        None => {}
    }
    Redirect::to(PATH).into_response()
}

const LOCAL_MODELS: &str = "<details class=more><summary>Compare local models</summary>\
    <div class=table-scroll><table aria-label=\"Comparison of models that run on a Mac\"><thead><tr>\
    <th scope=col>Model</th><th scope=col>Model size</th><th scope=col>Download</th>\
    <th scope=col>Public test score</th><th scope=col>Right answer in Orbit’s top 5</th></tr></thead><tbody>\
    <tr><th scope=row>EmbeddingGemma 2</th><td class=num>270M text</td><td class=num>174 MB</td><td class=num>68.46</td><td class=num>52% · local</td></tr>\
    <tr><th scope=row>Qwen3 Embedding 4B</th><td class=num>4B</td><td class=num>2.50 GB</td><td class=num>74.60</td><td>Not tested</td></tr>\
    <tr><th scope=row>Qwen3 Embedding 8B</th><td class=num>8B</td><td class=num>4.68 GB</td><td class=num>75.22</td><td class=num>66% · hosted</td></tr>\
    </tbody></table></div>\
    <p class=block-note>Download sizes are for compressed (Q4_K_M) versions. Public scores are MTEB averages reported by each publisher. \
    The last column is Orbit’s own test: how often the right answer was among the first five results.</p>\
    <div class=\"chips chips-wrap\">\
      <a class=chip href=\"https://gemma.ai/models/embeddinggemma/model-card-v2/\">Google model card</a>\
      <a class=chip href=\"https://huggingface.co/Qwen/Qwen3-Embedding-4B#evaluation\">Qwen model card</a>\
      <a class=chip href=\"https://huggingface.co/yan2026/embeddinggemma-2-GGUF\">Gemma weights</a>\
      <a class=chip href=\"https://huggingface.co/Qwen/Qwen3-Embedding-4B-GGUF/tree/main\">Qwen 4B weights</a>\
      <a class=chip href=\"https://huggingface.co/Qwen/Qwen3-Embedding-8B-GGUF/tree/main\">Qwen 8B weights</a>\
    </div></details>";
