//! Permission requests from Claude Code background sessions.
//!
//! Orbit starts each session with a `PermissionRequest` hook that posts the request to a private
//! socket and waits. Only a turn Orbit is following answers it. In every other case the hook
//! prints nothing, and Claude Code asks in its own window instead: silence never approves.
use super::*;
use axum::routing::post;
use std::{path::Path, time::Duration};
use tokio::{net::UnixListener, sync::oneshot};

/// A new session can ask before Orbit has learned its ID.
const SETTLE: Duration = Duration::from_secs(10);
/// macOS allows 104 bytes for a socket path, with the terminator.
const PATH_LIMIT: usize = 103;

/// One request, answered with `true` to allow it once.
pub(super) struct Ask {
    pub tool: String,
    pub input: Value,
    pub reply: oneshot::Sender<bool>,
}

#[derive(Default)]
pub(super) struct Gate {
    socket: Option<PathBuf>,
    turns: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Ask>>>>,
}

type Turns = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Ask>>>>;

/// Requests reach the turn for as long as it holds this.
pub(super) struct Pass<'a> {
    gate: &'a Gate,
    thread: String,
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.gate.turns.lock().unwrap().remove(&self.thread);
    }
}

impl Gate {
    /// Listen on a socket that only this user can open. The path is stable because Claude Code
    /// keeps the hook with the session.
    pub fn listen(&mut self, path: PathBuf) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        ensure!(path.as_os_str().len() <= PATH_LIMIT, "Socket path too long");
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let app = router(self.turns.clone());
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                tracing::warn!(%error, "Claude approvals stopped");
            }
        });
        self.socket = Some(path);
        Ok(())
    }

    pub fn admit(&self, thread: &str, turn: mpsc::UnboundedSender<Ask>) -> Pass<'_> {
        self.turns.lock().unwrap().insert(thread.into(), turn);
        Pass {
            gate: self,
            thread: thread.into(),
        }
    }

    /// Claude Code settings that send permission requests here.
    pub fn settings(&self) -> Result<Value> {
        let socket = self
            .socket
            .as_deref()
            .context("Claude approvals are unavailable. Restart Orbit on the Mac.")?;
        Ok(json!({"hooks":{"PermissionRequest":[{"matcher":"*","hooks":[
            {"type":"command","command":command(socket),"timeout":3600}
        ]}]}}))
    }
}

fn command(socket: &Path) -> String {
    let socket = socket.to_string_lossy().replace('\'', r"'\''");
    format!(
        "/usr/bin/curl -q --silent --fail --max-time 3590 --unix-socket '{socket}' \
         --header 'Content-Type: application/json' --data-binary @- http://orbit/permission"
    )
}

fn router(turns: Turns) -> Router {
    Router::new()
        .route("/permission", post(permission))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .with_state(turns)
}

#[derive(Deserialize)]
struct Hook {
    session_id: String,
    tool_name: String,
    tool_input: Value,
}

async fn permission(State(turns): State<Turns>, Json(hook): Json<Hook>) -> Response {
    let find = async {
        loop {
            let turn = turns.lock().unwrap().get(&hook.session_id).cloned();
            if let Some(turn) = turn {
                return turn;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let Ok(turn) = tokio::time::timeout(SETTLE, find).await else {
        return StatusCode::NO_CONTENT.into_response();
    };
    let (reply, answer) = oneshot::channel();
    let ask = Ask {
        tool: hook.tool_name,
        input: hook.tool_input,
        reply,
    };
    if turn.send(ask).is_err() {
        return StatusCode::NO_CONTENT.into_response();
    }
    // Claude Code ends the hook when the request is answered in its own window. That drops
    // `answer`, which tells the turn to withdraw the request.
    let decision = match answer.await {
        Ok(true) => json!({"behavior":"allow"}),
        Ok(false) => json!({"behavior":"deny","message":"Declined in Orbit"}),
        Err(_) => return StatusCode::NO_CONTENT.into_response(),
    };
    Json(json!({"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":decision}})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    async fn hook(command: &str, thread: &str) -> String {
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", command])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let body = json!({"session_id":thread,"tool_name":"Bash","tool_input":{"command":"ls"}});
        let mut input = child.stdin.take().unwrap();
        input.write_all(body.to_string().as_bytes()).await.unwrap();
        drop(input);
        String::from_utf8(child.wait_with_output().await.unwrap().stdout).unwrap()
    }

    #[tokio::test]
    async fn only_an_explicit_answer_decides() {
        let dir = tempfile::tempdir().unwrap();
        let mut gate = Gate::default();
        assert!(gate.settings().is_err());
        gate.listen(dir.path().join("it's.sock")).unwrap();
        let settings = gate.settings().unwrap();
        let command = settings["hooks"]["PermissionRequest"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .to_owned();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let pass = gate.admit("mine", tx);
        for (answer, expected) in [(Some(true), "allow"), (Some(false), "deny"), (None, "")] {
            let (output, ()) = tokio::join!(hook(&command, "mine"), async {
                let ask = rx.recv().await.unwrap();
                assert_eq!((ask.tool.as_str(), &ask.input["command"]), ("Bash", &json!("ls")));
                if let Some(allow) = answer {
                    ask.reply.send(allow).unwrap();
                }
            });
            let decision = serde_json::from_str::<Value>(&output).unwrap_or_default();
            assert_eq!(
                decision["hookSpecificOutput"]["decision"]["behavior"]
                    .as_str()
                    .unwrap_or_default(),
                expected
            );
        }
        drop(pass);
        assert!(gate.turns.lock().unwrap().is_empty());
    }
}
