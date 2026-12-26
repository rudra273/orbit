//! Find agent sessions that other programs on this Mac hold open.
//!
//! A session is listed only when a live process proves it, never from saved status alone:
//! - **Claude Code** registers each process in `~/.claude/sessions`. The PID and its start time must match.
//! - **Codex** holds a writer lock per open thread. The rollout file tells whether a turn is unfinished.
//! - **Antigravity** holds a presence lock per open conversation. Its database keeps stale statuses.
//!
//! Reading is passive: nothing here takes a lock, starts an agent or changes provider files.
use super::*;
use chrono::{DateTime, Local, Utc};
use std::{
    fs::File,
    io::{BufRead, Read, Seek, SeekFrom},
    path::Path,
    process::Stdio,
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::process::Command;

/// Escape a file path inside an SQLite URI.
const PATH: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'/');
/// Enough for the closing records of a long turn, without reading whole transcripts.
const TAIL: u64 = 4 * 1024 * 1024;
const ANTIGRAVITY_APPS: [(&str, &str); 3] = [
    ("antigravity", "Antigravity desktop"),
    ("antigravity-ide", "Antigravity IDE"),
    ("antigravity-cli", "Terminal"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
    /// A turn is in progress.
    Working,
    /// The turn is blocked on the owner.
    Waiting,
    /// Open with only background work pending.
    Background,
    /// Open, with no turn in progress.
    Idle,
}

#[derive(Clone, Debug)]
pub(super) struct Live {
    pub thread: String,
    pub title: String,
    pub folders: Vec<PathBuf>,
    pub phase: Phase,
    /// What a waiting session needs, when the provider says.
    pub detail: Option<String>,
    /// The program holding the session.
    pub host: String,
    pub since: i64,
    pub updated: i64,
    pub pid: i32,
    parent: i32,
    /// A Claude Code background session, which `claude stop` ends.
    pub background: bool,
    /// Whether a message from Orbit can go straight here once the session is idle. A terminal
    /// or editor window is somebody's open window, so closing one needs the owner's word.
    pub yields: bool,
}

/// `None` means the check failed. That is different from finding no sessions.
#[derive(Default)]
pub(super) struct Scan {
    pub at: i64,
    pub codex: Option<Vec<Live>>,
    pub claude: Option<Vec<Live>>,
    pub antigravity: Option<Vec<Live>>,
}

impl Scan {
    pub fn of(&self, provider: Provider) -> Option<&Vec<Live>> {
        match provider {
            Provider::Codex => self.codex.as_ref(),
            Provider::Claude => self.claude.as_ref(),
            Provider::Antigravity => self.antigravity.as_ref(),
        }
    }
}

/// The latest scan, shared by all readers. `None` until the first one.
pub(super) type Cache = tokio::sync::Mutex<Option<(Instant, u64, Arc<Scan>)>>;

impl Agents {
    /// Reuse a scan younger than `age`, unless an Orbit turn has ended since it began.
    pub(super) async fn scan(&self, age: Duration) -> Arc<Scan> {
        let mut cache = self.live.lock().await;
        let ended = self.ended.load(std::sync::atomic::Ordering::Relaxed);
        if let Some((at, epoch, scan)) = &*cache
            && *epoch == ended
            && at.elapsed() < age
        {
            return scan.clone();
        }
        let scan = Arc::new(scan(&self.home).await);
        *cache = Some((Instant::now(), ended, scan.clone()));
        scan
    }
}

impl Registry {
    /// Leave out sessions run by Orbit's own turns, which it tracks directly.
    pub(super) fn external(&self, provider: Provider, live: &Live) -> bool {
        let owned = self
            .active
            .values()
            .filter_map(|a| a.root.as_ref())
            .any(|(pid, _)| *pid == live.pid || *pid == live.parent);
        !owned
            && !self.chats.iter().any(|c| {
                c.provider == provider && c.thread.as_deref() == Some(&live.thread) && self.active.contains_key(&c.run)
            })
    }
}

struct Process {
    parent: i32,
    /// Start time in UTC, as `ps` prints it.
    started: String,
    path: String,
}

async fn scan(home: &Path) -> Scan {
    let codex_dir = codex_home(home);
    let locks = codex_dir.join("thread-writer-locks");
    let presence = ANTIGRAVITY_APPS.map(|(app, _)| home.join(".gemini").join(app).join("presence"));
    let sessions = registrations(&home.join(".claude/sessions"));
    let (codex, a, b, c) = tokio::join!(
        holders(&locks),
        holders(&presence[0]),
        holders(&presence[1]),
        holders(&presence[2])
    );
    let agy = [a, b, c];
    let mut pids: Vec<i32> = codex.iter().flatten().map(|h| h.0).collect();
    pids.extend(agy.iter().flatten().flatten().map(|h| h.0));
    pids.extend(sessions.iter().flatten().filter_map(pid));
    pids.sort_unstable();
    pids.dedup();
    let Ok(processes) = processes(&pids).await else {
        return Scan {
            at: Utc::now().timestamp(),
            ..Default::default()
        };
    };
    let antigravity = antigravity(home, agy, &processes).await;
    let home = home.to_owned();
    let (codex, claude) = tokio::task::spawn_blocking(move || {
        (
            codex.map(|held| codex_threads(&codex_dir, &held, &processes)),
            sessions.map(|rows| {
                rows.iter()
                    .filter_map(|row| claude_session(&home, row, &processes))
                    .collect()
            }),
        )
    })
    .await
    .unwrap_or_default();
    Scan {
        at: Utc::now().timestamp(),
        codex,
        claude,
        antigravity,
    }
}

fn codex_home(home: &Path) -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
}

