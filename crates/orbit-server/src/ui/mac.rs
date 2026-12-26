//! On-demand Mac performance snapshots and one-shot Codex decisions.
#[cfg(target_os = "macos")]
mod lid;
mod power;
use super::{checked, esc, failure, form, icons, mac_pair, page, render_layout, signed_in};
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
    pub(super) monitor: super::activity::Monitor,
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

    pub(super) fn pending_count(&self) -> usize {
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, p| !p.reply.is_closed() && p.expires > Instant::now());
        pending.len()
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
        .route("/ui/mac/mobile", post(toggle_mobile))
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
pub(super) async fn run_helper(args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut command = tokio::process::Command::new(concat!(env!("OUT_DIR"), "/orbit-mac"));
    command.args(args).kill_on_drop(true).env_clear();
    let output = tokio::time::timeout(Duration::from_secs(8), command.output()).await??;
    anyhow::ensure!(output.status.success(), "Mac sampler exited with {}", output.status);
    Ok(output.stdout)
}

#[cfg(not(target_os = "macos"))]
pub(super) async fn run_helper(_args: &[&str]) -> anyhow::Result<Vec<u8>> {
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
        "<span class=pill>Protected</span>".to_owned()
    } else if process.requested {
        "<span class=\"pill warn\">Stop requested</span>".to_owned()
    } else {
        format!(
            "<form method=post action='/ui/mac/stop/{}'><input type=hidden name=csrf value=\"{}\"><button class=\"secondary btn-sm\">Stop</button></form>",
            process.id,
            esc(csrf)
        )
    };
    let width = process.cpu.clamp(0.0, 100.0);
    format!(
        "<div class=proc-row>\
           <div class=proc-info>\
             <div class=proc-name>{name} <span class=\"muted num\" style=\"font-size:.78rem;font-weight:450\">PID {pid}</span></div>\
             <div class=proc-bar-wrap>\
               <span class=proc-cpu>{cpu:.1}%</span>\
               <span class=proc-bar aria-hidden=true><i style=\"width:{width:.1}%\"></i></span>\
             </div>\
           </div>\
           <div class=proc-action>{action}</div>\
         </div>",
        name = esc(&process.name),
        pid = process.pid,
        cpu = process.cpu,
    )
}

fn stop_page(status: StatusCode, title: &str, body: &str) -> Response {
    page::html(
        status,
        title,
        &format!(
            "<main class=standalone><div class=standalone-head>{}</div>\
             <section class=panel><h1>{}</h1>{body}</section>\
             <a class=\"button secondary\" href='/ui/mac'>Back to My Mac</a></main>",
            page::BRAND,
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
                    "<p><strong>{name}</strong> · PID <span class=num>{pid}</span> · <span class=num>{:.1}%</span> CPU at last check</p>\
                     <div class=\"callout warn\">{}<span>Unsaved work may be lost. Confirm within one minute.</span></div>\
                     <form method=post action='/ui/mac/stop/{id}'><input type=hidden name=csrf value=\"{}\">\
                     <input type=hidden name=nonce value=\"{nonce}\"><div class=actions>\
                     <button class=secondary name=action value=cancel>Cancel</button>\
                     <button class=btn-danger name=action value=confirm>Confirm stop</button></div></form>",
                    process.cpu,
                    icons::ALERT,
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
    if !super::activity::allows_legacy_stop(&s, &identity) {
        return failure(
            StatusCode::CONFLICT,
            "A service protection or running agent blocks this stop. Review Activity.",
        );
    }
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

async fn toggle_mobile(State(s): State<Arc<AppState>>, headers: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, fields) = match checked(&s, &headers, &body).await {
        Ok(ok) => ok,
        Err(response) => return *response,
    };
    if !session.fresh {
        return super::security::verify_for(if fields.get("return").is_some_and(|v| v == "security") {
            "security"
        } else {
            "mac"
        });
    }
    let back = if fields.get("return").is_some_and(|v| v == "security") {
        "/ui/settings/security#mobile"
    } else {
        "/ui/mac#mobile"
    };
    match fields.get("action").map(String::as_str) {
        Some("on") => {
            if !super::security::local(&headers) {
                return failure(
                    StatusCode::FORBIDDEN,
                    "Start Tailscale mobile access directly on the Mac running Orbit.",
                );
            }
            match s.tailscale.enable().await {
                Ok(_) => Redirect::to(back).into_response(),
                Err(msg) => stop_page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Could not start mobile access",
                    &format!("<div class=\"callout danger\">{}</div>", esc(&msg)),
                ),
            }
        }
        Some("off") => match s.tailscale.disable().await {
            Ok(()) => Redirect::to(back).into_response(),
            Err(msg) => stop_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not save this change",
                &format!("<div class=\"callout danger\">{}</div>", esc(&msg)),
            ),
        },
        _ => failure(StatusCode::BAD_REQUEST, "Unknown mobile access action."),
    }
}

