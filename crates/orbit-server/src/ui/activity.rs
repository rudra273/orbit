//! Owner-only snapshots. Private paths and stop identities never leave the server.
mod archive;
mod budgets;

/// Resume only after the owner explicitly enabled persistence on this Mac.
pub fn restore(s: &Arc<AppState>) {
    archive::restore(s);
}

use super::{
    components::mac_subnav,
    shell::{Screen, Section},
    *,
};
use anyhow::{Context, Result, ensure};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Default)]
pub(super) struct Monitor {
    state: Mutex<History>,
    collect: tokio::sync::Mutex<()>,
}
#[derive(Default)]
struct History {
    enabled: bool,
    persistent: bool,
    archive_error: bool,
    alerts: bool,
    epoch: u64,
    last: Option<Snapshot>,
    samples: VecDeque<Point>,
    incident: bool,
    over_budget: BTreeSet<String>,
    streak: i8,
    error: bool,
    protections: Option<BTreeMap<String, String>>,
    confirm: HashMap<Uuid, PendingStop>,
    audit: VecDeque<String>,
    snoozed: HashMap<(i32, String), i64>,
}
struct PendingStop {
    session: String,
    expires: Instant,
    pid: i32,
    identity: String,
    service: String,
    parent: i32,
    group: i32,
}
#[derive(Serialize, Clone)]
pub(crate) struct Task {
    pub id: Uuid,
    pub run: Uuid,
    #[serde(skip)]
    pub root: Option<(i32, String)>,
    #[serde(skip)]
    pub brain: Option<Uuid>,
    pub project: String,
    pub provider: String,
    pub status: String,
    pub since: i64,
    pub progress: i64,
    pub rss: u64,
    pub cpu: f64,
    pub count: usize,
}
#[derive(Serialize, Deserialize, Default, Clone)]
struct Job {
    pid: i32,
    parent: i32,
    group: i32,
    tty: String,
    name: String,
    rss: u64,
    cpu: Option<f64>,
    ports: Vec<u16>,
    #[serde(skip_serializing)]
    start: String,
    #[serde(skip_serializing)]
    identity: Option<String>,
    #[serde(skip_serializing)]
    cwd: Option<PathBuf>,
    #[serde(skip, default = "Uuid::new_v4")]
    id: Uuid,
    #[serde(default)]
    task: Option<Uuid>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    age: i64,
    #[serde(default)]
    eligible: bool,
    #[serde(default)]
    protected: bool,
    #[serde(skip)]
    rule: String,
    #[serde(skip)]
    folder: Uuid,
    #[serde(default)]
    growth: Option<i64>,
    #[serde(default)]
    hint: String,
}
#[derive(Serialize, Deserialize, Default)]
struct Snapshot {
    total: u64,
    used: Option<u64>,
    compressed: Option<u64>,
    swap: Option<u64>,
    pressure: Option<i32>,
    cpu: f64,
    thermal: String,
    temperature: Option<f64>,
    jobs: Vec<Job>,
    truncated: bool,
    #[serde(rename = "portsAvailable")]
    ports_available: bool,
    #[serde(default)]
    at: i64,
    #[serde(skip_deserializing)]
    tasks: Vec<Task>,
    #[serde(skip_deserializing)]
    budgets: Vec<budgets::Budget>,
}
#[derive(Serialize, Deserialize)]
struct Point {
    #[serde(skip)]
    exceeded: BTreeSet<String>,
    swap: Option<u64>,
    compressed: Option<u64>,
    at: i64,
    used: Option<u64>,
    cpu: f64,
    temperature: Option<f64>,
    pressure: Option<i32>,
    turns: Vec<(Uuid, u64, f64)>,
    #[serde(skip)]
    top: HashMap<(i32, String), (u64, f64, Option<Uuid>)>,
}
impl Job {
    fn key(&self) -> (i32, String) {
        (self.pid, self.start.clone())
    }
    fn service(&self) -> String {
        format!(
            "{} · {}",
            self.project.as_deref().unwrap_or("All other folders"),
            self.name
        )
    }
}
impl Snapshot {
    fn classify(&mut self, tasks: Vec<Task>, mut projects: Vec<(PathBuf, String)>, history: &History) {
        self.at = now();
        self.tasks = tasks;
        projects.sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));
        let parents: HashMap<_, _> = self.jobs.iter().map(|j| (j.pid, (j.parent, j.start.clone()))).collect();
        let children: BTreeSet<_> = self.jobs.iter().map(|j| j.parent).collect();
        let roots: HashMap<_, _> = self
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.root.clone().map(|k| (k, i)))
            .collect();
        let mut servers = HashMap::new();
        for j in &self.jobs {
            if !j.ports.is_empty() && j.cwd.is_some() {
                *servers.entry((j.cwd.clone(), j.name.clone())).or_insert(0) += 1;
            }
        }
        for j in &mut self.jobs {
            j.age = (self.at
                - j.start
                    .split('.')
                    .next()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(self.at))
            .max(0);
            let mut pid = j.pid;
            for _ in 0..128 {
                let Some((parent, birth)) = parents.get(&pid) else {
                    break;
                };
                if let Some(&i) = roots.get(&(pid, birth.clone())) {
                    let t = &mut self.tasks[i];
                    t.count += 1;
                    t.rss += j.rss;
                    t.cpu += j.cpu.unwrap_or_default();
                    j.task = Some(t.id);
                    j.project = Some(t.project.clone());
                    break;
                }
                if *parent <= 1 || *parent == pid {
                    break;
                }
                pid = *parent;
            }
            if j.project.is_none() {
                j.project = projects
                    .iter()
                    .find(|(p, _)| j.cwd.as_ref().is_some_and(|d| d.starts_with(p)))
                    .map(|(_, n)| n.clone());
            }
            let previous = history
                .samples
                .back()
                .filter(|p| (0..=900).contains(&(self.at - p.at)))
                .and_then(|p| p.top.get(&j.key()));
            j.growth = previous.map(|v| j.rss as i64 - v.0 as i64);
            let external = matches!(j.name.as_str(), "codex" | "claude" | "agy" | "antigravity");
            let quiet = history.snoozed.get(&j.key()).is_some_and(|t| *t > self.at);
            j.hint = if j.task.is_some() || quiet {
                ""
            } else if external {
                "Possible external agent"
            } else if previous.is_some_and(|v| v.2.is_some()) {
                "Former agent child"
            } else if !j.ports.is_empty()
                && j.cwd.is_some()
                && servers.get(&(j.cwd.clone(), j.name.clone())).copied().unwrap_or(0) > 1
            {
                "Similar listeners"
            } else if history.growing(j, self.at) {
                "Sustained RSS growth · review"
            } else if j.growth.is_some_and(|n| n >= 256 * 1024 * 1024) {
                "RSS grew ≥256 MiB"
            } else {
                ""
            }
            .into();
            // Use a stable folder digest rather than an editable project label for protection.
            let scope = projects
                .iter()
                .find(|(path, _)| j.cwd.as_ref().is_some_and(|d| d.starts_with(path)));
            let token = scope.map(|(p, _)| folder_id(p)).unwrap_or_default();
            j.folder = token;
            j.rule = format!("{token}:{}", j.name);
            j.protected = history
                .protections
                .as_ref()
                .is_some_and(|set| set.contains_key(&j.rule));
            // Restrict direct cleanup to known standalone development workers.
            let executable = j.identity.as_deref().and_then(|v| v.rsplit('/').next());
            j.eligible = executable == Some(j.name.as_str())
                && !self.truncated
                && !j.protected
                && j.task.is_none()
                && j.identity.is_some()
                && !children.contains(&j.pid)
                && self.tasks.is_empty()
                && matches!(
                    j.name.as_str(),
                    "node" | "python" | "python3" | "Python" | "bun" | "deno" | "ruby" | "php" | "vite" | "uvicorn"
                );
            j.cwd = None;
        }
    }
    fn point(&self) -> Point {
        let mut top = HashMap::new();
        let mut jobs: Vec<_> = self.jobs.iter().collect();
        for cpu in [false, true] {
            jobs.sort_by(|a, b| {
                if cpu {
                    b.cpu.unwrap_or_default().total_cmp(&a.cpu.unwrap_or_default())
                } else {
                    b.rss.cmp(&a.rss)
                }
            });
            for j in jobs.iter().take(10) {
                top.insert(j.key(), (j.rss, j.cpu.unwrap_or_default(), j.task));
            }
        }
        Point {
            exceeded: self.exceeded(),
            swap: self.swap,
            compressed: self.compressed,
            at: self.at,
            used: self.used,
            cpu: self.cpu,
            temperature: self.temperature,
            pressure: self.pressure,
            top,
            turns: self
                .tasks
                .iter()
                .filter(|t| t.count > 0)
                .map(|t| (t.run, t.rss, t.cpu))
                .collect(),
        }
    }
}
impl History {
    fn record(&mut self, p: Point) -> bool {
        // A second reader can reuse the last snapshot but cannot advance the alert streak.
        if self.samples.back().is_some_and(|prev| prev.at == p.at) {
            return false;
        }
        let consecutive = self
            .samples
            .back()
            .is_some_and(|last| (150..=450).contains(&(p.at - last.at)));
        if !consecutive {
            self.streak = 0;
        }
        self.streak = match p.pressure {
            Some(2 | 4) => self.streak.max(0).saturating_add(1),
            Some(1) => self.streak.min(0).saturating_sub(1),
            _ => 0,
        };
        let notify = self.streak >= 2 && !self.incident;
        if self.streak >= 2 {
            self.incident = true;
        } else if self.streak <= -2 {
            self.incident = false;
        }
        self.samples.retain(|x| x.at > p.at - 86400 && x.at < p.at);
        self.samples.push_back(p);
        while self.samples.len() > 288 {
            self.samples.pop_front();
        }
        notify && self.alerts
    }
    fn prefs(&mut self, s: &AppState) -> Result<()> {
        if self.protections.is_none() {
            self.protections = Some(match s.agents.preferences_file() {
                Some(p) if p.try_exists()? => serde_json::from_reader(std::fs::File::open(p)?)?,
                _ => BTreeMap::new(),
            });
        }
        Ok(())
    }
}
async fn sample(s: &AppState, epoch: Option<u64>, fresh: bool) -> Result<()> {
    collect(s, epoch, fresh, mac::run_helper(&["inventory"])).await
}
async fn collect(
    s: &AppState,
    epoch: Option<u64>,
    fresh: bool,
    inventory: impl Future<Output = Result<Vec<u8>>>,
) -> Result<()> {
    let m = &s.mac.monitor;
    let _lock = m.collect.lock().await;
    {
        let mut h = m.state.lock().unwrap();
        h.prefs(s)?;
        if epoch.is_some_and(|e| e != h.epoch || !h.enabled) {
            return Ok(());
        }
        if !fresh && h.last.as_ref().is_some_and(|v| (0..3).contains(&(now() - v.at))) {
            if epoch.is_some() {
                let point = h.last.as_ref().unwrap().point();
                if h.budget_alert(&point) {
                    s.agents.budget_alert();
                }
                if h.record(point) {
                    s.agents.pressure();
                }
                archive::update(s, &mut h);
            }
            return Ok(());
        }
    }
    let bytes = inventory.await?;
    ensure!(bytes.len() < 16 * 1024 * 1024);
    let mut snap: Snapshot = serde_json::from_slice(&bytes)?;
    ensure!(
        snap.jobs.len() <= 4096
            && snap.total > 0
            && snap
                .jobs
                .iter()
                .all(|j| j.pid > 1 && j.name.len() < 512 && j.rss < i64::MAX as u64)
    );
    let (tasks, projects) = s.agents.activity();
    let limits = s.agents.limits();
    let mut h = m.state.lock().unwrap();
    if epoch.is_some_and(|e| e != h.epoch || !h.enabled) {
        return Ok(());
    }
    snap.classify(tasks, projects, &h);
    snap.budgets(limits);
    if epoch.is_some() {
        let point = snap.point();
        if h.budget_alert(&point) {
            s.agents.budget_alert();
        }
        if h.record(point) {
            s.agents.pressure();
        }
        archive::update(s, &mut h);
    }
    h.last = Some(snap);
    h.error = false;
    Ok(())
}
// Rebase after sleep or a clock change. A late check never schedules catch-up work.
fn due_now(due: &mut i64, time: i64) -> bool {
    if *due > time && *due <= time + 300 {
        return false;
    }
    *due = time + 300;
    true
}

