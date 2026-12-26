//! On-demand Mac performance snapshots and one-shot Codex decisions.
#[cfg(target_os = "macos")]
mod lid;
mod power;
use super::{
    approvals::Ask,
    checked,
    components::mac_subnav,
    esc, failure, form,
    home::Notice,
    icons,
    kit::{self, Opens, Row},
    mac_pair, page,
    shell::{Screen, Section},
    signed_in,
};
use crate::AppState;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, RawForm, State},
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

    /// Codex hook requests waiting for an answer, soonest to expire first.
    pub(super) fn waiting(&self) -> Vec<Ask> {
        let now = Instant::now();
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|_, p| !p.reply.is_closed() && p.expires > now);
        let mut waiting: Vec<_> = pending.iter().collect();
        waiting.sort_by_key(|(_, p)| p.expires);
        waiting
            .into_iter()
            .map(|(id, p)| Ask::from_hook(*id, &p.request, (p.expires - now).as_secs()))
            .collect()
    }

    /// The last performance check in one line.
    pub(super) fn summary(&self) -> Option<String> {
        let latest = self.latest.lock().unwrap();
        let (at, sample) = latest.as_ref()?;
        let battery = sample.power.as_ref().and_then(power::Power::battery);
        Some(
            [
                battery.map(|n| format!("Battery {n}%")),
                Some(format!("CPU {:.0}%", sample.cpu)),
                Some(format!("Heat {}", sample.thermal.to_lowercase())),
                Some(format!("checked {}", at.format("%H:%M"))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
        )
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
pub(super) struct Permission {
    hook_event_name: String,
    pub(super) cwd: String,
    pub(super) session_id: String,
    pub(super) tool_name: String,
    pub(super) tool_input: serde_json::Value,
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
            "A performance check is already running. Return to Mac in a moment.",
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
                "Could not read how the Mac is doing. Orbit must be running on a Mac. Try again.",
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
                "Reload the Mac page and try again.",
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
        _ => return failure(StatusCode::BAD_REQUEST, "Choose Approve or Deny."),
    };
    if let Some(p) = s.mac.pending.lock().unwrap().remove(&id)
        && p.expires > Instant::now()
        && p.reply.send(decision).is_ok()
    {
        let back = match (fields.get("return").map(String::as_str), decision) {
            (Some("home"), "allow") => "/ui?done=approved",
            (Some("home"), _) => "/ui?done=denied",
            (_, "allow") => "/ui/mac?done=approved",
            _ => "/ui/mac?done=denied",
        };
        return Redirect::to(back).into_response();
    }
    failure(
        StatusCode::CONFLICT,
        "This request has expired or was already answered.",
    )
}

fn process_row(process: &ProcessUsage, csrf: &str) -> String {
    let action = if process.identity.is_none() {
        "<span class=tag>Protected</span>".to_owned()
    } else if process.requested {
        "<span class=\"tag warn\">Stop requested</span>".to_owned()
    } else {
        format!(
            "<form method=post action='/ui/mac/stop/{}'><input type=hidden name=csrf value=\"{}\"><button class=btn-ghost aria-label=\"Stop {}\">Stop</button></form>",
            process.id,
            esc(csrf),
            esc(&process.name),
        )
    };
    format!(
        "<li class=proc><span class=row-text><span class=row-title>{}</span>\
         <span class=meter aria-hidden=true><i style=\"width:{:.1}%\"></i></span>\
         <span class=row-support>{:.1}% CPU · PID {}</span></span>{action}</li>",
        esc(&process.name),
        process.cpu.clamp(0.0, 100.0),
        process.cpu,
        process.pid,
    )
}

fn stop_page(status: StatusCode, title: &str, body: &str) -> Response {
    page::html(
        status,
        title,
        &page::card(
            title,
            &format!("{body}<div class=auth-footer><a href='/ui/mac'>Back to Mac</a></div>"),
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
                    "<p><strong>{name}</strong> · PID {pid} · {:.1}% CPU at the last check</p>\
                     <div class=\"callout warn\">{}<span>Unsaved work may be lost. Confirm within one minute.</span></div>\
                     <form method=post action='/ui/mac/stop/{id}'><input type=hidden name=csrf value=\"{}\">\
                     <input type=hidden name=nonce value=\"{nonce}\"><div class=sheet-actions>\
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
            "This is protected, or an agent is using it. See Activity.",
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
    // Where the owner came from, as the name verification uses and the page to go back to.
    let (name, back) = match fields.get("return").map(String::as_str) {
        Some("security") => ("security", "/ui/settings/security#mobile"),
        Some("phone") => ("phone", super::first_run::PHONE),
        _ => ("mac", "/ui/mac#mobile"),
    };
    if !session.fresh {
        return super::security::verify_for(name);
    }
    match fields.get("action").map(String::as_str) {
        Some("on") => {
            if !super::security::local(&headers) {
                return failure(
                    StatusCode::FORBIDDEN,
                    "Phone access can only be turned on from the Mac itself.",
                );
            }
            match s.tailscale.enable().await {
                Ok(_) => Redirect::to(back).into_response(),
                Err(msg) => stop_page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Could not turn on phone access",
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
        _ => failure(
            StatusCode::BAD_REQUEST,
            "Choose whether to turn phone access on or off.",
        ),
    }
}

pub(super) fn mobile_panel(s: &AppState, headers: &HeaderMap, session: &super::Session, return_to: &str) -> String {
    use crate::tailscale::Status;
    let csrf = esc(&session.csrf);
    let ret = format!("<input type=hidden name=return value=\"{}\">", esc(return_to));
    // Verifying ends on the page with this panel, where the next step is.
    let next = esc(return_to);
    let card = |state: &str, on: bool, about: &str, body: &str| {
        format!(
            "<section id=mobile class=\"block card\"><div class=card-head><h2>Phone access</h2>\
             <span class=\"tag{}\">{state}</span></div><p>{about}</p>{body}</section>",
            if on { " ok" } else { "" }
        )
    };
    let stop = format!(
        "<form method=post action='/ui/mac/mobile'><input type=hidden name=csrf value=\"{csrf}\">{ret}\
         <button class=\"btn-ghost danger\" name=action value=off>Turn off phone access</button></form>"
    );
    let address = |origin: &str| {
        let url = esc(&format!("{origin}/ui"));
        format!("<p class=address><a href=\"{url}\">{url}</a></p>")
    };
    match s.mobile_status() {
        Status::Managed(origin) => {
            let pair = if session.fresh {
                format!(
                    "<form action='/ui/invite' method=post><input type=hidden name=csrf value=\"{csrf}\">\
                     <button class=btn-tonal name=action value=new>Pair device</button></form>"
                )
            } else {
                format!(
                    "<a class=\"button btn-tonal\" href='/ui/login?verify={next}'>Verify it’s you to pair or turn off</a>"
                )
            };
            card(
                "On",
                true,
                "Your phone reaches Orbit privately over Tailscale. It comes back after a restart until you turn it off.",
                &format!("{}<div class=actions>{pair}{stop}</div>", address(&origin)),
            )
        }
        Status::Waiting(problem) => card(
            "Not connected",
            false,
            "Turned on. Orbit keeps trying until it connects or you turn it off.",
            &format!(
                "<div class=\"callout warn\">{}</div><div class=actions>{stop}</div>",
                esc(&problem)
            ),
        ),
        Status::External(origin) => card(
            "On",
            true,
            "Started outside Orbit, for example with <code>make mobile</code>.",
            &format!(
                "{}<div class=actions><a class=\"button btn-tonal\" href='/ui/settings/security'>Devices and pairing</a></div>",
                address(&origin)
            ),
        ),
        Status::Off => {
            let can_start = s.tailscale.loopback_addr().is_some() && super::security::local(headers);
            let control = if !can_start {
                "<p class=block-note>To turn it on, open Orbit on the Mac itself at <code>http://127.0.0.1:8787</code>.</p>"
                    .to_string()
            } else if !session.fresh {
                format!(
                    "<div class=actions><a class=\"button btn-tonal\" href='/ui/login?verify={next}'>Verify it's you to turn on</a></div>"
                )
            } else {
                format!(
                    "<form method=post action='/ui/mac/mobile'><input type=hidden name=csrf value=\"{csrf}\">{ret}\
                     <div class=actions><button class=btn-tonal name=action value=on>Turn on phone access</button></div></form>"
                )
            };
            card(
                "Off · this Mac only",
                false,
                "Open Orbit from your phone over a private Tailscale connection. It stays on after restarts until you turn it off.",
                &control,
            )
        }
    }
}

async fn screen(State(s): State<Arc<AppState>>, headers: HeaderMap, Query(q): Query<Notice>) -> Response {
    let phone = mac_pair::phone(&s, &headers);
    let mobile = phone.is_some();
    let Some((_, session)) = phone.or(signed_in(&s, &headers).await) else {
        return Redirect::to("/ui/login").into_response();
    };
    let csrf = esc(&session.csrf);

    let waiting = s.mac.waiting();
    let approvals = q.snackbar()
        + &if waiting.is_empty() {
            String::new()
        } else {
            let rows: String = waiting.iter().map(Ask::row).collect();
            let sheets: String = waiting.iter().map(|ask| ask.sheet(&session.csrf, false)).collect();
            format!(
                "<div class=needs-you>{}</div>{sheets}",
                kit::section(
                    "Needs you",
                    "<span class=block-note>Expires after 90 seconds</span>",
                    &kit::list(&rows)
                )
            )
        };

    let check = |class: &str| {
        format!(
            "<form method=post action='/ui/mac/check'><input type=hidden name=csrf value=\"{csrf}\">\
             <button class=\"{class}\">{}<span>Check performance</span></button></form>",
            icons::REFRESH,
        )
    };
    let (health, processes) = match &*s.mac.latest.lock().unwrap() {
        None => (
            format!(
                "<section class=\"block card\"><h2>How your Mac is doing</h2>\
                 <p>Read battery, heat, load and the busiest apps in one second.</p><div class=actions>{}</div></section>",
                check("btn-tonal")
            ),
            String::new(),
        ),
        Some((received, sample)) => {
            let tile = |label: &str, value: &str, about: &str| {
                format!("<div class=metric><span>{label}</span><b>{value}</b><small>{about}</small></div>")
            };
            let warm = !sample.thermal.eq_ignore_ascii_case("nominal");
            let (degrees, sensor) = match &sample.hottest_die {
                Some(t) => (format!("{:.0} °C", t.celsius), esc(&t.sensor)),
                None => ("—".into(), "No sensor reading".into()),
            };
            let metrics = [
                sample.power.as_ref().map_or(String::new(), |p| p.battery_tile(&tile)),
                tile("Temperature", &degrees, &format!("Hottest chip sensor, {sensor}")),
                tile("CPU in use", &format!("{:.0}%", sample.cpu), "Over one second"),
                sample.power.as_ref().map_or(String::new(), |p| p.lid_tile(&tile)),
            ]
            .concat();
            let processes = match &sample.processes {
                Some(items) if !items.is_empty() => {
                    let rows: String = items.iter().map(|p| process_row(p, &session.csrf)).collect();
                    format!("<ul class=list>{rows}</ul><p class=block-note>100% is one full processor core.</p>")
                }
                _ => "<p class=empty>Per-app readings are unavailable.</p>".into(),
            };
            (
                format!(
                    "<section class=block><div class=block-head><h2>{}</h2>\
                     <span class=\"tag {}\">Thermal state: {}</span></div><div class=metrics>{metrics}</div>\
                     <div class=checked><span class=block-note>Checked {}</span>{}</div></section>",
                    esc(&sample.host),
                    if warm { "warn" } else { "ok" },
                    esc(&sample.thermal.to_lowercase()),
                    received.format("%-d %b, %H:%M:%S"),
                    check("btn-ghost"),
                ),
                kit::section("Busiest apps", "", &processes),
            )
        }
    };

    let awake = power::panel(&s, &session.csrf);
    #[cfg(target_os = "macos")]
    let lid = lid::panel(&s, &session.csrf);
    #[cfg(not(target_os = "macos"))]
    let lid = power::Panel::default();
    let power = if awake.row.is_empty() {
        String::new()
    } else {
        kit::section("Power", "", &kit::list(&(awake.row + &lid.row))) + &awake.sheet + &lid.sheet
    };
    let refresh = format!(
        "<a class=\"button btn-ghost\" href='/ui/mac'>{}<span>Refresh approvals</span></a>",
        icons::REFRESH
    );

    if mobile {
        return page::html(
            StatusCode::OK,
            "My Mac",
            &format!(
                "<main class=standalone><div class=standalone-head>{}<a class=\"button btn-ghost\" href='/ui/mac/pair'>Get full access</a></div>\
                 <h1>My Mac</h1>{approvals}{health}{power}{processes}{refresh}\
                 <section class=\"block card\"><p>This phone can only see and manage this Mac.</p>\
                 <form method=post action='/ui/mac/disconnect'><input type=hidden name=csrf value=\"{csrf}\">\
                 <button class=\"btn-ghost danger\">Disconnect phone</button></form></section></main>",
                page::brand(),
            ),
        );
    }
    let phone_access = mobile_panel(&s, &headers, &session, "mac");
    Screen::new(Section::Mac, "Mac")
        .render(
            &s,
            &format!(
                "{}<h1 class=sr-only>Mac</h1>{approvals}<div class=columns><div>{health}\
                 <a class=\"button btn-lg btn-block open-screen\" href=\"/ui/live\">{}<span>Open Orbit Live</span></a>{processes}</div>\
                 <div>{power}{phone_access}{refresh}</div></div>",
                mac_subnav("status"),
                icons::SCREEN,
            ),
        )
        .await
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