/// Processes holding `<uuid>.lock` files in `dir`. Lock files outlive their sessions, so
/// their existence means nothing: only an open handle counts.
async fn holders(dir: &Path) -> Option<Vec<(i32, String)>> {
    if !dir.is_dir() {
        return None;
    }
    let tool = if Path::new("/usr/sbin/lsof").is_file() {
        "/usr/sbin/lsof"
    } else {
        "lsof"
    };
    let mut command = Command::new(tool);
    command.args(["-nP", "-Fpn", "+D"]).arg(dir);
    let output = run(command).await.ok()?;
    // lsof exits with 1 both when nothing is open and when it fails.
    if output.stdout.is_empty() && !output.stderr.is_empty() {
        return None;
    }
    Some(parse_holders(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_holders(text: &str) -> Vec<(i32, String)> {
    let mut pid = 0;
    let mut found = vec![];
    for line in text.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse().unwrap_or(0);
        } else if let Some(path) = line.strip_prefix('n')
            && pid > 0
            && let Some(id) = path.rsplit('/').next().and_then(|n| n.strip_suffix(".lock"))
            && Uuid::parse_str(id).is_ok()
            && !found.iter().any(|(p, i)| *p == pid && i == id)
        {
            found.push((pid, id.to_owned()));
        }
    }
    found
}

async fn run(mut command: Command) -> Result<std::process::Output> {
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    Ok(tokio::time::timeout(Duration::from_secs(5), command.output()).await??)
}

async fn processes(pids: &[i32]) -> Result<HashMap<i32, Process>> {
    if pids.is_empty() {
        return Ok(HashMap::new());
    }
    let list = pids.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
    let mut command = Command::new("/bin/ps");
    command.args(["-o", "pid=,ppid=,lstart=,comm=", "-p", &list]);
    let output = run(command).await?;
    Ok(parse_processes(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_processes(text: &str) -> HashMap<i32, Process> {
    text.lines()
        .filter_map(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            Some((
                words.first()?.parse().ok()?,
                Process {
                    parent: words.get(1)?.parse().ok()?,
                    started: words.get(2..7)?.join(" "),
                    path: words.get(7..)?.join(" "),
                },
            ))
        })
        .collect()
}

pub(super) fn modified(path: &Path) -> Option<i64> {
    let time = path.metadata().ok()?.modified().ok()?;
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

/// The last `size` bytes, starting at a whole line, and whether anything was left out.
pub(super) fn tail(path: &Path, size: u64) -> Result<(String, bool)> {
    let mut file = File::open(path)?;
    let skip = file.metadata()?.len().saturating_sub(size);
    file.seek(SeekFrom::Start(skip))?;
    let mut bytes = vec![];
    file.take(size).read_to_end(&mut bytes)?;
    if skip > 0 {
        let start = bytes.iter().position(|b| *b == b'\n').map_or(bytes.len(), |i| i + 1);
        bytes.drain(..start);
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), skip > 0))
}

// --- Claude Code ------------------------------------------------------------------------------

/// The process Claude Code registered for a conversation, if it is still alive.
pub(super) async fn claude_process(home: &Path, thread: &str) -> Result<Option<Live>> {
    let rows = registrations(&home.join(".claude/sessions")).unwrap_or_default();
    let rows: Vec<_> = rows.into_iter().filter(|r| r["sessionId"] == thread).collect();
    let processes = processes(&rows.iter().filter_map(pid).collect::<Vec<_>>()).await?;
    Ok(rows.iter().find_map(|row| claude_live(home, row, &processes)))
}

/// The full ID of a background session just started under this short one.
pub(super) fn claude_thread(home: &Path, short: &str) -> Option<String> {
    registrations(&home.join(".claude/sessions"))?
        .iter()
        .filter(|r| r["kind"] == "bg")
        .filter_map(|r| r["sessionId"].as_str())
        .find(|id| id.starts_with(short) && Uuid::parse_str(id).is_ok())
        .map(str::to_owned)
}

/// Registry records. The `.key` files beside them hold credentials and are never opened.
fn registrations(dir: &Path) -> Option<Vec<Value>> {
    let rows = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
        .collect();
    Some(rows)
}

fn pid(row: &Value) -> Option<i32> {
    row["pid"].as_i64()?.try_into().ok().filter(|p| *p > 0)
}

pub(super) fn claude_transcript(home: &Path, project: &Path, thread: &str) -> PathBuf {
    let slug: String = project
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    home.join(".claude/projects").join(slug).join(format!("{thread}.jsonl"))
}

/// A registered session with a saved conversation. A new one has no transcript yet.
fn claude_session(home: &Path, row: &Value, processes: &HashMap<i32, Process>) -> Option<Live> {
    claude_live(home, row, processes).filter(|live| live.updated > 0)
}

fn claude_live(home: &Path, row: &Value, processes: &HashMap<i32, Process>) -> Option<Live> {
    let pid = pid(row)?;
    let process = processes.get(&pid)?;
    let started = row["procStart"]
        .as_str()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // A reused PID or a pre-warmed process without a conversation is not a session.
    if started != process.started || row["spare"] == true {
        return None;
    }
    let thread = row["sessionId"].as_str().filter(|id| Uuid::parse_str(id).is_ok())?;
    let project = PathBuf::from(row["cwd"].as_str()?);
    let transcript = claude_transcript(home, &project, thread);
    let seconds = |key: &str| row[key].as_i64().map(|ms| ms / 1000);
    let changed = modified(&transcript).unwrap_or_default();
    let phase = match row["status"].as_str()? {
        "busy" => Phase::Working,
        "waiting" | "blocked" => Phase::Waiting,
        _ => Phase::Idle,
    };
    let background = row["kind"] == "bg";
    let host = match row["entrypoint"].as_str().unwrap_or("cli") {
        _ if background => "Claude background",
        "claude-desktop" => "Claude desktop",
        "claude-vscode" => "VS Code",
        kind if kind.starts_with("sdk") => "Script",
        _ => "Terminal",
    };
    Some(Live {
        thread: thread.into(),
        title: row["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .unwrap_or("Claude Code session")
            .into(),
        folders: vec![project],
        phase,
        detail: row["waitingFor"]
            .as_str()
            .filter(|_| phase == Phase::Waiting)
            .map(str::to_owned),
        host: host.into(),
        yields: background || host == "Claude desktop",
        background,
        since: seconds("statusUpdatedAt")
            .or_else(|| seconds("startedAt"))
            .unwrap_or(changed),
        updated: changed,
        pid,
        parent: process.parent,
    })
}

// --- Codex ------------------------------------------------------------------------------------

/// Thread IDs are UUIDv7, and rollouts are filed under the local date of creation.
pub(super) fn rollout(codex: &Path, thread: &str) -> Option<PathBuf> {
    let (seconds, _) = Uuid::parse_str(thread).ok()?.get_timestamp()?.to_unix();
    let created = DateTime::<Utc>::from_timestamp(seconds as i64, 0)?.with_timezone(&Local);
    let suffix = format!("-{thread}.jsonl");
    [0, -1, 1].into_iter().find_map(|day| {
        let date = created + chrono::Duration::days(day);
        std::fs::read_dir(codex.join("sessions").join(date.format("%Y/%m/%d").to_string()))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().ends_with(&suffix))
    })
}

pub(super) fn codex_rollout(home: &Path, thread: &str) -> Option<PathBuf> {
    rollout(&codex_home(home), thread)
}

/// Whether the last turn is unfinished, and when it began. Another app-server reports such a
/// turn as "interrupted", so the rollout is the only outside evidence of progress.
fn unfinished(path: &Path) -> Option<(bool, i64)> {
    let (text, partial) = tail(path, TAIL).ok()?;
    for line in text.lines().rev() {
        if !["\"task_started\"", "\"task_complete\"", "\"turn_aborted\""]
            .iter()
            .any(|kind| line.contains(kind))
        {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if row["type"] != "event_msg" {
            continue;
        }
        match row["payload"]["type"].as_str() {
            Some("task_started") => return Some((true, row["payload"]["started_at"].as_i64().unwrap_or_default())),
            Some("task_complete" | "turn_aborted") => return Some((false, 0)),
            _ => {}
        }
    }
    // Every turn ends with a record, so a tail without one lies inside a long turn.
    Some((partial, 0))
}

fn codex_threads(codex: &Path, held: &[(i32, String)], processes: &HashMap<i32, Process>) -> Vec<Live> {
    let mut names = HashMap::new();
    if !held.is_empty()
        && let Ok(text) = std::fs::read_to_string(codex.join("session_index.jsonl"))
    {
        for row in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            if let (Some(id), Some(name)) = (row["id"].as_str(), row["thread_name"].as_str()) {
                names.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    held.iter()
        .filter_map(|(pid, thread)| {
            let process = processes.get(pid)?;
            let path = rollout(codex, thread)?;
            let mut first = String::new();
            std::io::BufReader::new(File::open(&path).ok()?.take(1024 * 1024))
                .read_line(&mut first)
                .ok()?;
            let meta: Value = serde_json::from_str(&first).ok()?;
            let meta = &meta["payload"];
            // Object sources are helpers of another thread, not conversations of their own.
            if meta["source"].is_object() {
                return None;
            }
            let (working, started) = unfinished(&path)?;
            let updated = modified(&path)?;
            let host = if process.path.contains("/ChatGPT.app/") || process.path.contains("/Codex.app/") {
                "Codex desktop"
            } else if process.path.contains("/extensions/") {
                "Editor extension"
            } else {
                "Terminal"
            };
            Some(Live {
                thread: thread.clone(),
                title: names.get(thread).cloned().unwrap_or_else(|| "Codex session".into()),
                folders: vec![PathBuf::from(meta["cwd"].as_str()?)],
                phase: if working { Phase::Working } else { Phase::Idle },
                detail: None,
                host: host.into(),
                since: if started > 0 { started } else { updated },
                updated,
                pid: *pid,
                parent: process.parent,
                background: false,
                yields: false,
            })
        })
        .collect()
}

// --- Antigravity ------------------------------------------------------------------------------

/// A row of an Antigravity app's own conversation index.
#[derive(Clone)]
pub(super) struct Conversation {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub folders: Vec<PathBuf>,
    pub updated: i64,
    /// Belongs to the desktop app or IDE, whose conversations the CLI refuses to load.
    pub desktop: bool,
    app: &'static str,
    running: bool,
    background: bool,
    prompted: i64,
}

fn moment(value: &Value) -> i64 {
    value
        .as_str()
        .and_then(|v| DateTime::parse_from_str(v, "%Y-%m-%d %H:%M:%S%.f%:z").ok())
        .map_or(0, |v| v.timestamp().max(0))
}

fn folder(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    Some(
        percent_encoding::percent_decode_str(path)
            .decode_utf8()
            .ok()?
            .into_owned()
            .into(),
    )
}

async fn conversations(home: &Path, app: &'static str) -> Result<Vec<Conversation>> {
    let file = home.join(".gemini").join(app).join("conversation_summaries.db");
    ensure!(file.is_file(), "No Antigravity index");
    let wal = file.with_extension("db-wal");
    // SQLite cannot open a closed WAL database read-only unless told that nothing will change it.
    let mode = if wal.metadata().is_ok_and(|m| m.len() > 0) {
        "mode=ro"
    } else {
        "immutable=1"
    };
    let path = percent_encoding::utf8_percent_encode(file.to_str().context("Unsupported path")?, PATH);
    let mut command = Command::new("sqlite3");
    command
        .args(["-readonly", "-json"])
        .arg(format!("file:{path}?{mode}"))
        .arg(format!(
            "select conversation_id, title, preview, workspace_uris, status, not_fully_idle,
                last_modified_time, last_user_input_time
         from conversation_summaries
         where app_data_dir = '{app}' and parent_conversation_id = '' and killed = 0 and step_count > 0
         order by last_modified_time desc limit 300"
        ));
    let output = run(command).await?;
    ensure!(output.status.success(), "Cannot read the Antigravity index");
    if output.stdout.iter().all(u8::is_ascii_whitespace) {
        return Ok(vec![]);
    }
    let rows: Vec<Value> = serde_json::from_slice(&output.stdout)?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let uris: Vec<String> = serde_json::from_str(r["workspace_uris"].as_str()?).unwrap_or_default();
            Some(Conversation {
                id: r["conversation_id"]
                    .as_str()
                    .filter(|id| Uuid::parse_str(id).is_ok())?
                    .into(),
                title: r["title"].as_str().unwrap_or_default().into(),
                preview: r["preview"].as_str().unwrap_or_default().into(),
                folders: uris.iter().filter_map(|u| folder(u)).collect(),
                updated: moment(&r["last_modified_time"]),
                desktop: app != "antigravity-cli",
                app,
                running: r["status"].as_str().is_some_and(|s| s.ends_with("_RUNNING")),
                background: r["not_fully_idle"] == 1,
                prompted: moment(&r["last_user_input_time"]),
            })
        })
        .collect())
}

/// Every saved conversation, newest first. Fails only when no index can be read.
pub(super) async fn all_conversations(home: &Path) -> Result<Vec<Conversation>> {
    let (a, b, c) = tokio::join!(
        conversations(home, ANTIGRAVITY_APPS[0].0),
        conversations(home, ANTIGRAVITY_APPS[1].0),
        conversations(home, ANTIGRAVITY_APPS[2].0)
    );
    ensure!(
        a.is_ok() || b.is_ok() || c.is_ok(),
        "Cannot read Antigravity conversations on the Mac."
    );
    let mut rows: Vec<_> = [a, b, c].into_iter().flatten().flatten().collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.updated));
    Ok(rows)
}

