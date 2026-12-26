//! Owner credentials and browser sessions. MCP grants and scoped phone cookies stay separate.
mod keys;
mod pairing;
mod settings;
mod setup;
use super::*;
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use orbit_auth::token::{self, Kind};
use orbit_core::{Access, access::db};
use sqlx::{PgPool, Postgres, Transaction};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

type Tx = Transaction<'static, Postgres>;
pub struct Owner {
    pool: PgPool,
    tenant: Uuid,
    pub local_port: u16,
    setup: Mutex<Option<setup::Permit>>,
    attempts: Mutex<Vec<Instant>>,
    challenges: Mutex<HashMap<String, keys::Challenge>>,
    pairing: Mutex<Option<pairing::Invite>>,
}

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ui/settings/security", get(settings::screen).post(settings::change))
        .route("/ui/passkey/{action}", post(keys::handle))
        .route("/ui/setup", get(setup::page).post(setup::authorize))
        .route("/ui/enroll", get(setup::enroll))
        .route("/ui/connect", get(pairing::screen).post(pairing::exchange))
        .route("/ui/invite", post(pairing::manage))
        .layer(axum::extract::DefaultBodyLimit::max(65536))
}

impl Owner {
    pub fn new(pool: PgPool, tenant: Uuid) -> Self {
        Self {
            pool,
            tenant,
            local_port: 8787,
            setup: Default::default(),
            attempts: Default::default(),
            challenges: Default::default(),
            pairing: Default::default(),
        }
    }
    async fn tx(&self) -> sqlx::Result<Tx> {
        db::system(&self.pool, self.tenant, &Access::Owner).await
    }
    pub(super) async fn get(&self, value: &str, key: &str) -> Option<Session> {
        let mut tx = self.tx().await.ok()?;
        let (id, csrf, fresh, stale): (Uuid, String, bool, bool) = sqlx::query_as(
            "select id,csrf,verified_at > now()-interval '5 minutes',last_seen < now()-interval '1 minute' from orbit_owner_sessions where tenant_id=$1 and digest=$2 and expires_at>now()",
        )
        .bind(self.tenant)
        .bind(digest(value, key))
        .fetch_optional(&mut *tx)
        .await
        .ok()??;
        if stale {
            sqlx::query("update orbit_owner_sessions set last_seen=now() where tenant_id=$1 and id=$2")
                .bind(self.tenant)
                .bind(id)
                .execute(&mut *tx)
                .await
                .ok()?;
        }
        tx.commit().await.ok()?;
        Some(Session { id, csrf, fresh })
    }
    pub(super) async fn end(&self, id: Uuid) -> sqlx::Result<()> {
        let mut tx = self.tx().await?;
        sqlx::query("delete from orbit_owner_sessions where tenant_id=$1 and id=$2")
            .bind(self.tenant)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }
    async fn preferences(&self) -> sqlx::Result<(Option<String>, i32)> {
        let mut tx = self.tx().await?;
        let result = sqlx::query_as("select password_hash, remember_days from orbit_owner_settings where tenant_id=$1")
            .bind(self.tenant)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or((None, 30));
        tx.commit().await?;
        Ok(result)
    }
    fn allow_attempt(&self) -> bool {
        let mut a = self.attempts.lock().unwrap();
        a.retain(|t| t.elapsed() < Duration::from_secs(60));
        if a.len() >= 8 {
            return false;
        }
        a.push(Instant::now());
        true
    }
}

// Rotating the recovery secret invalidates old browser cookies.
fn digest(value: &str, key: &str) -> Vec<u8> {
    token::hash(&format!("{key}\0{value}"))
}
fn device(h: &HeaderMap) -> String {
    let ua = h.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let os = if ua.contains("Android") {
        "Android"
    } else if ua.contains("Macintosh") {
        "Mac"
    } else if ua.contains("iPhone") {
        "iPhone"
    } else {
        "Device"
    };
    let browser = if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Chrome/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    format!("{os} · {browser}")
}

