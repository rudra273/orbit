//! A single, short-lived desktop lease, bound to a verified owner browser.
//! The helper has no network listener. Only the most recent JPEG is retained.
mod clipboard;
use super::{checked, esc, icons, page, security, signed_in, to_login};
use crate::AppState;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{Mutex, mpsc, oneshot, watch},
    time::timeout,
};
use uuid::Uuid;

const MAX_SESSION: Duration = Duration::from_secs(15 * 60);
const IDLE: Duration = Duration::from_secs(15);
const MAX_FRAME: usize = 4_000_000;

#[derive(Default)]
pub struct Live(Mutex<Option<Lease>>);

struct Lease {
    owner: Uuid,
    id: Uuid,
    started: Instant,
    heartbeat: Instant,
    frames: watch::Receiver<(u64, Bytes)>,
    commands: mpsc::Sender<Vec<Input>>,
    last_input: u64,
    clipboard: Arc<Mutex<()>>,
    // Taking this channel revokes access before waiting for the helper to exit.
    stop: Option<oneshot::Sender<oneshot::Sender<bool>>>,
}

impl Lease {
    fn deadline(&self) -> Instant {
        (self.started + MAX_SESSION).min(self.heartbeat + IDLE)
    }

    fn valid(&self) -> bool {
        self.stop.is_some() && Instant::now() < self.deadline() && !self.commands.is_closed()
    }

    fn matches(&self, owner: Uuid, id: Uuid) -> bool {
        self.owner == owner && self.id == id && self.valid()
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Input {
    Click { x: f64, y: f64, count: u8 },
    Right { x: f64, y: f64 },
    Down { x: f64, y: f64 },
    Move { x: f64, y: f64 },
    Up,
    Scroll { x: f64, y: f64, dx: i32, dy: i32 },
    Text { text: String },
    Key { key: String, modifiers: Vec<String> },
}
impl Input {
    fn valid(&self) -> bool {
        match self {
            Self::Text { text } => {
                !text.is_empty() && text.encode_utf16().count() <= 1024 && !text.chars().any(char::is_control)
            }
            Self::Key { key, modifiers } => {
                matches!(
                    key.as_str(),
                    "Enter"
                        | "Tab"
                        | "Escape"
                        | "Backspace"
                        | "Delete"
                        | "Left"
                        | "Right"
                        | "Up"
                        | "Down"
                        | "Space"
                        | "a"
                        | "c"
                        | "v"
                        | "x"
                        | "z"
                        | "f"
                        | "s"
                        | "t"
                        | "w"
                        | "r"
                ) && modifiers.len() <= 4
                    && modifiers
                        .iter()
                        .all(|m| matches!(m.as_str(), "ctrl" | "shift" | "cmd" | "opt"))
            }
            Self::Up => true,
            Self::Click { count, .. } if !matches!(count, 1 | 2) => false,
            Self::Scroll { dx, dy, .. } if dx.unsigned_abs() > 800 || dy.unsigned_abs() > 800 => false,
            Self::Click { x, y, .. }
            | Self::Right { x, y }
            | Self::Move { x, y }
            | Self::Down { x, y }
            | Self::Scroll { x, y, .. } => (0.0..=1.0).contains(x) && (0.0..=1.0).contains(y),
        }
    }
}

// Use LaunchServices for both the toolbar and vertical swipes. These views
// remain available when the corresponding keyboard shortcuts are disabled.
fn overview_mode(event: &Input) -> Option<&'static str> {
    let Input::Key { key, modifiers } = event else {
        return None;
    };
    if modifiers != &["ctrl"] {
        return None;
    }
    match key.as_str() {
        "Up" => Some("0"),   // Mission Control
        "Down" => Some("2"), // App Exposé
        _ => None,
    }
}

async fn forward_inputs(input: &mut (impl tokio::io::AsyncWrite + Unpin), events: Vec<Input>) -> std::io::Result<()> {
    let mut data = Vec::new();
    for event in events {
        if let Some(mode) = overview_mode(&event).filter(|_| cfg!(target_os = "macos")) {
            input.write_all(&data).await?;
            data.clear();
            let mut cmd = tokio::process::Command::new("/usr/bin/open");
            cmd.env_clear()
                .args(["-n", "-g", "/System/Applications/Mission Control.app", "--args", mode])
                .kill_on_drop(true);
            if matches!(timeout(Duration::from_secs(2), cmd.status()).await, Ok(Ok(status)) if status.success()) {
                continue;
            }
        }
        serde_json::to_writer(&mut data, &event)?;
        data.push(b'\n');
    }
    input.write_all(&data).await
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/live", get(screen).post(control))
        .layer(DefaultBodyLimit::max(3 * clipboard::LIMIT + 1024))
}

async fn screen(State(s): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&s, &headers).await else {
        return to_login();
    };
    let body = format!(
        include_str!("page.html"),
        csrf = esc(&session.csrf),
        start_hidden = if session.fresh { "" } else { "hidden" },
        verify_hidden = if session.fresh { "hidden" } else { "" },
        back = icons::BACK,
        screen = icons::SCREEN,
        keyboard = icons::KEYBOARD,
        clipboard = icons::CLIPBOARD,
    );
    page::Document::new(StatusCode::OK, "Screen · Orbit")
        .class("is-live")
        .script(page::Script::Live)
        .render(&body)
}