async fn scheduled_sample(s: &AppState, epoch: u64) {
    if sample(s, Some(epoch), false).await.is_err() {
        let mut h = s.mac.monitor.state.lock().unwrap();
        if h.epoch == epoch && h.enabled {
            h.error = true;
        }
    }
}

fn schedule(s: &Arc<AppState>, epoch: u64) {
    let weak = Arc::downgrade(s);
    tokio::spawn(async move {
        let mut due = now() + 300;
        loop {
            tokio::time::sleep(Duration::from_secs((due - now()).clamp(1, 15) as u64)).await;
            let Some(s) = weak.upgrade() else { break };
            if s.mac.monitor.state.lock().unwrap().epoch != epoch {
                break;
            }
            if due_now(&mut due, now()) {
                scheduled_sample(&s, epoch).await;
            }
        }
    });
}
pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/ui/activity", get(open).post(action))
}
async fn open(State(s): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&s, &headers).await else {
        return to_login();
    };
    Screen::new(Section::Mac, "Activity")
        .script(page::Script::Activity)
        .render(
            &s,
            &(mac_subnav("activity") + &include_str!("activity.html").replace("@csrf", &esc(&session.csrf))),
        )
        .await
}
fn view(h: &History) -> Value {
    json!({"persistent":h.persistent,"archiveError":h.archive_error,"enabled":h.enabled,"alerts":h.alerts,"error":h.error,"last":h.last,"samples":h.samples,"audit":h.audit,"protections":h.protections})
}
async fn action(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, f) = match checked(&s, &headers, &body).await {
        Ok(v) => v,
        Err(r) => return *r,
    };
    let mut response = match update(&s, &session.csrf, f).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            "This has changed or can’t be reached. Refresh Activity, then try again on the Mac.",
        )
            .into_response(),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