/// The app's own project for a folder, so a new conversation appears under it. A project of just
/// this folder wins over one that groups several.
pub(super) fn antigravity_project(home: &Path, project: &Path) -> Option<String> {
    let rows = std::fs::read_dir(home.join(".gemini/config/projects")).ok()?.flatten();
    rows.filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice::<Value>(&std::fs::read(e.path()).ok()?).ok())
        .filter_map(|p| {
            let id = p["id"].as_str().filter(|id| Uuid::parse_str(id).is_ok())?;
            let folders: Vec<_> = p["projectResources"]["resources"]
                .as_array()?
                .iter()
                .filter_map(|r| r.as_object()?.values().find_map(|v| folder(v["folderUri"].as_str()?)))
                .collect();
            folders
                .iter()
                .any(|f| f == project)
                .then(|| (folders.len(), id.to_owned()))
        })
        .min()
        .map(|(_, id)| id)
}

/// The desktop app's plain-text log of a conversation, if it keeps one.
pub(super) fn antigravity_transcript(home: &Path, thread: &str) -> Option<PathBuf> {
    Uuid::parse_str(thread).ok()?;
    ANTIGRAVITY_APPS[..2]
        .iter()
        .map(|(app, _)| {
            home.join(".gemini")
                .join(app)
                .join("brain")
                .join(thread)
                .join(".system_generated/logs/transcript.jsonl")
        })
        .find(|p| p.is_file())
}