// LaunchServices attributes screen and input consent to Orbit Live.app.
// Only the current user can reach these FIFOs. Remove their names once connected.
#[cfg(target_os = "macos")]
async fn helper() -> Result<
    (
        tokio::process::Child,
        tokio::net::unix::pipe::Sender,
        tokio::fs::File,
        (tempfile::TempDir, std::fs::File),
    ),
    &'static str,
> {
    use std::{path::PathBuf, process::Stdio};
    use tokio::net::unix::pipe::Sender;
    use tokio::process::Command;
    let app = PathBuf::from(std::env::var_os("HOME").ok_or("No home directory.")?).join("Applications/Orbit Live.app");
    if !app.is_dir() {
        return Err("Run make live-install on the Mac first.");
    }
    let err = "Could not create private Live pipes.";
    let dir = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .map_err(|_| err)?;
    let tx = dir.path().join("commands");
    let rx = dir.path().join("frames");
    if !Command::new("/usr/bin/mkfifo")
        .arg(&tx)
        .arg(&rx)
        .env_clear()
        .status()
        .await
        .map_err(|_| err)?
        .success()
    {
        return Err(err);
    }
    let pipe = |path| std::fs::OpenOptions::new().read(true).write(true).open(path);
    let input = Sender::from_file(pipe(&tx).map_err(|_| err)?).map_err(|_| err)?;
    // Drain large screen frames with blocking FIFO reads on the I/O pool.
    // The temporary writer keeps the read end open until the app connects.
    let guard = pipe(&rx).map_err(|_| err)?;
    let output = tokio::fs::File::from_std(std::fs::File::open(&rx).map_err(|_| err)?);
    let mut cmd = Command::new("/usr/bin/open");
    cmd.args(["-W", "-n", "-g", "--stdin"])
        .arg(tx)
        .arg("--stdout")
        .arg(rx)
        .arg(app)
        .args(["--args", "serve"]);
    cmd.env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in ["HOME", "USER", "TMPDIR", "LANG"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Ok((
        cmd.spawn().map_err(|_| "Could not open Orbit Live.")?,
        input,
        output,
        (dir, guard),
    ))
}

#[cfg(not(target_os = "macos"))]
async fn helper() -> Result<
    (
        tokio::process::Child,
        tokio::process::ChildStdin,
        tokio::process::ChildStdout,
        (tempfile::TempDir, std::fs::File),
    ),
    &'static str,
> {
    Err("Orbit Live requires macOS.")
}

async fn start(s: &Arc<AppState>, owner: Uuid) -> Result<Uuid, &'static str> {
    let mut slot = s.live.0.lock().await;
    if slot.is_some() {
        return Err("Another live session is open. End it on the Mac or the connected device.");
    }
    let (mut child, mut input, output, startup) = helper().await?;
    let mut output = BufReader::new(output);
    let mut status = String::new();
    timeout(Duration::from_secs(6), output.read_line(&mut status))
        .await
        .map_err(|_| "Mac helper timed out.")?
        .map_err(|_| "Mac helper failed.")?;
    drop(startup);
    if status.contains("unlocked=false") {
        return Err("Unlock the Mac and keep its display awake.");
    }
    if status.contains("screen=false") {
        return Err("Enable Screen & System Audio Recording for Orbit Live on your Mac.");
    }
    if status.contains("input=false") {
        return Err("Enable Accessibility for Orbit Live on your Mac.");
    }
    if status.trim() != "screen=true input=true unlocked=true" {
        return Err("Open Orbit Live on your Mac to check permissions.");
    }
    let id = Uuid::new_v4();
    let (frames, rx) = watch::channel((0u64, Bytes::new()));
    let (commands, mut actions) = mpsc::channel::<Vec<Input>>(16);
    let (stop, stopping) = oneshot::channel();
    *slot = Some(Lease {
        stop: Some(stop),
        owner,
        id,
        started: Instant::now(),
        heartbeat: Instant::now(),
        frames: rx,
        commands,
        last_input: 0,
        clipboard: Default::default(),
    });
    let weak = Arc::downgrade(s);
    tokio::spawn(async move {
        let capture = async {
            let mut seq = 0u64;
            while let Ok(len) = output.read_u32().await {
                if !(4..=MAX_FRAME).contains(&(len as usize)) {
                    break;
                }
                let mut buf = vec![0; len as usize];
                if output.read_exact(&mut buf).await.is_err() || !buf.starts_with(&[255, 216]) {
                    break;
                }
                if frames.borrow().1.as_ref() == buf.as_slice() {
                    continue;
                }
                seq += 1;
                if frames.send((seq, Bytes::from(buf))).is_err() {
                    break;
                }
            }
        };
        let forward = async {
            while let Some(events) = actions.recv().await {
                if forward_inputs(&mut input, events).await.is_err() {
                    break;
                }
            }
        };
        let expiry = async {
            // A heartbeat only extends the idle deadline. Recheck it when the
            // previous deadline arrives, without waking up for every frame.
            loop {
                let deadline = {
                    let Some(state) = weak.upgrade() else { break };
                    let slot = state.live.0.lock().await;
                    let Some(lease) = slot.as_ref().filter(|l| l.id == id) else {
                        break;
                    };
                    lease.deadline()
                };
                if deadline <= Instant::now() {
                    break;
                }
                tokio::time::sleep_until(deadline.into()).await;
            }
        };
        let ack = tokio::select! {
            biased;
            stop = stopping => stop.ok(),
            _ = expiry => None,
            _ = child.wait() => None,
            _ = forward => None,
            _ = capture => None,
        };
        // Signal EOF immediately. Discard queued input and release outstanding
        // frame requests before waiting for LaunchServices (open -W).
        drop(input);
        drop(actions);
        drop(frames);
        drop(output);
        // End has its own HTTP timeout. Keep the slot reserved even if that
        // request times out while the Mac is still shutting down.
        let Ok(status) = child.wait().await else {
            tracing::error!("Live shutdown could not be confirmed. Keeping the session slot reserved.");
            return;
        };
        if let Some(state) = weak.upgrade() {
            let mut slot = state.live.0.lock().await;
            if slot.as_ref().is_some_and(|l| l.id == id) {
                slot.take();
            }
        }
        if let Some(ack) = ack {
            let _ = ack.send(status.success());
        }
    });
    Ok(id)
}

