//! The form also works without JavaScript. Live clients receive bounded Markdown snapshots
//! and a navigation target only after the full answer has committed.
use super::*;
use axum::body::Body;
use serde_json::json;
use std::convert::Infallible;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

pub(super) type Sender = mpsc::Sender<Result<String, Infallible>>;

pub(super) fn start(state: Arc<AppState>, session: Session, form: Form) -> Response {
    let (tx, rx) = mpsc::channel(4);
    tokio::spawn(async move {
        let response = process(state, session, form, Some(&tx)).await;
        let event = match response.status() {
            StatusCode::SEE_OTHER => json!({"done":response.headers()[header::LOCATION].to_str().unwrap_or_default()}),
            StatusCode::CONFLICT => json!({"error":"This conversation changed. Reopen it before sending again."}),
            StatusCode::SERVICE_UNAVAILABLE => json!({"error":crate::writes::PAUSED_MESSAGE}),
            StatusCode::BAD_REQUEST => json!({"error":"Check your message and model selection, then try again."}),
            StatusCode::BAD_GATEWAY => {
                json!({"error":"The model didn’t finish replying. Check the connection or try another model."})
            }
            _ => json!({"error":"Orbit couldn’t save the reply. Reopen the conversation to check it."}),
        };
        let _ = tx.send(Ok(format!("{event}\n"))).await;
    });
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Body::from_stream(ReceiverStream::new(rx)),
    )
        .into_response()
}

pub(super) fn preview(tx: &Sender, text: &str) {
    if tx.capacity() > 0 {
        let event = json!({"html":markdown::render(&redact_secrets(text).0)});
        let _ = tx.try_send(Ok(format!("{event}\n")));
    }
}