async fn antigravity(
    home: &Path,
    held: [Option<Vec<(i32, String)>>; 3],
    processes: &HashMap<i32, Process>,
) -> Option<Vec<Live>> {
    if held.iter().all(Option::is_none) {
        return None;
    }
    let mut found = vec![];
    for ((app, host), held) in ANTIGRAVITY_APPS.into_iter().zip(held) {
        let held = held.unwrap_or_default();
        if held.is_empty() {
            continue;
        }
        let rows = conversations(home, app).await.ok()?;
        for (pid, id) in held {
            let (Some(process), Some(row)) = (processes.get(&pid), rows.iter().find(|r| r.id == id)) else {
                continue;
            };
            found.push(present(row, host, pid, process.parent));
        }
    }
    Some(found)
}

fn present(row: &Conversation, host: &str, pid: i32, parent: i32) -> Live {
    debug_assert!(ANTIGRAVITY_APPS.iter().any(|(app, _)| *app == row.app));
    Live {
        thread: row.id.clone(),
        title: if row.title.is_empty() {
            "Antigravity conversation".into()
        } else {
            row.title.clone()
        },
        folders: row.folders.clone(),
        phase: match (row.running, row.background) {
            (true, _) => Phase::Working,
            (_, true) => Phase::Background,
            _ => Phase::Idle,
        },
        detail: None,
        host: host.into(),
        since: if row.running && row.prompted > 0 {
            row.prompted
        } else {
            row.updated
        },
        updated: row.updated,
        pid,
        parent,
        background: false,
        yields: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_handles_count_as_holders() {
        let id = Uuid::new_v4();
        let text = format!("p12\nf3\nn/x/.coordination.lock\nf4\nn/x/{id}.lock\nf5\nn/x/{id}.lock\np13\nf1\nn/x\n");
        assert_eq!(parse_holders(&text), [(12, id.to_string())]);
    }

    #[test]
    fn claude_sessions_need_the_same_process_and_a_conversation() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let project = home.join("app");
        let id = Uuid::new_v4().to_string();
        let processes = parse_processes("  42  1 Sat Dec  6 02:44:45 2026     /Apps/My Claude/claude\n");
        assert_eq!(processes[&42].path, "/Apps/My Claude/claude");
        let mut row = json!({"pid":42,"procStart":"Sat Dec  6 02:44:45 2026","sessionId":id,"cwd":project,
            "status":"waiting","waitingFor":"permission prompt","entrypoint":"claude-desktop","name":"Fix"});
        assert!(claude_session(home, &row, &processes).is_none());
        let path = claude_transcript(home, &project, &id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}").unwrap();
        let live = claude_session(home, &row, &processes).unwrap();
        assert_eq!((live.phase, live.host.as_str()), (Phase::Waiting, "Claude desktop"));
        assert_eq!(live.detail.as_deref(), Some("permission prompt"));
        row["status"] = json!("idle");
        assert_eq!(claude_session(home, &row, &processes).unwrap().phase, Phase::Idle);
        row["procStart"] = json!("Sat Dec  6 02:44:46 2026");
        assert!(claude_session(home, &row, &processes).is_none());
    }

    #[test]
    fn antigravity_prefers_the_folders_own_project() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(".gemini/config/projects");
        std::fs::create_dir_all(&dir).unwrap();
        let ids = [Uuid::new_v4(), Uuid::new_v4()].map(|id| id.to_string());
        let write = |id: &str, folders: &[&str]| {
            let resources: Vec<_> = folders
                .iter()
                .map(|f| json!({"gitFolder":{"folderUri":format!("file://{f}")}}))
                .collect();
            let data = json!({"id":id,"projectResources":{"resources":resources}});
            std::fs::write(dir.join(format!("{id}.json")), data.to_string()).unwrap();
        };
        write(&ids[0], &["/work/my%20app", "/work/api"]);
        let find = |path: &str| antigravity_project(temp.path(), Path::new(path));
        assert_eq!(find("/work/my app").as_ref(), Some(&ids[0]));
        write(&ids[1], &["/work/my%20app"]);
        assert_eq!(find("/work/my app").as_ref(), Some(&ids[1]));
        assert_eq!(find("/work"), None);
    }

    #[test]
    fn codex_turns_are_read_from_the_rollout_and_helpers_are_hidden() {
        let temp = tempfile::tempdir().unwrap();
        let thread = Uuid::now_v7().to_string();
        let day = temp
            .path()
            .join("sessions")
            .join(Local::now().format("%Y/%m/%d").to_string());
        std::fs::create_dir_all(&day).unwrap();
        let path = day.join(format!("rollout-x-{thread}.jsonl"));
        let write = |source: Value, last: &str| {
            let rows = [
                json!({"type":"session_meta","payload":{"cwd":"/work/app","source":source}}),
                json!({"type":"event_msg","payload":{"type":"task_started","started_at":7}}),
                json!({"type":"event_msg","payload":{"type":last,"started_at":9}}),
                json!({"type":"response_item","payload":{"text":"\"task_complete\""}}),
            ];
            std::fs::write(&path, rows.map(|r| r.to_string()).join("\n")).unwrap();
        };
        let processes = parse_processes("5 1 Sat Dec 26 02:44:45 2026 /Applications/ChatGPT.app/Contents/codex");
        let held = [(5, thread.clone())];
        write(json!("vscode"), "task_started");
        let live = codex_threads(temp.path(), &held, &processes);
        assert_eq!((live[0].phase, live[0].since), (Phase::Working, 9));
        assert_eq!(live[0].host, "Codex desktop");
        write(json!("vscode"), "task_complete");
        assert_eq!(codex_threads(temp.path(), &held, &processes)[0].phase, Phase::Idle);
        write(json!({"subagent":{"other":"guardian"}}), "task_started");
        assert!(codex_threads(temp.path(), &held, &processes).is_empty());
        assert!(codex_threads(temp.path(), &held, &HashMap::new()).is_empty());
    }

    #[test]
    fn orbits_own_turns_are_not_external() {
        let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
        let agents = Agents::default();
        agents.state.lock().unwrap().projects.push(Project::new(dir.clone()));
        let mut fields = crate::ui::form(b"prompt=x&provider=codex");
        fields.insert("project".into(), dir.display().to_string());
        let (chat, _, _rx) = agents.launch(&fields).unwrap();
        let mut live = Live {
            thread: "t".into(),
            title: String::new(),
            folders: vec![],
            phase: Phase::Working,
            detail: None,
            host: String::new(),
            since: 0,
            updated: 0,
            pid: 9,
            parent: 8,
            background: false,
            yields: false,
        };
        assert!(agents.state.lock().unwrap().external(Provider::Codex, &live));
        agents.state.lock().unwrap().active.get_mut(&chat.run).unwrap().root = Some((8, String::new()));
        assert!(!agents.state.lock().unwrap().external(Provider::Codex, &live));
        live.parent = 1;
        agents.remember(chat.run, "t".into());
        assert!(!agents.state.lock().unwrap().external(Provider::Codex, &live));
        assert!(agents.state.lock().unwrap().external(Provider::Claude, &live));
        agents.finish(chat.run, "Completed", None);
        assert!(agents.state.lock().unwrap().external(Provider::Codex, &live));
    }
}