async fn control(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, f) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    if !security::local(&headers) && (!s.has_https() || headers.contains_key("x-orbit-remote")) {
        return (StatusCode::FORBIDDEN, "Use Orbit’s private HTTPS address.").into_response();
    }
    let action = f.get("action").map(String::as_str).unwrap_or_default();
    if action != "clip-write" && body.len() > 16384 {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    if action == "start" {
        if !session.fresh {
            return (
                StatusCode::FORBIDDEN,
                [("x-orbit-verify", "live")],
                "Verify your identity and return to Live within five minutes.",
            )
                .into_response();
        }
        return match start(&s, session.id).await {
            Ok(id) => ([(header::CACHE_CONTROL, "no-store")], Json(json!({"id":id}))).into_response(),
            Err(msg) => (StatusCode::CONFLICT, msg).into_response(),
        };
    }
    let Some(id) = f.get("id").and_then(|v| Uuid::parse_str(v).ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if action == "clip-read" || action == "clip-write" {
        let text = if action == "clip-write" {
            Some(f.get("text").map_or("", String::as_str))
        } else {
            None
        };
        return clipboard::handle(&s, session.id, id, text).await;
    }
    let mut slot = s.live.0.lock().await;
    let Some(lease) = slot.as_mut().filter(|l| l.matches(session.id, id)) else {
        return (StatusCode::GONE, "Live session ended.").into_response();
    };
    match action {
        "end" => {
            let (ack, done) = oneshot::channel();
            let stop = lease.stop.take().expect("validated live lease");
            drop(slot);
            if stop.send(ack).is_ok() && matches!(timeout(Duration::from_secs(3), done).await, Ok(Ok(true))) {
                StatusCode::NO_CONTENT.into_response()
            } else {
                (StatusCode::SERVICE_UNAVAILABLE, "Could not confirm Mac shutdown.").into_response()
            }
        }
        "frame" => {
            lease.heartbeat = Instant::now();
            let mut frames = lease.frames.clone();
            drop(slot);
            let after = f.get("after").and_then(|v| v.parse().ok()).unwrap_or(0u64);
            let (seq, jpeg) = match timeout(Duration::from_secs(3), frames.wait_for(|(n, _)| *n > after)).await {
                Ok(Ok(frame)) => frame.clone(),
                Ok(Err(_)) => return StatusCode::GONE.into_response(),
                Err(_) => return StatusCode::NO_CONTENT.into_response(),
            };
            if !s
                .live
                .0
                .lock()
                .await
                .as_ref()
                .is_some_and(|l| l.matches(session.id, id))
            {
                return StatusCode::GONE.into_response();
            }
            (
                [
                    (header::CONTENT_TYPE, "image/jpeg".to_string()),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (header::HeaderName::from_static("x-orbit-frame"), seq.to_string()),
                ],
                jpeg,
            )
                .into_response()
        }
        "input" => {
            let seq = f.get("seq").and_then(|v| v.parse().ok()).unwrap_or(0u64);
            if seq <= lease.last_input || lease.frames.borrow().0 == 0 {
                return StatusCode::CONFLICT.into_response();
            }
            let Some(events) = f.get("events").and_then(|v| serde_json::from_str::<Vec<Input>>(v).ok()) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            if events.is_empty() || events.len() > 32 || !events.iter().all(Input::valid) {
                return StatusCode::BAD_REQUEST.into_response();
            }
            if lease.commands.try_send(events).is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            lease.last_input = seq;
            StatusCode::NO_CONTENT.into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_vertical_control_arrows_open_overviews() {
        let key = |k: &str, mods: &[&str]| Input::Key {
            key: k.into(),
            modifiers: mods.iter().map(|s| s.to_string()).collect(),
        };
        assert_eq!(overview_mode(&key("Down", &["ctrl"])), Some("2"));
        assert_eq!(overview_mode(&key("Up", &["ctrl"])), Some("0"));
        assert_eq!(overview_mode(&key("Right", &["ctrl"])), None);
        assert_eq!(overview_mode(&key("Down", &[])), None);
        assert_eq!(overview_mode(&key("Down", &["cmd"])), None);
    }

    #[test]
    fn rejects_unbounded_input() {
        for event in [
            r#"{"kind":"click","x":1.1,"y":0,"count":1}"#,
            r#"{"kind":"scroll","x":0,"y":0,"dx":0,"dy":801}"#,
            r#"{"kind":"key","key":"Enter","modifiers":["unknown"]}"#,
            r#"{"kind":"text","text":"a\nb"}"#,
            r#"{"kind":"down","x":0,"y":0,"extra":1}"#,
        ] {
            assert!(!serde_json::from_str::<Input>(event).is_ok_and(|input| input.valid()));
        }
    }

    #[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
    #[ignore = "requires PostgreSQL"]
    async fn owner_only_frame_and_input(pool: sqlx::PgPool) {
        let s = Arc::new(AppState::new(
            pool,
            Uuid::nil(),
            "owner".into(),
            "https://localhost",
            None,
        ));
        let browser = || async {
            let value = security::create(&s, &HeaderMap::new(), false, "Test", None)
                .await
                .unwrap()
                .0;
            let session = s.ui.get(&value, &s.owner_key).await.unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, format!("orbit_ui={value}").parse().unwrap());
            headers.insert(header::HOST, "localhost".parse().unwrap());
            (session, headers)
        };
        let (session, h) = browser().await;
        let (other, h2) = browser().await;
        let id = Uuid::new_v4();
        let (_tx, frames) = watch::channel((1u64, Bytes::from_static(&[255, 216, 255, 217])));
        let (commands, mut rx) = mpsc::channel(2);
        let (stop, stopping) = oneshot::channel();
        *s.live.0.lock().await = Some(Lease {
            stop: Some(stop),
            owner: session.id,
            id,
            started: Instant::now(),
            heartbeat: Instant::now(),
            frames,
            commands,
            last_input: 0,
            clipboard: Default::default(),
        });
        let send = |headers: &HeaderMap, csrf: &str, action: &str| {
            control(
                State(s.clone()),
                headers.clone(),
                RawForm(format!("csrf={csrf}&id={id}&action={action}").into()),
            )
        };
        assert_eq!(send(&h, "wrong", "frame").await.status(), StatusCode::FORBIDDEN);
        assert_eq!(send(&h2, &other.csrf, "frame").await.status(), StatusCode::GONE);
        let post = |action: &str| send(&h, &session.csrf, action);
        assert_eq!(post("start").await.status(), StatusCode::CONFLICT);
        assert_eq!(send(&h2, &other.csrf, "start").await.status(), StatusCode::CONFLICT);
        for action in ["clip-read", "clip-write"] {
            assert_eq!(send(&h2, &other.csrf, action).await.status(), StatusCode::GONE);
            assert_eq!(send(&h, "bad", action).await.status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(post("clip-write").await.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let busy = s.live.0.lock().await.as_ref().unwrap().clipboard.clone();
        let guard = busy.lock().await;
        assert_eq!(post("clip-read").await.status(), StatusCode::CONFLICT);
        assert_eq!(post("clip-write").await.status(), StatusCode::CONFLICT);
        drop(guard);
        let frame = post("frame").await;
        assert_eq!(frame.headers()[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(frame.headers()["x-orbit-frame"], "1");
        let action = r#"input&seq=1&events=[{"kind":"click","x":0.5,"y":0.25,"count":1}]"#;
        assert_eq!(post(action).await.status(), StatusCode::NO_CONTENT);
        let mut output = Vec::new();
        forward_inputs(&mut output, rx.try_recv().unwrap()).await.unwrap();
        assert!(output.ends_with(b"\n"));
        assert_eq!(post(action).await.status(), StatusCode::CONFLICT);
        let shutdown = async {
            let ack = stopping.await.unwrap();
            assert_eq!(post("start").await.status(), StatusCode::CONFLICT);
            assert_eq!(send(&h2, &other.csrf, "start").await.status(), StatusCode::CONFLICT);
            assert_eq!(post("frame").await.status(), StatusCode::GONE);
            assert_eq!(post("end").await.status(), StatusCode::GONE);
            assert_eq!(post("clip-read").await.status(), StatusCode::GONE);
            assert_eq!(post(action).await.status(), StatusCode::GONE);
            ack.send(true).unwrap();
        };
        let (ended, ()) = tokio::join!(post("end"), shutdown);
        assert_eq!(ended.status(), StatusCode::NO_CONTENT);
        assert_eq!(post("frame").await.status(), StatusCode::GONE);
    }
}
