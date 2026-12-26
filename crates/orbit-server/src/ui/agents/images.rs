//! Transient image input. No image bytes, filenames or paths in Chat or Registry.
use super::*;
use axum::{
    body::Bytes,
    extract::{FromRequest, Multipart, Request},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};

const MAX_IMAGES: usize = 5;
const MAX_BYTES: usize = 5_000_000;
const MAX_FIELDS: usize = 65536;
pub(super) const BODY_LIMIT: usize = MAX_IMAGES * MAX_BYTES + MAX_FIELDS + 16384;
static UPLOADS: Semaphore = Semaphore::const_new(2);

#[derive(Default)]
pub(super) struct Images {
    files: Vec<Bytes>,
    permit: Option<SemaphorePermit<'static>>,
}

impl Images {
    pub(super) fn len(&self) -> usize {
        self.files.len()
    }
    pub(super) fn pending(&self) -> bool {
        !self.files.is_empty()
    }
    pub(super) fn handed_off(&mut self) {
        self.permit.take();
    }
    pub(super) fn take(&mut self) -> Vec<Bytes> {
        std::mem::take(&mut self.files)
    }
    /// Message content for the providers that take images inline.
    pub(super) fn blocks(&mut self, provider: Provider, prompt: &str) -> Value {
        let mut blocks = vec![json!({"type":"text","text":prompt})];
        for bytes in self.take() {
            let mut data = String::new();
            if provider == Provider::Codex {
                data.push_str("data:image/jpeg;base64,");
            }
            STANDARD.encode_string(bytes, &mut data);
            blocks.push(if provider == Provider::Codex {
                json!({"type":"image","url":data})
            } else {
                json!({"type":"image","mimeType":"image/jpeg","data":data})
            });
        }
        Value::Array(blocks)
    }
}

fn validate(bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() <= MAX_BYTES && bytes.starts_with(&[255, 216]) && bytes.ends_with(&[255, 217]),
        "Invalid JPEG or image exceeds 5 MB."
    );
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.set_max_decoding_buffer_size(2048 * 2048 * 4);
    decoder
        .read_info()
        .map_err(|_| anyhow::anyhow!("Invalid JPEG header."))?;
    let info = decoder.info().context("Missing image dimensions.")?;
    ensure!(
        (1..=2048).contains(&info.width) && (1..=2048).contains(&info.height),
        "Image exceeds 2048 pixels."
    );
    decoder
        .decode()
        .map_err(|_| anyhow::anyhow!("Cannot decode this image."))?;
    Ok(())
}

async fn receive(mut parts: Multipart, permit: SemaphorePermit<'static>) -> Result<(super::super::Form, Images)> {
    let mut files = Vec::new();
    let mut fields = None;
    while let Some(mut field) = parts.next_field().await? {
        let image = match field.name() {
            Some("fields") if fields.is_none() && files.is_empty() => false,
            Some("image")
                if fields.is_some() && files.len() < MAX_IMAGES && field.content_type() == Some("image/jpeg") =>
            {
                true
            }
            _ => anyhow::bail!("Expected task details and up to five JPEG images."),
        };
        let mut buf = Vec::new();
        let limit = if image { MAX_BYTES } else { MAX_FIELDS };
        while let Some(chunk) = field.chunk().await? {
            ensure!(
                buf.len() + chunk.len() <= limit,
                "Attachment or task exceeds its size limit."
            );
            buf.extend_from_slice(&chunk);
        }
        if image {
            files.push(Bytes::from(buf));
        } else {
            fields = Some(super::super::form(&buf));
        }
    }
    let fields = fields.context("Missing task details.")?;
    ensure!(!files.is_empty(), "Choose at least one image.");
    let images = tokio::task::spawn_blocking(move || -> Result<Images> {
        for file in &files {
            validate(file)?;
        }
        Ok(Images {
            files,
            permit: Some(permit),
        })
    })
    .await??;
    Ok((fields, images))
}