// A CLI process may be waiting for input, a helper or an unassigned Orbit child.
// Never promote a process match to a live conversation or expose its command line.
fn agent_processes(snap: &Snapshot) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for job in &snap.jobs {
        if job.task.is_some() {
            continue;
        }
        let provider = match job.name.to_ascii_lowercase().as_str() {
            "codex" => "codex",
            "claude" => "claude",
            "agy" | "antigravity" => "antigravity",
            _ => continue,
        };
        *counts.entry(provider).or_default() += 1;
    }
    counts
}

async fn update(s: &Arc<AppState>, csrf: &str, f: Form) -> Result<Value> {
    let m = &s.mac.monitor;
    let action = f.get("action").context("action")?.as_str();
    match action {
        "load" => {
            let mut h = m.state.lock().unwrap();
            h.prefs(s)?;
            h.samples.retain(|p| p.at > now() - 86400);
        }
        "agent-processes" => {
            sample(s, None, false).await?;
            let h = m.state.lock().unwrap();
            let snap = h.last.as_ref().context("inventory")?;
            return Ok(json!({"at":snap.at,"truncated":snap.truncated,"processes":agent_processes(snap)}));
        }
        "refresh" => sample(s, None, false).await?,
        "enable" => {
            let epoch = {
                let mut h = m.state.lock().unwrap();
                ensure!(!h.enabled);
                h.enabled = true;
                h.epoch += 1;
                h.epoch
            };
            schedule(s, epoch);
            scheduled_sample(s, epoch).await;
        }
        "persist" | "temporary" => {
            let mut h = m.state.lock().unwrap();
            if action == "persist" {
                archive::enable(s, &mut h)?;
            } else {
                archive::disable(s, &mut h)?;
            }
        }
        "pause" | "clear" => {
            let _lock = m.collect.lock().await;
            let mut h = m.state.lock().unwrap();
            archive::disable(s, &mut h)?;
            h.enabled = false;
            h.epoch += 1;
            h.streak = 0;
            h.incident = false;
            h.over_budget.clear();
            if action == "clear" {
                h.last = None;
                h.samples.clear();
                h.confirm.clear();
                h.snoozed.clear();
                h.error = false;
            }
        }
        "alerts" => {
            let mut h = m.state.lock().unwrap();
            h.alerts = !h.alerts;
            archive::update(s, &mut h);
        }
        "review" | "confirm" | "cancel" | "protect" | "forget" | "snooze" | "keep" => {
            return cleanup(s, csrf, &f, action).await;
        }
        _ => anyhow::bail!("invalid action"),
    }
    Ok(view(&m.state.lock().unwrap()))
}