pub(super) fn mobile_panel(s: &AppState, headers: &HeaderMap, session: &super::Session, return_to: &str) -> String {
    use crate::tailscale::Status;
    let csrf = esc(&session.csrf);
    let ret = format!("<input type=hidden name=return value=\"{}\">", esc(return_to));
    // Verifying ends on the page with this panel, where the next step is.
    let next = esc(return_to);
    match s.mobile_status() {
        Status::Managed(origin) => {
            let ui_url = format!("{origin}/ui");
            let pair_btn = if session.fresh {
                format!(
                    "<form action='/ui/invite' method=post><input type=hidden name=csrf value=\"{csrf}\">\
                     <button name=action value=new>Pair device (QR)</button></form>"
                )
            } else {
                format!("<a class=\"button secondary\" href='/ui/login?verify={next}'>Verify to pair or stop</a>")
            };
            format!(
                "<section id=mobile class=panel>\
                   <div class=panel-head><div><h2>Mobile access (Tailscale)</h2>\
                     <p class=panel-sub>Private HTTPS tunnel running on your tailnet. It comes back after a restart until you stop it.</p></div>\
                     <span class=\"pill ok\"><span class=tag-dot aria-hidden=true></span>On · Tailscale HTTPS</span></div>\
                   <p style=\"margin-bottom:.75rem\">Phone &amp; remote URL: <a href=\"{url}\"><code>{url}</code></a></p>\
                   <div class=actions>\
                     <a class=\"button secondary\" href=\"{url}\">Open HTTPS URL</a>\
                     {pair_btn}\
                     <form method=post action='/ui/mac/mobile'><input type=hidden name=csrf value=\"{csrf}\">{ret}\
                       <button class=btn-danger-soft name=action value=off>Stop mobile access</button></form>\
                   </div>\
                 </section>",
                url = esc(&ui_url),
            )
        }
        Status::Waiting(problem) => {
            format!(
                "<section id=mobile class=panel>\
                   <div class=panel-head><div><h2>Mobile access (Tailscale)</h2>\
                     <p class=panel-sub>Turned on. Orbit keeps trying until it connects or you stop it.</p></div>\
                     <span class=\"pill warn\">Not connected</span></div>\
                   <p style=\"margin-bottom:.75rem\">{}</p>\
                   <form method=post action='/ui/mac/mobile'><input type=hidden name=csrf value=\"{csrf}\">{ret}\
                     <div class=actions><button class=btn-danger-soft name=action value=off>Stop mobile access</button></div></form>\
                 </section>",
                esc(&problem)
            )
        }
        Status::External(origin) => {
            let ui_url = format!("{origin}/ui");
            format!(
                "<section id=mobile class=panel>\
                   <div class=panel-head><div><h2>Mobile access (Tailscale)</h2>\
                     <p class=panel-sub>Started externally (for example via <code>make mobile</code>).</p></div>\
                     <span class=\"pill ok\"><span class=tag-dot aria-hidden=true></span>On · External HTTPS</span></div>\
                   <p style=\"margin-bottom:.75rem\">Private URL: <a href=\"{url}\"><code>{url}</code></a></p>\
                   <div class=actions><a class=\"button secondary\" href='/ui/settings/security'>Manage devices &amp; pairing</a></div>\
                 </section>",
                url = esc(&ui_url),
            )
        }
        Status::Off => {
            let can_start = s.tailscale.loopback_addr().is_some() && super::security::local(headers);
            let control = if !can_start {
                "<p class=muted style=\"font-size:.85rem\">Open Orbit locally on your Mac at <code>http://127.0.0.1:8787</code> to toggle Tailscale mobile access.</p>".to_string()
            } else if !session.fresh {
                format!(
                    "<div class=actions><a class=button href='/ui/login?verify={next}'>Verify identity to start mobile access</a></div>"
                )
            } else {
                format!(
                    "<form method=post action='/ui/mac/mobile'><input type=hidden name=csrf value=\"{csrf}\">{ret}\
                     <div class=actions><button name=action value=on>Start mobile access</button></div></form>"
                )
            };
            format!(
                "<section id=mobile class=panel>\
                   <div class=panel-head><div><h2>Mobile access (Tailscale)</h2>\
                     <p class=panel-sub>Start a private Tailscale HTTPS endpoint directly from Orbit. It stays on after restarts until you stop it.</p></div>\
                     <span class=pill>Off · Local only</span></div>\
                   {control}\
                 </section>"
            )
        }
    }
}