pub(super) async fn upload(State(s): State<Arc<AppState>>, req: Request) -> Response {
    let Some((cookie, session)) = signed_in(&s, req.headers()).await else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let token = req
        .headers()
        .get("x-orbit-csrf")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !session.csrf_ok(token) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = UPLOADS.try_acquire() else {
        return (StatusCode::TOO_MANY_REQUESTS, "Image uploads busy. Try again shortly.").into_response();
    };
    let Ok(parts) = Multipart::from_request(req, &s).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (fields, images) = match tokio::time::timeout(Duration::from_secs(90), receive(parts, permit)).await {
        Ok(Ok(v)) => v,
        Ok(Err(_)) => {
            return (
                StatusCode::BAD_REQUEST,
                "Invalid upload. Choose up to five images, 5 MB each after resizing.",
            )
                .into_response();
        }
        Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    if s.ui.get(&cookie, &s.owner_key).await.is_none_or(|v| v.id != session.id) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match workspace::send(&s, &fields, images).await {
        Ok(data) => Json(data).into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic green square. Never read a user's files to test the adapters.
    const SWATCH: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCABgAGADASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAP/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFgEBAQEAAAAAAAAAAAAAAAAAAAYH/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAwDAQACEQMRAD8AkAgWYgAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAP/9k=";
    fn sample() -> Images {
        Images {
            files: vec![Bytes::from(STANDARD.decode(SWATCH).unwrap())],
            permit: None,
        }
    }

    #[test]
    fn provider_blocks_consume_bytes_once() {
        validate(&sample().files[0]).unwrap();
        assert!(validate(b"not-an-image").is_err());
        assert!(validate(&[255, 216, 0, 255, 217]).is_err());
        for provider in [Provider::Codex, Provider::Antigravity] {
            let mut images = sample();
            let blocks = images.blocks(provider, "Look");
            assert_eq!(blocks[0]["text"], "Look");
            assert_eq!(blocks[1]["type"], "image");
            match provider {
                Provider::Codex => assert_eq!(blocks[1]["url"], format!("data:image/jpeg;base64,{SWATCH}")),
                _ => assert_eq!(blocks[1]["data"], SWATCH),
            }
            assert!(!images.pending());
            assert!(!images.blocks(provider, "More").to_string().contains(SWATCH));
        }
    }

    fn multipart(fields: &super::super::super::Form, swatches: &[&str]) -> Request {
        let mut body = b"--orbit-test\r\nContent-Disposition: form-data; name=\"fields\"\r\n\r\n".to_vec();
        let data = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        body.extend_from_slice(data.as_bytes());
        for swatch in swatches {
            body.extend_from_slice(b"\r\n--orbit-test\r\nContent-Disposition: form-data; name=\"image\"; filename=\"test.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n");
            body.extend_from_slice(&STANDARD.decode(swatch).unwrap());
        }
        body.extend_from_slice(b"\r\n--orbit-test--\r\n");
        Request::builder()
            .uri("/ui/agents/images")
            .method("POST")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=orbit-test")
            .body(axum::body::Body::from(body))
            .unwrap()
    }

    #[tokio::test]
    async fn upload_limits_and_cleanup() {
        static SLOTS: Semaphore = Semaphore::const_new(1);
        let fields = super::super::super::form(b"prompt=Hello%2Bworld");
        for files in [vec![], vec!["YWJj"], vec![SWATCH; 6], vec![SWATCH; 5]] {
            let parts = Multipart::from_request(multipart(&fields, &files), &()).await.unwrap();
            let result = receive(parts, SLOTS.try_acquire().unwrap()).await;
            if files.len() == 5 {
                let (parsed, mut images) = result.unwrap();
                assert_eq!(parsed, fields);
                assert_eq!(images.blocks(Provider::Codex, "Hi").as_array().unwrap().len(), 6);
                assert!(SLOTS.try_acquire().is_err());
                images.handed_off();
            } else {
                assert!(result.is_err())
            }
            assert_eq!(SLOTS.available_permits(), 1);
        }
    }

    #[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
    #[ignore = "needs PostgreSQL"]
    async fn owner_only_upload(pool: sqlx::PgPool) {
        use tower::ServiceExt;
        let state = Arc::new(AppState::new(
            pool,
            Uuid::nil(),
            "owner".into(),
            "https://localhost",
            None,
        ));
        let app = super::super::router().with_state(state.clone());
        let fields = super::super::super::form(b"prompt=Test&project=disabled");
        let req = || multipart(&fields, &[SWATCH]);
        assert_eq!(
            app.clone().oneshot(req()).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let value = crate::ui::security::create(&state, &HeaderMap::new(), false, "Test", None)
            .await
            .unwrap()
            .0;
        let session = state.ui.get(&value, &state.owner_key).await.unwrap();
        for (token, expected) in [
            ("wrong", StatusCode::FORBIDDEN),
            (session.csrf.as_str(), StatusCode::CONFLICT),
        ] {
            let mut r = req();
            r.headers_mut()
                .insert(header::COOKIE, format!("orbit_ui={value}").parse().unwrap());
            r.headers_mut().insert("x-orbit-csrf", token.parse().unwrap());
            assert_eq!(app.clone().oneshot(r).await.unwrap().status(), expected);
        }
        assert!(state.agents.state.lock().unwrap().chats.is_empty());
    }

    #[tokio::test]
    #[ignore = "uses installed coding agents and their accounts"]
    async fn real_image_turns() {
        const BLUE: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/2wBDAQkJCQwLDBgNDRgyIRwhMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjIyMjL/wAARCABgAGADASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/8QAFgEBAQEAAAAAAAAAAAAAAAAAAAUH/8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAwDAQACEQMRAD8AjQDa00AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB/9k=";
        let mut failed = Vec::new();
        for name in ["codex", "claude", "antigravity"] {
            if std::env::var("ORBIT_TEST_AGENT").is_ok_and(|n| n != name) {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            // Claude Code runs only in a folder its owner has trusted, so name one for it.
            let project = std::env::var_os("ORBIT_TEST_PROJECT").map_or(dir.path().to_owned(), PathBuf::from);
            let project = project.canonicalize().unwrap();
            let mut agents = Agents {
                home: PathBuf::from(std::env::var_os("HOME").unwrap()),
                ..Default::default()
            };
            agents.gate.listen(dir.path().join("gate.sock")).unwrap();
            agents
                .state
                .lock()
                .unwrap()
                .projects
                .push(Project::new(project.clone()));
            let mut fields = super::super::super::form(b"mode=read");
            fields.insert("project".into(), project.display().to_string());
            fields.insert("provider".into(), name.into());
            fields.insert("prompt".into(),"What color is the square attached to this message? Reply with the color only. No tools or file access.".into());
            for (color, swatch) in [("green", SWATCH), ("blue", BLUE)] {
                let parts = Multipart::from_request(multipart(&fields, &[swatch]), &())
                    .await
                    .unwrap();
                let (parsed, images) = receive(parts, UPLOADS.try_acquire().unwrap()).await.unwrap();
                let (chat, prompt, rx) = agents.launch_with_count(&parsed, images.len()).unwrap();
                let task = async {
                    match chat.provider {
                        Provider::Codex => codex::execute(&agents, &chat, &prompt, rx, images).await,
                        Provider::Claude => background::execute(&agents, &chat, &prompt, rx, images).await,
                        Provider::Antigravity => interactive::execute(&agents, &chat, &prompt, rx, images).await,
                    }
                };
                let result = tokio::time::timeout(Duration::from_secs(65), task).await;
                let completed = matches!(result, Ok(Ok("Completed")));
                agents.finish(chat.run, "Completed", None);
                let state = agents.state.lock().unwrap();
                let current = &state.chats[0];
                let correct = current
                    .events
                    .iter()
                    .skip(chat.events.len())
                    .any(|e| e.text.to_lowercase().contains(color));
                let clean = !serde_json::to_string(&state.chats).unwrap().contains(swatch);
                let resumed = chat.thread.is_some();
                eprintln!(
                    "{name} resumed={resumed} completed={completed} color_correct={correct} history_clean={clean}"
                );
                if !(completed && correct && clean && current.thread.is_some() && resumed == (color == "blue")) {
                    failed.push(name);
                    break;
                }
                fields.insert("id".into(), chat.id.to_string());
                fields.insert("run".into(), chat.run.to_string());
            }
        }
        assert!(failed.is_empty(), "{failed:?}");
    }
}
