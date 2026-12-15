//! On-demand Mac performance snapshots and one-shot Codex decisions.
#[cfg(target_os = "macos")]
mod lid;
mod power;
use super::{checked, esc, failure, form, layout, mac_pair, page, signed_in};
use crate::AppState;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, RawForm, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(90);

#[derive(Default)]
pub struct Mac {
    pub(super) pairing: mac_pair::Pairing,
    token: Option<String>,
    #[cfg(target_os = "macos")]
    lid: Arc<Mutex<lid::Lid>>,
    awake: Mutex<Option<power::Awake>>,
    latest: Mutex<Option<(chrono::DateTime<chrono::Local>, Sample)>>,
    sampling: tokio::sync::Mutex<()>,
    pending: Mutex<BTreeMap<Uuid, Pending>>,
}

impl Mac {
    pub fn configure(&mut self, token: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            token.len() == 64 && token.bytes().all(|c| c.is_ascii_hexdigit()),
            "expected a 32-byte hex companion token"
        );
        self.token = Some(token.to_owned());
        Ok(())
    }

    fn authenticate(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if let (Some(expected), Some(actual)) = (&self.token, bearer)
            && orbit_auth::token::constant_time_eq(expected.as_bytes(), actual.as_bytes())
        {
            return Ok(());
        }
        Err(StatusCode::UNAUTHORIZED)
    }
}

#[derive(Deserialize)]
struct Sample {
    host: String,
    cpu: f64,
    thermal: String,
    power: Option<power::Power>,
    #[serde(rename = "hottestDie")]
    hottest_die: Option<Temperature>,
    processes: Option<Vec<ProcessUsage>>,
}

#[derive(Deserialize)]
struct Temperature {
    sensor: String,
    celsius: f64,
}

#[derive(Deserialize)]
struct ProcessUsage {
    pid: i32,
    identity: Option<String>,
    #[serde(skip, default = "Uuid::new_v4")]
    id: Uuid,
    #[serde(skip)]
    confirmation: Option<Confirmation>,
    #[serde(skip)]
    requested: bool,
    name: String,
    cpu: f64,
}

struct Confirmation {
    nonce: Uuid,
    csrf: String,
    expires: Instant,
}

#[derive(Deserialize)]
struct Permission {
    hook_event_name: String,
    cwd: String,
    session_id: String,
    tool_name: String,
    tool_input: serde_json::Value,
}

struct Pending {
    request: Permission,
    expires: Instant,
    reply: oneshot::Sender<&'static str>,
}

pub(super) fn router() -> Router<Arc<AppState>> {
    let router = Router::new();
    #[cfg(target_os = "macos")]
    let router = router.route("/ui/mac/lid", post(lid::change));
    router
        .route("/ui/mac/awake", post(power::change))
        .route("/ui/mac/check", post(check_performance))
        .route("/ui/mac/stop/{id}", post(stop))
        .route("/companion/permission", post(permission))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .route("/ui/mac", get(screen))
        .route("/ui/mac/pair", get(mac_pair::prompt).post(mac_pair::redeem))
        .route("/ui/mac/disconnect", post(mac_pair::disconnect))
        .route("/ui/mac/decision/{id}", post(decide))
}

#[cfg(target_os = "macos")]
async fn run_helper(args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut command = tokio::process::Command::new(concat!(env!("OUT_DIR"), "/orbit-mac"));
    command.args(args).kill_on_drop(true).env_clear();
    let output = tokio::time::timeout(Duration::from_secs(8), command.output()).await??;
    anyhow::ensure!(output.status.success(), "Mac sampler exited with {}", output.status);
    Ok(output.stdout)
}

#[cfg(not(target_os = "macos"))]
async fn run_helper(_args: &[&str]) -> anyhow::Result<Vec<u8>> {
    anyhow::bail!("Mac snapshots require the Orbit server to run on macOS")
}

async fn snapshot() -> anyhow::Result<Sample> {
    Ok(serde_json::from_slice(&run_helper(&["sample"]).await?)?)
}