async fn screen(State(s): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let phone = mac_pair::phone(&s, &headers);
    let mobile = phone.is_some();
    let Some((_, session)) = phone.or(signed_in(&s, &headers).await) else {
        return Redirect::to("/ui/login").into_response();
    };
    let csrf = esc(&session.csrf);

    // 1. Codex approvals first (time-sensitive 90s TTL, optimized for Tailscale phones).
    let mut approval_cards = String::new();
    let approval_count;
    {
        let mut pending = s.mac.pending.lock().unwrap();
        pending.retain(|_, p| !p.reply.is_closed() && p.expires > Instant::now());
        approval_count = pending.len();
        for (id, p) in pending.iter() {
            let r = &p.request;
            approval_cards.push_str(&format!(
                "<article class=approval-card>\
                   <div class=approval-card-head><h3>{tool}</h3><span class=\"tag warn\">Waiting approval</span></div>\
                   <p class=muted style=\"font-size:.82rem;margin-bottom:.45rem\">Directory <code>{cwd}</code> · Session <code>{session_id}</code></p>\
                   <pre class=mac-input>{input}</pre>\
                   <form method=post action='/ui/mac/decision/{id}'>\
                     <input type=hidden name=csrf value=\"{csrf}\">\
                     <div class=approval-actions>\
                       <button name=decision value=allow>{check_ico}<span>Approve once</span></button>\
                       <button class=secondary name=decision value=deny>Deny</button>\
                     </div>\
                   </form>\
                 </article>",
                tool = esc(&r.tool_name),
                cwd = esc(&r.cwd),
                session_id = esc(&r.session_id),
                input = esc(&serde_json::to_string_pretty(&r.tool_input).unwrap()),
                check_ico = icons::CHECK,
            ));
        }
    }

    let approvals_block = if approval_count == 0 {
        format!(
            "<section class=mac-approvals-idle>\
               <div class=mac-approvals-idle-left><span class=pill>Codex approvals</span><span>No requests waiting.</span></div>\
               <a class=\"button secondary btn-sm\" href='/ui/mac'>{}<span>Refresh approvals</span></a>\
             </section>",
            icons::REFRESH
        )
    } else {
        format!(
            "<section class=\"panel approval-banner\">\
               <div class=panel-head>\
                 <div><h2>Codex approvals</h2><p class=panel-sub>{approval_count} request{} waiting — expires in 90 seconds.</p></div>\
                 <a class=\"button secondary btn-sm\" href='/ui/mac'>{}<span>Refresh approvals</span></a>\
               </div>\
               {approval_cards}\
             </section>",
            if approval_count == 1 { "" } else { "s" },
            icons::REFRESH,
        )
    };

    // 2. Mac performance & health snapshot.
    let health = match &*s.mac.latest.lock().unwrap() {
        None => {
            "<p class=empty>Check CPU usage, die temperature, battery, and the busiest processes in a one-second snapshot.</p>"
                .to_owned()
        }
        Some((received, sample)) => {
            let timestamp = received.format("%d %b %Y · %H:%M:%S %Z");
            let power_cards = sample.power.as_ref().map(power::Power::render).unwrap_or_default();
            let temperature = match &sample.hottest_die {
                Some(t) => format!(
                    "<div class=metric-card><span class=metric-label>Die temperature</span><b>{:.1} °C</b><span class=metric-sub>Hottest die sensor · {}</span></div>",
                    t.celsius,
                    esc(&t.sensor)
                ),
                None => "<div class=metric-card><span class=metric-label>Die temperature</span><b>Unavailable</b><span class=metric-sub>Sensor unreadable</span></div>".to_owned(),
            };
            let thermal_cls = match sample.thermal.to_ascii_lowercase().as_str() {
                "nominal" => "pill ok",
                "fair" => "pill warn",
                _ => "pill danger",
            };
            let processes = match &sample.processes {
                Some(items) if !items.is_empty() => {
                    let rows = items.iter().map(|p| process_row(p, &session.csrf)).collect::<String>();
                    format!(
                        "<div style=\"margin-top:1rem\">\
                           <div class=panel-head><h3>Busiest processes</h3><span class=muted style=\"font-size:.8rem\">100% CPU = one core</span></div>\
                           <div class=proc-list>{rows}</div>\
                         </div>"
                    )
                }
                _ => "<p class=muted>Per-process readings unavailable.</p>".into(),
            };
            format!(
                "<div style=\"display:flex;flex-wrap:wrap;align-items:center;justify-content:space-between;gap:.45rem;margin-top:.85rem\">\
                   <div><strong style=\"font-size:.98rem\">{}</strong> <span class=muted style=\"font-size:.84rem\">· Checked {timestamp}</span></div>\
                   <span class=\"{thermal_cls}\">Thermal state: {}</span>\
                 </div>\
                 <div class=mac-metrics>\
                   <div class=metric-card><span class=metric-label>CPU in use</span><b>{:.1}%</b><span class=metric-sub>1s snapshot</span></div>\
                   {temperature}{power_cards}\
                 </div>\
                 {processes}",
                esc(&sample.host),
                esc(&sample.thermal),
                sample.cpu,
            )
        }
    };

    // 3. Keep awake + Closed-lid controls.
    let awake = power::panel(&s, &session.csrf);
    #[cfg(target_os = "macos")]
    let lid_panel = lid::panel(&s, &session.csrf);
    #[cfg(not(target_os = "macos"))]
    let lid_panel = String::new();
    let power_section = if awake.is_empty() && lid_panel.is_empty() {
        String::new()
    } else {
        format!("<div class=mac-power-grid>{awake}{lid_panel}</div>")
    };

    let mobile_section = if mobile {
        String::new()
    } else {
        mobile_panel(&s, &headers, &session, "mac")
    };

    let live = if mobile {
        ""
    } else {
        "<a class=button href='/ui/activity'>Activity</a><a class=button href='/ui/live'>Orbit Live</a>"
    };
    let body = format!(
        "<header class=page-head><div class=page-head-main><p class=eyebrow>Remote control</p><h1>My Mac</h1>\
         <p class=lede>Answer Codex tool approvals, check thermals, and manage Tailscale mobile access and sleep.</p></div>\
         {live}<form method=post action='/ui/mac/check'><input type=hidden name=csrf value=\"{csrf}\">\
         <button>{refresh_ico}<span>Check performance</span></button></form></header>\
         {approvals_block}\
         {mobile_section}\
         <section class=panel><div class=panel-head><h2>Performance</h2></div>{health}</section>\
         {power_section}",
        refresh_ico = icons::REFRESH,
    );

    if mobile {
        page::html(
            StatusCode::OK,
            "My Mac",
            &format!(
                "<main class=standalone>\
                   <div class=standalone-head>{}<a class=\"button secondary btn-sm\" href='/ui/mac/pair'>Pair for full Orbit access</a></div>\
                   {body}\
                   <div class=panel style=\"display:flex;align-items:center;justify-content:space-between;gap:.75rem;flex-wrap:wrap\">\
                     <span class=muted style=\"font-size:.86rem\">Scoped phone session (My Mac only).</span>\
                     <form method=post action='/ui/mac/disconnect'><input type=hidden name=csrf value=\"{csrf}\">\
                     <button class=\"btn-danger-soft btn-sm\">Disconnect phone</button></form>\
                   </div>\
                 </main>",
                page::BRAND,
            ),
        )
    } else {
        render_layout(&s, "My Mac", &session, &body).await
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