async fn cleanup(s: &AppState, csrf: &str, f: &Form, action: &str) -> Result<Value> {
    let m = &s.mac.monitor;
    let id = Uuid::parse_str(f.get("id").context("id")?)?;
    let pending = {
        let mut h = m.state.lock().unwrap();
        h.prefs(s)?;
        h.confirm.retain(|_, v| v.expires > Instant::now());
        if action == "confirm" || action == "cancel" {
            ensure!(h.confirm.get(&id).is_some_and(|p| p.session == csrf));
            let stop = h.confirm.remove(&id).context("expired")?;
            if action == "cancel" {
                return Ok(view(&h));
            }
            stop
        } else {
            let job = h
                .last
                .as_ref()
                .and_then(|v| v.jobs.iter().find(|j| j.id == id))
                .cloned();
            if action == "protect" || action == "forget" {
                let mut set = h.protections.clone().unwrap_or_default();
                let name = if action == "protect" {
                    let target = job.context("missing")?;
                    let name = target.rule.clone();
                    set.insert(name.clone(), target.service());
                    name
                } else {
                    let name = f.get("name").context("name")?.clone();
                    ensure!(set.remove(&name).is_some());
                    name
                };
                let file = s.agents.preferences_file().context("storage")?;
                let dir = file.parent().context("directory")?;
                std::fs::create_dir_all(dir)?;
                let mut temp = tempfile::NamedTempFile::new_in(dir)?;
                serde_json::to_writer(&mut temp, &set)?;
                temp.persist(file)?;
                h.protections = Some(set);
                if let Some(v) = &mut h.last {
                    for j in &mut v.jobs {
                        if j.rule == name {
                            j.protected = action == "protect";
                            j.eligible = false;
                        }
                    }
                }
                return Ok(view(&h));
            }
            let j = job.context("missing")?;
            if action == "snooze" || action == "keep" {
                h.snoozed.retain(|_, until| *until > now());
                h.snoozed
                    .insert(j.key(), now() + if action == "keep" { 86400 } else { 1800 });
                if let Some(v) = &mut h.last {
                    for row in &mut v.jobs {
                        if row.id == id {
                            row.hint.clear()
                        }
                    }
                }
                return Ok(view(&h));
            }
            ensure!(j.eligible && (0..=300).contains(&(now() - h.last.as_ref().unwrap().at)) && h.confirm.len() < 64);
            let nonce = Uuid::new_v4();
            h.confirm.insert(
                nonce,
                PendingStop {
                    session: csrf.into(),
                    expires: Instant::now() + Duration::from_secs(60),
                    pid: j.pid,
                    identity: j.identity.clone().context("identity")?,
                    service: j.rule.clone(),
                    parent: j.parent,
                    group: j.group,
                },
            );
            return Ok(json!({"nonce":nonce,"job":j}));
        }
    };
    let pid = pending.pid;
    let identity = pending.identity;
    sample(s, None, true).await?;
    let (name, before) = {
        let h = m.state.lock().unwrap();
        let snap = h.last.as_ref().context("snapshot")?;
        let j = snap
            .jobs
            .iter()
            .find(|j| {
                j.pid == pid
                    && j.eligible
                    && j.identity.as_ref() == Some(&identity)
                    && j.rule == pending.service
                    && j.parent == pending.parent
                    && j.group == pending.group
            })
            .context("changed")?;
        (j.name.clone(), snap.used)
    };
    ensure!(!s.agents.nav_status().0 && pending.expires > Instant::now());
    let sent = mac::run_helper(&["stop", &pid.to_string(), &identity]).await.is_ok();
    let refreshed = sample(s, None, true).await.is_ok();
    let mut h = m.state.lock().unwrap();
    let result = if !sent {
        "request failed"
    } else if !refreshed {
        "unknown"
    } else if h.last.as_ref().is_some_and(|v| {
        v.jobs
            .iter()
            .any(|j| j.pid == pid && j.identity.as_ref() == Some(&identity))
    }) {
        "still running"
    } else {
        "no longer observed"
    };
    let delta = if refreshed {
        before
            .zip(h.last.as_ref().and_then(|v| v.used))
            .map(|(a, b)| format!(" · host RAM {:+} MiB", (b as i64 - a as i64) / 1048576))
            .unwrap_or_default()
    } else {
        String::new()
    };
    h.audit.push_front(format!(
        "{} · approved {} ({pid}) · {result}{delta}",
        chrono::Local::now().format("%m-%d %H:%M"),
        name
    ));
    h.audit.truncate(50);
    Ok(view(&h))
}