pub(crate) fn local(h: &HeaderMap) -> bool {
    h.get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<axum::http::uri::Authority>().ok())
        .is_some_and(|a| matches!(a.host(), "localhost" | "127.0.0.1" | "[::1]"))
        && ![
            "forwarded",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-forwarded-proto",
            "tailscale-user-login",
            "x-orbit-remote",
        ]
        .iter()
        .any(|name| h.contains_key(*name))
}
pub(crate) fn recovery(s: &AppState, h: &HeaderMap, key: &str) -> bool {
    local(h) && constant_time_eq(key.as_bytes(), s.owner_key.as_bytes())
}

pub(crate) async fn start(
    s: &AppState,
    h: &HeaderMap,
    remember: bool,
    method: &str,
    passkey: Option<Uuid>,
    response: Response,
) -> Response {
    match create(s, h, remember, method, passkey).await {
        Ok((value, age)) => with_cookie(response, &value, s, age),
        Err(e) => internal(e),
    }
}
pub(super) async fn create(
    s: &AppState,
    h: &HeaderMap,
    remember: bool,
    method: &str,
    passkey: Option<Uuid>,
) -> sqlx::Result<(String, i32)> {
    let ui = &s.ui;
    let age = if remember {
        ui.preferences().await?.1 * 86400
    } else {
        43200
    };
    let value = token::generate(Kind::Session);
    let mut tx = ui.tx().await?;
    let old = h
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(session::from_header)
        .unwrap_or("");
    sqlx::query("delete from orbit_owner_sessions where tenant_id=$1 and (expires_at<=now() or digest=$2)")
        .bind(ui.tenant)
        .bind(digest(old, &s.owner_key))
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into orbit_owner_sessions(tenant_id,id,digest,csrf,device,method,passkey,expires_at) values($1,$2,$3,$4,$5,$6,$7,now()+make_interval(secs=>$8::int))")
        .bind(ui.tenant).bind(Uuid::new_v4()).bind(digest(&value,&s.owner_key)).bind(token::generate(Kind::Session)).bind(device(h)).bind(method).bind(passkey).bind(age).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((value, age))
}

/// Where to go after verifying, so the owner lands on the action that asked for it. Only these
/// names are accepted, never a path from the request.
fn landing(name: Option<&String>) -> Option<&'static str> {
    Some(match name?.as_str() {
        "live" => "/ui/live",
        "mac" => "/ui/mac#mobile",
        "security" => "/ui/settings/security",
        "projects" => "/ui/settings/projects",
        _ => return None,
    })
}

pub(crate) fn verify() -> Response {
    verify_for("1")
}

/// Ask for a recent sign-in, then return to the page `name` stands for in [`landing`].
pub(crate) fn verify_for(name: &str) -> Response {
    html(
        StatusCode::FORBIDDEN,
        "Verify your identity",
        &format!(
            "<main class=auth-shell><div class=auth-card>\
             <div class=auth-card-brand>{}<span class=\"pill warn\">Step-up check</span></div>\
             <h1>Verify your identity</h1>\
             <p class=muted>Sign in again to confirm it’s you, then retry this action within five minutes.</p>\
             <div class=actions style=\"margin-top:1.1rem\"><a class=\"button btn-lg btn-block\" href='/ui/login?verify={}'>Verify now</a></div>\
             </div></main>",
            page::BRAND,
            esc(name)
        ),
    )
}