async fn check_performance(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    if let Err(response) = checked_mac(&s, &headers, &body).await {
        return *response;
    }
    let Ok(_guard) = s.mac.sampling.try_lock() else {
        return failure(
            StatusCode::CONFLICT,
            "A performance check is already running. Return to My Mac in a moment.",
        );
    };
    match snapshot().await {
        Ok(sample) => {
            *s.mac.latest.lock().unwrap() = Some((chrono::Local::now(), sample));
            Redirect::to("/ui/mac").into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "Mac performance check failed");
            failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not read Mac performance. Check that Orbit is running on macOS and try again.",
            )
        }
    }
}

async fn permission(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(request): Json<Permission>,
) -> Result<&'static str, StatusCode> {
    s.mac.authenticate(&headers)?;
    if request.hook_event_name != "PermissionRequest" {
        return Err(StatusCode::BAD_REQUEST);
    }
    let id = Uuid::new_v4();
    let (reply, rx) = oneshot::channel();
    {
        let mut pending = s.mac.pending.lock().unwrap();
        pending.retain(|_, p| !p.reply.is_closed() && p.expires > Instant::now());
        if pending.len() >= 32 {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        pending.insert(
            id,
            Pending {
                request,
                expires: Instant::now() + WAIT,
                reply,
            },
        );
    }
    let result = tokio::time::timeout(WAIT, rx).await;
    s.mac.pending.lock().unwrap().remove(&id);
    Ok(result.ok().and_then(Result::ok).unwrap_or("deny"))
}

async fn checked_mac(s: &AppState, headers: &HeaderMap, body: &[u8]) -> Result<super::Form, Box<Response>> {
    if let Some((_, session)) = mac_pair::phone(s, headers) {
        let fields = form(body);
        if !fields.get("csrf").is_some_and(|v| session.csrf_ok(v)) {
            return Err(Box::new(failure(
                StatusCode::FORBIDDEN,
                "Refresh My Mac and try again.",
            )));
        }
        Ok(fields)
    } else {
        checked(s, headers, body).await.map(|(_, fields)| fields)
    }
}