/// The older performance panel must honor protected services and managed work too.
pub(super) fn allows_legacy_stop(s: &AppState, identity: &str) -> bool {
    !s.agents.nav_status().0 && unprotected(s, identity)
}

/// No service protection covers this process.
pub(super) fn unprotected(s: &AppState, identity: &str) -> bool {
    let mut h = s.mac.monitor.state.lock().unwrap();
    let Some(name) = identity.rsplit('/').next() else {
        return false;
    };
    h.prefs(s).is_ok()
        && !h
            .protections
            .iter()
            .flatten()
            .any(|(_, key)| key.ends_with(&format!(" · {name}")))
}

fn folder_id(path: &std::path::Path) -> Uuid {
    Uuid::from_bytes(
        orbit_core::sha256(path.as_os_str().as_encoded_bytes())[..16]
            .try_into()
            .unwrap(),
    )
}

pub(super) fn listeners(s: &AppState, folder: &std::path::Path, task: Uuid) -> String {
    let h = s.mac.monitor.state.lock().unwrap();
    listener_summary(h.last.as_ref(), folder_id(folder), task, now())
}

fn listener_summary(snapshot: Option<&Snapshot>, folder: Uuid, task: Uuid, at: i64) -> String {
    let Some(snap) = snapshot.filter(|s| (0..=330).contains(&(at - s.at)) && s.ports_available) else {
        return "Project listeners unknown. Refresh Activity and reopen this handoff.".into();
    };
    let mut text = format!(
        "Project listeners · sampled {}s ago · ownership unverified",
        at - snap.at
    );
    if snap.truncated {
        text += " · partial inventory";
    }
    let mut matches = snap
        .jobs
        .iter()
        .filter(|j| j.folder == folder && !j.ports.is_empty() && j.task.is_none_or(|id| id == task));
    for j in matches.by_ref().take(10) {
        text += &format!(
            "\n{} · ports {:?} · {} MiB RSS{}",
            j.name.chars().take(80).collect::<String>(),
            &j.ports[..j.ports.len().min(12)],
            j.rss >> 20,
            if j.protected { " · protected" } else { "" }
        );
    }
    if matches.next().is_some() {
        text += "\nAdditional listeners omitted.";
    }
    if !text.contains('\n') {
        text += "\nNo matching listeners observed.";
    }
    text
}