pub(super) async fn login_page(State(s): State<Arc<AppState>>, h: HeaderMap, Query(q): Query<Form>) -> Response {
    if !q.contains_key("verify") && signed_in(&s, &h).await.is_some() {
        return Redirect::to("/ui").into_response();
    }
    let (password, days) = match s.ui.preferences().await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let recovery = if local(&h) {
        "<details><summary>Use owner key for setup or recovery</summary>\
         <div class=form-stack style=\"margin-top:.75rem\"><div class=field><label for=owner-key>Owner key</label>\
         <input id=owner-key type=password name=owner_key autocomplete=off></div>\
         <button class=secondary name=method value=key>Sign in with owner key</button></div></details>"
    } else {
        ""
    };
    let password = if password.is_some() {
        "<details><summary>Sign in with password</summary>\
         <div class=form-stack style=\"margin-top:.75rem\"><div class=field><label for=owner-pw>Password</label>\
         <input id=owner-pw type=password name=password autocomplete=current-password></div>\
         <button class=secondary name=method value=password>Sign in</button></div></details>"
    } else {
        ""
    };
    let has_key = match setup::has_key(&s.ui).await {
        Ok(k) => k,
        Err(e) => return internal(e),
    };
    let first = !has_key && s.has_https();
    let phone = h
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("Android") || v.contains("iPhone"));
    let (heading, subtitle, passkey) = if first && phone {
        (
            "Connect your phone",
            "Pair from your Mac over Tailscale.",
            "<div class=callout>On your Mac, open <strong>Orbit → Security → Pair device</strong> and scan the QR code with your camera.</div>".into(),
        )
    } else if first {
        let link = if local(&h) {
            "<a class=\"button btn-lg btn-block\" href='/ui/setup'>Set up this Mac</a>".into()
        } else {
            setup::link(&s)
        };
        (
            "Create your first passkey",
            "Start on the Mac running Orbit. Use Touch ID for future sign-ins.",
            link,
        )
    } else {
        (
            "Sign in to Orbit",
            "Your personal memory, projects, and tools.",
            keys::control(&s, &h, false),
        )
    };
    let live = q.get("verify").is_some_and(|v| v == "live");
    let destination = match (q.get("verify"), landing(q.get("verify"))) {
        (Some(name), Some(path)) => {
            format!("<input type=hidden name=destination value={name} data-next=\"{path}\">")
        }
        _ => String::new(),
    };
    let (heading, subtitle) = if live && !first {
        (
            "Verify for Orbit Live",
            "After sign-in, you’ll return to Orbit Live to start sharing your Mac.",
        )
    } else {
        (heading, subtitle)
    };
    let remember = if first && password.is_empty() && recovery.is_empty() {
        String::new()
    } else {
        format!(
            "<label><input type=checkbox id=remember name=remember checked> Remember this browser for {days} days</label>"
        )
    };
    let env_pill = if local(&h) {
        "<span class=pill>Local Mac</span>"
    } else {
        "<span class=\"pill ok\">Tailscale</span>"
    };
    html(
        StatusCode::OK,
        "Sign in to Orbit",
        &format!(
            "<main class=auth-shell><div class=auth-card>\
             <div class=auth-card-brand>{}{env_pill}</div>\
             <h1>{heading}</h1>\
             <p class=muted style=\"font-size:.9rem\">{subtitle}</p>\
             <form method=post action='/ui/login' class=owner-login>\
               {destination}{passkey}{remember}\
               <p role=status id=feedback class=muted style=\"font-size:.86rem;margin:0\"></p>\
               {password}{recovery}\
             </form>\
             <div class=auth-footer>\
               <a href='/ui/mac/pair'>Pair this device</a>\
               <span>Owner access</span>\
             </div>\
             </div></main>",
            page::BRAND
        ),
    )
}

pub(super) async fn login(State(s): State<Arc<AppState>>, h: HeaderMap, RawForm(body): RawForm) -> Response {
    let f = form(&body);
    let method = if recovery(&s, &h, f.get("owner_key").map_or("", String::as_str)) {
        "Owner key"
    } else {
        if !s.ui.allow_attempt() {
            return failure(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many attempts. Wait one minute and try again.",
            );
        }
        let valid = match (f.get("password"), s.ui.preferences().await) {
            (Some(p), Ok((Some(hash), _))) if p.len() <= 1024 => {
                let p = p.clone();
                tokio::task::spawn_blocking(move || {
                    PasswordHash::new(&hash)
                        .is_ok_and(|hash| Argon2::default().verify_password(p.as_bytes(), &hash).is_ok())
                })
                .await
                .unwrap_or(false)
            }
            _ => false,
        };
        if !valid {
            return failure(
                StatusCode::UNAUTHORIZED,
                "Sign-in failed. Check your credentials and try again.",
            );
        }
        "Password"
    };
    start(
        &s,
        &h,
        f.contains_key("remember"),
        method,
        None,
        Redirect::to(landing(f.get("destination")).unwrap_or("/ui")).into_response(),
    )
    .await
}
