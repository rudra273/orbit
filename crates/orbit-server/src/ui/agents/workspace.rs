//! Live sessions for the Agents page, and the rules for touching one that is already open.
//!
//! Two processes writing one conversation lose messages, so Orbit never resumes a session that
//! another program holds. What it does instead depends on the provider:
//! - **Codex** accepts a queued message, which the program holding the thread runs itself.
//! - **Claude Code** has no such channel. Orbit ends an idle session in the Claude app first, then
//!   continues the same conversation there. Other windows close only when the owner says so.
//! - **Antigravity** conversations stay with their app. Orbit shows them read-only.
use super::*;
use discover::{Live, Phase, Scan};
use std::time::Duration;

/// Open pages poll every few seconds and share one scan.
const FRESH: Duration = Duration::from_secs(3);

const PROVIDERS: [(Provider, &str); 3] = [
    (Provider::Codex, "codex"),
    (Provider::Claude, "claude"),
    (Provider::Antigravity, "antigravity"),
];

fn row(state: &Registry, provider: Provider, live: &Live) -> Value {
    let project = state
        .projects
        .iter()
        .find(|p| p.enabled && p.allowed.contains(&provider) && live.folders.contains(&p.path));
    let folder = live.folders.first();
    let linked = state
        .chats
        .iter()
        .find(|c| c.provider == provider && c.thread.as_deref() == Some(&live.thread));
    json!({
        "thread":live.thread,"title":live.title,"phase":live.phase,"detail":live.detail,"host":live.host,
        "direct":direct(provider, live),"since":live.since,"updated":live.updated,"linked":linked.map(|c| c.id),
        "project":project.map(|p| p.name.clone()).or_else(|| folder.map(|f| project_label(f))),
        "path":project.map(|p| &p.path),"available":project.is_some(),
    })
}

/// Whether a message can be sent to this open session without asking the owner first.
fn direct(provider: Provider, live: &Live) -> bool {
    match provider {
        Provider::Codex => true,
        Provider::Claude => live.yields && live.phase == Phase::Idle,
        Provider::Antigravity => false,
    }
}

fn overview(state: &Registry, scan: &Scan) -> Value {
    let mut providers = serde_json::Map::new();
    for (provider, key) in PROVIDERS {
        let sessions = scan.of(provider).map(|all| {
            all.iter()
                .filter(|l| state.external(provider, l))
                .map(|l| row(state, provider, l))
                .collect::<Vec<_>>()
        });
        providers.insert(
            key.into(),
            json!({"ok":sessions.is_some(),"sessions":sessions.unwrap_or_default()}),
        );
    }
    json!({"at":scan.at,"providers":providers})
}

/// The program holding this conversation, if any.
fn holder<'a>(state: &Registry, scan: &'a Scan, chat: &Chat) -> Option<&'a Live> {
    scan.of(chat.provider)?
        .iter()
        .find(|l| chat.thread.as_deref() == Some(&l.thread) && state.external(chat.provider, l))
}