pub(super) fn report(s: &AppState) -> Option<String> {
    let h = s.mac.monitor.state.lock().unwrap();
    let snap = h.last.as_ref()?;
    if !(0..=330).contains(&(now() - snap.at)) {
        return Some("Snapshot expired. Refresh Activity and reopen Ask Orbit before requesting analysis.".into());
    }
    let mut jobs: Vec<_> = snap.jobs.iter().collect();
    jobs.sort_by_key(|j| (j.hint.is_empty(), std::cmp::Reverse(j.rss)));
    let mib = |value: Option<u64>| {
        value
            .map(|v| format!("{} MiB", v >> 20))
            .unwrap_or_else(|| "unavailable".into())
    };
    let pressure = match snap.pressure {
        Some(1) => "normal",
        Some(2) => "warning",
        Some(4) => "critical",
        _ => "unavailable",
    };
    let day: Vec<_> = h.samples.iter().filter(|p| p.at > now() - 86400).collect();
    let turns: BTreeSet<_> = day.iter().flat_map(|p| p.turns.iter().map(|t| t.0)).collect();
    let peak_cpu = day
        .iter()
        .map(|p| p.cpu)
        .reduce(f64::max)
        .map(|v| format!("{v:.1}%"))
        .unwrap_or_else(|| "unavailable".into());
    let mut text = format!(
        "Snapshot taken {} seconds ago. RAM estimate {} of {}. Compressed {}. Swap {}. CPU {:.1}%. Pressure {pressure}. Thermal {}.\nLast 24 hours · {} scheduled samples · {} distinct sampled agent turns · peak RAM {} · peak CPU {} · {} elevated pressure readings.\n",
        now() - snap.at,
        mib(snap.used),
        mib(Some(snap.total)),
        mib(snap.compressed),
        mib(snap.swap),
        snap.cpu,
        snap.thermal,
        day.len(),
        turns.len(),
        mib(day.iter().filter_map(|p| p.used).max()),
        peak_cpu,
        day.iter().filter(|p| matches!(p.pressure, Some(2 | 4))).count()
    );
    for t in &snap.tasks {
        if t.count == 0 {
            text += &format!(
                "Active {} in {} · {} · resource usage unknown\n",
                t.provider, t.project, t.status
            );
            continue;
        }
        text += &format!(
            "Active {} in {} · {} · {} MiB RSS\n",
            t.provider,
            t.project,
            t.status,
            t.rss >> 20
        );
    }
    for j in jobs.iter().take(12) {
        text += &format!(
            "{} · RSS {} MiB · change {} · {} · {}\n",
            j.service(),
            j.rss >> 20,
            j.growth
                .map(|v| format!("{:+} MiB", v / 1048576))
                .unwrap_or_else(|| "unknown".into()),
            j.hint,
            if j.protected {
                "protected"
            } else if j.task.is_some() {
                "managed"
            } else {
                "unverified"
            }
        );
    }
    Some(text)
}