async fn decide(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    RawForm(body): RawForm,
) -> Response {
    let fields = match checked_mac(&s, &headers, &body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let decision = match fields.get("decision").map(String::as_str) {
        Some("allow") => "allow",
        Some("deny") => "deny",
        _ => return failure(StatusCode::BAD_REQUEST, "Choose an approval decision."),
    };
    if let Some(p) = s.mac.pending.lock().unwrap().remove(&id)
        && p.expires > Instant::now()
        && p.reply.send(decision).is_ok()
    {
        return Redirect::to("/ui/mac").into_response();
    }
    failure(
        StatusCode::CONFLICT,
        "This request has expired or was already answered.",
    )
}

fn process_row(process: &ProcessUsage, csrf: &str) -> String {
    let action = if process.identity.is_none() {
        "<span class=muted>Protected</span>".to_owned()
    } else if process.requested {
        "Stop requested".to_owned()
    } else {
        format!(
            "<form method=post action='/ui/mac/stop/{}'><input type=hidden name=csrf value=\"{}\"><button class=secondary>Stop</button></form>",
            process.id,
            esc(csrf)
        )
    };
    format!(
        "<tr><td>{}<br><small class=muted>PID {}</small></td><td>{:.1}%</td><td>{action}</td></tr>",
        esc(&process.name),
        process.pid,
        process.cpu
    )
}

fn stop_page(status: StatusCode, title: &str, body: &str) -> Response {
    page::html(
        status,
        title,
        &format!(
            "<main class=standalone><section class=panel><h1>{}</h1>{body}</section><a href='/ui/mac'>Back to My Mac</a></main>",
            esc(title)
        ),
    )
}

fn stale_process() -> Response {
    stop_page(
        StatusCode::CONFLICT,
        "Check performance again",
        "<p>This process or confirmation is no longer available.</p>",
    )
}

async fn stop(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    RawForm(body): RawForm,
) -> Response {
    let fields = match checked_mac(&s, &headers, &body).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let csrf = &fields["csrf"];
    let (pid, identity, name) = {
        let mut latest = s.mac.latest.lock().unwrap();
        let Some(process) = latest
            .as_mut()
            .and_then(|(_, sample)| sample.processes.as_mut())
            .and_then(|items| items.iter_mut().find(|p| p.id == id && !p.requested))
        else {
            return stale_process();
        };
        let Some(identity) = &process.identity else {
            return stale_process();
        };
        let name = esc(&process.name);
        let pid = process.pid;
        let Some(action) = fields.get("action") else {
            let nonce = Uuid::new_v4();
            process.confirmation = Some(Confirmation {
                nonce,
                csrf: csrf.clone(),
                expires: Instant::now() + Duration::from_secs(60),
            });
            return stop_page(
                StatusCode::OK,
                "Stop this process?",
                &format!(
                    "<p><strong>{name}</strong> · PID {pid} · {:.1}% CPU at last check</p>\
                 <p>Unsaved work may be lost. Confirm within one minute.</p>\
                 <form method=post action='/ui/mac/stop/{id}'><input type=hidden name=csrf value=\"{}\">\
                 <input type=hidden name=nonce value=\"{nonce}\"><div class=actions>\
                 <button class=secondary name=action value=cancel>Cancel</button>\
                 <button name=action value=confirm>Confirm stop</button></div></form>",
                    process.cpu,
                    esc(csrf)
                ),
            );
        };
        let nonce = fields.get("nonce").and_then(|v| Uuid::parse_str(v).ok());
        if !process
            .confirmation
            .as_ref()
            .is_some_and(|c| Some(c.nonce) == nonce && c.csrf == *csrf && c.expires > Instant::now())
        {
            return stale_process();
        }
        process.confirmation = None;
        if action == "cancel" {
            return Redirect::to("/ui/mac").into_response();
        }
        if action != "confirm" {
            return stale_process();
        }
        process.requested = true;
        (pid, identity.clone(), name)
    };
    if let Err(error) = run_helper(&["stop", &pid.to_string(), &identity]).await {
        tracing::warn!(%error, "Mac process stop failed");
        return stop_page(
            StatusCode::CONFLICT,
            "Stop unconfirmed",
            "<p>The process may have exited or changed, or macOS denied the request. Check performance again.</p>",
        );
    }
    stop_page(
        StatusCode::OK,
        "Stop requested",
        &format!("<p>Orbit asked {name} (PID {pid}) to quit. Check performance again to see the latest CPU usage.</p>"),
    )
}

async fn screen(State(s): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let phone = mac_pair::phone(&s, &headers);
    let mobile = phone.is_some();
    let Some((_, session)) = phone.or(signed_in(&s, &headers).await) else {
        return Redirect::to("/ui/login").into_response();
    };
    let health = match &*s.mac.latest.lock().unwrap() {
        None => "<p>Check CPU usage, temperature, battery and the busiest processes in a one-second snapshot.</p>"
            .to_owned(),
        Some((received, sample)) => {
            let timestamp = received.format("%d %b %Y · %H:%M:%S %Z");
            let power = sample.power.as_ref().map(power::Power::render).unwrap_or_default();
            let temperature = match &sample.hottest_die {
                Some(t) => format!("<b>{:.1} °C</b>Hottest die sensor · {}", t.celsius, esc(&t.sensor)),
                None => "<b>Unavailable</b>Die temperature".to_owned(),
            };
            let processes = match &sample.processes {
                Some(items) if !items.is_empty() => {
                    let rows = items.iter().map(|p| process_row(p, &session.csrf)).collect::<String>();
                    format!(
                        "<h3>Busiest processes</h3><p class=muted>100% CPU represents one core.</p><table class=mac-processes><tr><th>Process</th><th>CPU</th><th>Action</th></tr>{rows}</table>"
                    )
                }
                _ => "<p class=muted>Per-process readings unavailable.</p>".into(),
            };
            format!(
                "<h2>{}</h2><p>Checked {timestamp}</p><div class='summary mac-stats'><div><b>{:.1}%</b> CPU in use</div><div>{temperature}</div>{power}</div><p>Thermal state <strong>{}</strong></p>{processes}",
                esc(&sample.host),
                sample.cpu,
                esc(&sample.thermal)
            )
        }
    };
    let mut approvals = String::new();
    let mut pending = s.mac.pending.lock().unwrap();
    pending.retain(|_, p| !p.reply.is_closed() && p.expires > Instant::now());
    for (id, p) in pending.iter() {
        let r = &p.request;
        approvals.push_str(&format!(
            "<article><h3>{tool}</h3><p>Working directory <code>{cwd}</code><br>Session <code>{session}</code></p>\
             <pre class=mac-input>{input}</pre><form method=post action='/ui/mac/decision/{id}'>\
             <input type=hidden name=csrf value=\"{csrf}\"><button name=decision value=allow>Approve once</button> \
             <button class=secondary name=decision value=deny>Deny</button></form></article>",
            tool = esc(&r.tool_name),
            cwd = esc(&r.cwd),
            session = esc(&r.session_id),
            input = esc(&serde_json::to_string_pretty(&r.tool_input).unwrap()),
            csrf = esc(&session.csrf)
        ));
    }
    drop(pending);
    if approvals.is_empty() {
        approvals.push_str("<p>No requests waiting.</p>");
    }
    let awake = power::panel(&s, &session.csrf);
    #[cfg(target_os = "macos")]
    let awake = awake + &lid::panel(&s, &session.csrf);
    let body = format!(
        "<h1>My Mac</h1><section class=panel><h2>Performance</h2>\
         <form method=post action='/ui/mac/check'><input type=hidden name=csrf value=\"{}\">\
         <button>Check performance</button></form>{health}</section>{awake}\
         <section class=panel><h2>Codex approvals</h2>{approvals}<a href='/ui/mac'>Refresh approvals</a></section>",
        esc(&session.csrf)
    );
    if mobile {
        page::html(
            StatusCode::OK,
            "My Mac",
            &format!(
                "<main class=standalone><a href='/ui/mac/pair'>Pair for full Orbit access</a>{body}<form method=post action='/ui/mac/disconnect'><input type=hidden name=csrf value=\"{}\"><button class=secondary>Disconnect phone</button></form></main>",
                esc(&session.csrf)
            ),
        )
    } else {
        layout("My Mac", &session, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
    #[ignore = "needs PostgreSQL"]
    async fn stop_requires_a_fresh_confirmation_from_the_same_session(pool: sqlx::PgPool) {
        let state = Arc::new(AppState::new(
            pool,
            Uuid::nil(),
            "owner".into(),
            "https://localhost",
            None,
        ));
        let sample: Sample = serde_json::from_str(
            r#"{"host":"Mac","cpu":20,"thermal":"Nominal",
            "processes":[{"pid":0,"name":"<task>","cpu":90,"identity":"invalid"}]}"#,
        )
        .unwrap();
        let id = sample.processes.as_ref().unwrap()[0].id;
        *state.mac.latest.lock().unwrap() = Some((chrono::Local::now(), sample));
        let login = || async {
            let value = super::super::security::create(&state, &HeaderMap::new(), false, "Test", None)
                .await
                .unwrap()
                .0;
            let csrf = state.ui.get(&value, &state.owner_key).await.unwrap().csrf;
            (value, csrf)
        };
        let user = login().await;
        let other = login().await;
        let submit = |(session, csrf): &(String, String), fields: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, format!("orbit_ui={session}").parse().unwrap());
            stop(
                State(state.clone()),
                headers,
                Path(id),
                RawForm(format!("csrf={csrf}&{fields}").into()),
            )
        };
        assert_eq!(submit(&user, "action=confirm").await.status(), StatusCode::CONFLICT);
        let response = submit(&user, "").await;
        let text = String::from_utf8(to_bytes(response.into_body(), 65536).await.unwrap().to_vec()).unwrap();
        assert!(text.contains("&lt;task&gt;") && text.contains("Confirm stop"));
        let nonce = text
            .split("name=nonce value=\"")
            .nth(1)
            .unwrap()
            .split('"')
            .next()
            .unwrap();
        let confirm = format!("action=confirm&nonce={nonce}");
        assert_eq!(submit(&other, &confirm).await.status(), StatusCode::CONFLICT);
        assert_eq!(
            submit(&user, &format!("action=cancel&nonce={nonce}")).await.status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(submit(&user, &confirm).await.status(), StatusCode::CONFLICT);
        submit(&user, "").await;
        let expired = {
            let mut latest = state.mac.latest.lock().unwrap();
            let process = &mut latest.as_mut().unwrap().1.processes.as_mut().unwrap()[0];
            let confirmation = process.confirmation.as_mut().unwrap();
            confirmation.expires = Instant::now();
            confirmation.nonce
        };
        assert_eq!(
            submit(&user, &format!("action=confirm&nonce={expired}")).await.status(),
            StatusCode::CONFLICT
        );
    }
}