pub(super) async fn live(State(s): State<Arc<AppState>>, headers: HeaderMap, Query(view): Query<View>) -> Response {
    if signed_in(&s, &headers).await.is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let scan = s.agents.scan(FRESH).await;
    if let Some(id) = view.id
        && let Err(error) = history::sync(&s.agents, id).await
    {
        tracing::debug!(%error, "Could not refresh a conversation from the Mac");
    }
    let state = s.agents.state.lock().unwrap();
    let mut data = overview(&state, &scan);
    if let Some(chat) = state.chats.iter().find(|c| Some(c.id) == view.id) {
        data["here"] = json!(holder(&state, &scan, chat).map(|l| row(&state, chat.provider, l)));
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

fn chosen(state: &Registry, fields: &super::super::Form) -> Result<Option<Chat>> {
    let Some(id) = fields.get("id").filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    let chat = state
        .chats
        .iter()
        .find(|c| c.id.to_string() == *id)
        .context("Conversation unavailable")?;
    history::permitted(state, chat)?;
    Ok(Some(chat.clone()))
}

/// Start a turn, unless the conversation is open elsewhere.
pub(super) async fn send(s: &Arc<AppState>, fields: &super::super::Form, images: Images) -> Result<Value> {
    let chat = chosen(&s.agents.state.lock().unwrap(), fields)?;
    if let Some(chat) = chat.filter(|c| c.thread.is_some()) {
        let scan = s.agents.scan(Duration::ZERO).await;
        // Codex refuses a second writer by itself. Claude Code silently drops one side's messages.
        ensure!(
            chat.provider != Provider::Claude
                || scan.claude.is_some()
                || !s.agents.home.join(".claude/sessions").is_dir(),
            "Could not check whether this session is open on the Mac. Try again."
        );
        let open = holder(&s.agents.state.lock().unwrap(), &scan, &chat).cloned();
        if let Some(open) = open {
            return match chat.provider {
                Provider::Codex => deliver(&chat, fields, images).await,
                Provider::Claude => {
                    ensure!(
                        open.phase == Phase::Idle,
                        "This session is busy in {}. Wait for it to finish, or stop it first.",
                        open.host
                    );
                    ensure!(
                        direct(chat.provider, &open),
                        "This session is open in {}. Choose Continue here first.",
                        open.host
                    );
                    end(s, &chat, &open).await?;
                    launch_turn(s, fields, images)
                }
                Provider::Antigravity => anyhow::bail!("This conversation is open in {}.", open.host),
            };
        }
    }
    launch_turn(s, fields, images)
}

/// Queue a message on a thread that another program holds. That program runs the turn under the
/// permissions chosen there.
async fn deliver(chat: &Chat, fields: &super::super::Form, mut images: Images) -> Result<Value> {
    let prompt = fields.get("prompt").context("Enter a task")?.trim();
    ensure!(!prompt.is_empty() && prompt.len() <= 16000, "Enter a task up to 16 KB.");
    let input = images.blocks(Provider::Codex, prompt);
    let queue = async {
        let mut rpc = history::Rpc::start(chat, true).await?;
        let params = json!({"threadId":chat.thread,"clientUserMessageId":Uuid::new_v4(),"input":input});
        let result = rpc.call(2, "thread/queue/add", params, |_| {}).await;
        rpc.close().await;
        result
    };
    let result = tokio::time::timeout(Duration::from_secs(12), queue)
        .await
        .context("Codex took too long. Check the session before sending again.")?
        .context("Codex could not queue this message. Update Codex on the Mac, or reply there.")?;
    images.handed_off();
    ensure!(
        result["queuedSubmission"]["id"].is_string(),
        "Codex did not confirm the message. Check the session before sending again."
    );
    Ok(json!({"id":chat.id,"delivered":true}))
}

pub(super) async fn release(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (_, fields) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    match close(&s, &fields).await {
        Ok(()) => Json(json!({})).into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

/// End the Claude Code process holding a conversation. The transcript stays, so Orbit or the
/// original program can resume it.
async fn close(s: &Arc<AppState>, fields: &super::super::Form) -> Result<()> {
    let chat = chosen(&s.agents.state.lock().unwrap(), fields)?.context("Choose a conversation")?;
    ensure!(
        chat.provider == Provider::Claude,
        "Only Claude Code sessions can be closed from here."
    );
    let scan = s.agents.scan(Duration::ZERO).await;
    let open = holder(&s.agents.state.lock().unwrap(), &scan, &chat).cloned();
    let open = open.context("This session is no longer open on the Mac.")?;
    // The owner confirmed what the page showed. Closing an idle session is harmless; ending work is not.
    ensure!(
        (open.phase == Phase::Idle) == fields.get("phase").is_some_and(|p| p == "idle"),
        "The session changed. Review it before closing."
    );
    end(s, &chat, &open).await
}

async fn end(s: &Arc<AppState>, chat: &Chat, open: &Live) -> Result<()> {
    if open.background {
        return background::end(&s.agents, &chat.project, &open.thread).await;
    }
    let pid = open.pid.to_string();
    // The helper refuses system processes and Orbit's own ancestors.
    let identity = super::super::mac::run_helper(&["identity", &pid])
        .await
        .context("macOS does not allow Orbit to close this session. Close it on the Mac.")?;
    let identity = String::from_utf8_lossy(&identity).trim().to_owned();
    ensure!(
        super::super::activity::unprotected(s, &identity),
        "A service protection covers this process. Review Activity."
    );
    // The PID could have been reused since the scan, so match the session to it once more.
    let again = s.agents.scan(Duration::ZERO).await;
    ensure!(
        again
            .of(Provider::Claude)
            .is_some_and(|all| all.iter().any(|l| l.pid == open.pid && l.thread == open.thread)),
        "This session is no longer open on the Mac."
    );
    super::super::mac::run_helper(&["stop", &pid, &identity])
        .await
        .context("macOS could not close this session. Close it on the Mac.")?;
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let scan = s.agents.scan(Duration::ZERO).await;
        if scan.claude.is_some() && holder(&s.agents.state.lock().unwrap(), &scan, chat).is_none() {
            return Ok(());
        }
    }
    anyhow::bail!("The session is still closing on the Mac. Try again shortly.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_check_is_not_reported_as_no_sessions() {
        let data = overview(
            &Registry::default(),
            &Scan {
                codex: Some(vec![]),
                ..Default::default()
            },
        );
        assert_eq!(data["providers"]["codex"]["ok"], true);
        assert_eq!(data["providers"]["claude"]["ok"], false);
    }

    /// Prints counts only, never titles.
    #[tokio::test]
    #[ignore = "reads the live sessions of this Mac"]
    async fn local_live_sessions() {
        let agents = Agents {
            home: PathBuf::from(std::env::var_os("HOME").unwrap()),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let scan = agents.scan(FRESH).await;
        for (provider, key) in PROVIDERS {
            let rows = scan.of(provider).expect("provider state is readable");
            let phases: Vec<_> = rows.iter().map(|l| (l.phase, &l.host)).collect();
            eprintln!("{key}: {phases:?}");
        }
        eprintln!("scan took {:?}", start.elapsed());
    }
}