/// Only measured live turns in explicitly bound Brain projects. No host metrics or process labels.
pub(crate) async fn granted(s: &AppState, access: orbit_core::Access) -> Result<String> {
    let tasks = s
        .mac
        .monitor
        .state
        .lock()
        .unwrap()
        .last
        .as_ref()
        .filter(|v| (0..=330).contains(&(now() - v.at)))
        .map(|v| v.tasks.clone())
        .unwrap_or_default();
    let (live, _) = s.agents.activity();
    Ok(serde_json::to_string(&project_metrics(&tasks, &live, &access))?)
}
fn project_metrics(tasks: &[Task], live: &[Task], access: &orbit_core::Access) -> Vec<Value> {
    let mut visible = vec![];
    for t in tasks {
        let Some(id) = t.brain else { continue };
        if t.count == 0 || !live.iter().any(|a| a.run == t.run && a.brain == Some(id)) {
            continue;
        }
        if access.admits(&[id], orbit_core::Sensitivity::Work) {
            visible.push(
                json!({"project_id":id,"agent":t.provider,"status":t.status,"rss_bytes":t.rss,"cpu_percent":t.cpu}),
            );
        }
    }
    visible
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job(pid: i32, parent: i32) -> Job {
        Job {
            pid,
            parent,
            id: Uuid::new_v4(),
            start: "123.5".into(),
            name: "node".into(),
            rss: 100,
            cpu: Some(2.),
            identity: Some("123.5:/private/node".into()),
            cwd: Some("/private/project".into()),
            ..Default::default()
        }
    }
    fn task(pid: i32) -> Task {
        Task {
            id: Uuid::new_v4(),
            run: Uuid::new_v4(),
            root: Some((pid, "123.5".into())),
            brain: None,
            project: "Example".into(),
            provider: "Codex".into(),
            status: "Running".into(),
            since: 0,
            progress: 0,
            rss: 0,
            cpu: 0.,
            count: 0,
        }
    }
    #[test]
    fn cli_matches_exclude_managed_jobs_and_unrelated_processes() {
        let mut s = Snapshot::default();
        for name in ["codex", "claude", "agy", "antigravity", "node", "codex-helper", "codex"] {
            s.jobs.push(Job {
                name: name.into(),
                ..Default::default()
            });
        }
        s.jobs.last_mut().unwrap().task = Some(Uuid::new_v4());
        assert_eq!(
            agent_processes(&s),
            BTreeMap::from([("codex", 1), ("claude", 1), ("antigravity", 2)])
        );
    }

    #[test]
    fn descendants_go_to_nearest_live_turn_and_reused_pid_is_excluded() {
        let mut s = Snapshot {
            jobs: vec![job(10, 1), job(11, 10), job(12, 11), job(13, 1)],
            ..Default::default()
        };
        s.jobs[3].start = "124.6".into();
        s.classify(vec![task(10), task(11), task(13)], vec![], &History::default());
        assert_eq!(s.tasks.iter().map(|t| t.rss).collect::<Vec<_>>(), [100, 200, 0]);
        assert_eq!(s.tasks[1].cpu, 4.);
        assert!(s.jobs.iter().all(|j| !j.eligible));
        assert!(!serde_json::to_string(&s).unwrap().contains("/private"));
    }
    #[test]
    fn handoff_uses_fresh_folder_scoped_listeners_only() {
        let folder = folder_id(std::path::Path::new("/private/project"));
        let mut snap = Snapshot {
            ports_available: true,
            jobs: vec![job(10, 1), job(11, 1), job(12, 1)],
            ..Default::default()
        };
        snap.jobs[1].cwd = Some("/private/project/nested".into());
        for j in &mut snap.jobs {
            j.ports.push(j.pid as u16 + 3000);
        }
        snap.classify(
            vec![task(12)],
            vec![
                ("/private/project".into(), "A".into()),
                ("/private/project/nested".into(), "B".into()),
            ],
            &History::default(),
        );
        let id = Uuid::new_v4();
        let text = listener_summary(Some(&snap), folder, id, snap.at);
        assert!(text.contains("3010") && !text.contains("3011") && !text.contains("3012"));
        assert!(!listener_summary(Some(&snap), folder, id, snap.at + 331).contains("3010"));
        snap.ports_available = false;
        assert!(listener_summary(Some(&snap), folder, id, snap.at).contains("unknown"));
    }

    #[test]
    fn service_rules_and_dependents_block_cleanup() {
        let mut s = Snapshot {
            jobs: vec![job(21, 1), job(22, 21), job(23, 1)],
            ..Default::default()
        };
        s.jobs[2].cwd = None;
        let h = History {
            protections: Some([(format!("{}:node", Uuid::nil()), "All other folders · node".into())].into()),
            ..Default::default()
        };
        s.classify(vec![], vec![("/private".into(), "Example".into())], &h);
        assert!(!s.jobs[0].eligible && s.jobs[1].eligible && !s.jobs[2].eligible);
    }
    #[test]
    fn sampler_skips_missed_intervals_and_recovers_from_clock_changes() {
        let mut due = 300;
        let ticks = (1..=86400).filter(|t| due_now(&mut due, *t)).count();
        assert_eq!(ticks, 288);
        assert!(due_now(&mut due, 120000));
        assert!(!due_now(&mut due, 120001));
        assert!(due_now(&mut due, 120300));
        assert!(due_now(&mut due, 100000));
        assert!(!due_now(&mut due, 100001));
    }

    #[tokio::test]
    async fn concurrent_readers_share_one_measurement_and_expired_schedules_do_nothing() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/orbitbench")
            .unwrap();
        let s = AppState::new(pool, Uuid::new_v4(), "test".into(), "http://localhost", None);
        {
            let mut h = s.mac.monitor.state.lock().unwrap();
            h.enabled = true;
            h.epoch = 2;
            h.protections = Some(BTreeMap::new());
        }
        let calls = std::cell::Cell::new(0);
        let measure = || async {
            calls.set(calls.get() + 1);
            tokio::task::yield_now().await;
            Ok(serde_json::to_vec(&Snapshot {
                total: 1024,
                swap: Some(35),
                compressed: Some(13),
                pressure: Some(2),
                ..Default::default()
            })?)
        };
        let (manual, scheduled, again) = tokio::join!(
            collect(&s, None, false, measure()),
            collect(&s, Some(2), false, measure()),
            collect(&s, Some(2), false, measure())
        );
        manual.unwrap();
        scheduled.unwrap();
        again.unwrap();
        collect(&s, Some(1), true, measure()).await.unwrap();
        assert_eq!(calls.get(), 1);
        let h = s.mac.monitor.state.lock().unwrap();
        assert_eq!(h.samples.len(), 1);
        assert_eq!((h.samples[0].swap, h.samples[0].compressed), (Some(35), Some(13)));
        assert_eq!(h.streak, 1);
    }

    #[test]
    fn one_day_and_sustained_pressure() {
        let mut h = History {
            alerts: true,
            ..Default::default()
        };
        let point = |i, p| {
            Snapshot {
                at: i * 300_i64,
                pressure: Some(p),
                ..Default::default()
            }
            .point()
        };
        for i in 0..300 {
            assert_eq!(h.record(point(i, 2)), i == 1);
        }
        assert_eq!(h.samples.len(), 288);
        assert_eq!(h.samples[0].at, 3600);
        assert!(!h.record(point(300, 1)));
        assert!(!h.record(point(301, 1)));
        assert!(!h.record(point(302, 2)));
        assert!(!h.record(point(309, 4)));
        assert!(h.record(point(310, 4)));
    }
    #[tokio::test]
    async fn confirmation_is_session_bound_cancellable_and_single_use() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/orbitbench")
            .unwrap();
        let s = AppState::new(pool, Uuid::new_v4(), "test".into(), "http://localhost", None);
        let mut j = job(25, 1);
        j.eligible = true;
        let mut f = Form::from([("id".into(), j.id.to_string())]);
        s.mac.monitor.state.lock().unwrap().last = Some(Snapshot {
            at: now(),
            jobs: vec![j],
            ..Default::default()
        });
        let a = cleanup(&s, "a", &f, "review").await.unwrap();
        let b = cleanup(&s, "b", &f, "review").await.unwrap();
        f.insert("id".into(), a["nonce"].as_str().unwrap().into());
        assert!(cleanup(&s, "b", &f, "confirm").await.is_err());
        f.insert("id".into(), b["nonce"].as_str().unwrap().into());
        assert!(cleanup(&s, "b", &f, "cancel").await.is_ok());
        assert!(cleanup(&s, "b", &f, "confirm").await.is_err());
    }
    #[test]
    fn hidden_turns_do_not_change_the_granted_result() {
        let id = Uuid::new_v4();
        let access = orbit_core::Access::Grant(orbit_core::Mask {
            grant_id: Uuid::new_v4(),
            projects: Some(vec![id]),
            include_general: false,
            ceiling: orbit_core::Sensitivity::Work,
        });
        let mut t = task(10);
        t.brain = Some(id);
        t.count = 1;
        let mut hidden = task(11);
        hidden.brain = Some(Uuid::new_v4());
        hidden.count = 1;
        let visible = vec![t.clone()];
        let all = vec![hidden, t];
        let actual = project_metrics(&all, &all, &access);
        assert_eq!(actual.len(), 1);
        assert_eq!(actual, project_metrics(&visible, &visible, &access));
        assert!(project_metrics(&visible, &[], &access).is_empty());
        assert!(!actual[0].to_string().contains("Example"));
    }
    #[test]
    fn telemetry_is_separate_from_default_grants() {
        use orbit_auth::{Profile, Scope};
        assert!(crate::mcp::tool_scopes("orbit_activity", &Value::Null).contains(Scope::Activity));
        for profile in Profile::ALL {
            assert!(!profile.scopes().contains(Scope::Activity));
        }
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires live Mac process inventory"]
    async fn live_inventory_contract() {
        let data = mac::run_helper(&["inventory"]).await.unwrap();
        let snap: Snapshot = serde_json::from_slice(&data).unwrap();
        assert!(snap.total > 0 && !snap.jobs.is_empty());
        let public = serde_json::to_value(&snap).unwrap();
        for j in public["jobs"].as_array().unwrap() {
            for key in ["cwd", "identity", "start", "args", "env"] {
                assert!(j.get(key).is_none());
            }
        }
    }
}
