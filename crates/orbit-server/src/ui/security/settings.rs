use super::*;
use chrono::{DateTime, Utc};
const PATH: &str = "/ui/settings/security";

pub(super) async fn screen(State(s): State<Arc<AppState>>, h: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&s, &h).await else {
        return to_login();
    };
    match render(&s, &h, &session).await {
        Ok(body) => layout("Security", &session, &body),
        Err(e) => internal(e),
    }
}

async fn render(s: &AppState, h: &HeaderMap, session: &Session) -> sqlx::Result<String> {
    let ui = &s.ui;
    let (password, days) = ui.preferences().await?;
    let mut tx = ui.tx().await?;
    type Browser = (Uuid, String, String, DateTime<Utc>, DateTime<Utc>);
    let devices:Vec<Browser> = sqlx::query_as("select id,device,method,last_seen,expires_at from orbit_owner_sessions where tenant_id=$1 and expires_at>now() order by last_seen desc")
        .bind(ui.tenant).fetch_all(&mut *tx).await?;
    let keys: Vec<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
        "select id,label,created_at from orbit_owner_passkeys where tenant_id=$1 order by created_at desc",
    )
    .bind(ui.tenant)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let csrf = format!("<input type=hidden name=csrf value=\"{}\">", esc(&session.csrf));
    let button = |action: &str, id: Uuid, title: &str| {
        format!(
            "<form method=post>{csrf}<input type=hidden name=id value='{id}'><button class=secondary name=action value={action}>{title}</button></form>"
        )
    };
    let mut browsers = String::new();
    for (id, name, method, last, expiry) in devices {
        let action = if id == session.id {
            "<strong>This browser</strong>".into()
        } else {
            button("revoke", id, "Revoke")
        };
        browsers += &format!(
            "<div class=security-row><div><b>{} · {}</b><br><span class=muted>Last active {} UTC · Expires {}</span></div>{action}</div>",
            esc(&name),
            esc(&method),
            last.format("%d %b %H:%M"),
            expiry.format("%d %b %Y")
        );
    }
    let mut credentials = String::new();
    for (id, label, created) in keys {
        credentials += &format!(
            "<div class=security-row><div>{} · Added {} UTC</div>{}</div>",
            esc(&label),
            created.format("%d %b %Y %H:%M"),
            button("remove", id, "Remove passkey")
        );
    }
    let control = if session.fresh {
        keys::control(s, h, true)
    } else {
        String::new()
    };
    let (status, remove) = if password.is_some() {
        ("Enabled", button("disable", session.id, "Remove password"))
    } else {
        ("Off", String::new())
    };
    let pair = if s.issuer.starts_with("https://") {
        format!("<form action='/ui/invite' method=post>{csrf}<button name=action value=new>Pair device</button></form>")
    } else {
        "<p>Start Orbit with <code>make mobile</code> for QR pairing.</p>".into()
    };
    let fresh = if session.fresh {
        ""
    } else {
        "<p class=notice><a href='/ui/login?verify=1'>Verify your identity</a> before changing credentials or pairing a device.</p>"
    };
    Ok(format!("<header class=page-head><p class=eyebrow>Settings</p><h1>Security</h1><p class=lede>Manage how you sign in to Orbit.</p>{fresh}</header>
    <section class=panel><h2>Passkeys</h2><p>Use Touch ID, fingerprint or your device lock. Removing a passkey signs out browsers using that key.</p>{credentials}{control}<p id=feedback role=status></p></section>
    <section class=panel><h2>Trusted browsers</h2><p>Revoking a session signs that browser out. For a lost device, also remove its passkey and change any saved password.</p>{browsers}
    <div class=actions>{pair}{}</div></section>
    <section class=panel><h2>Remember this browser</h2><form method=post>{csrf}<div class=actions><label>Days for future sign-ins <input type=number min=1 max=90 required name=days value='{days}'></label><button name=action value=days>Save</button></div></form><p class=muted>Without Remember, sessions last 12 hours.</p></section>
    <section class=panel><h2>Optional password · {status}</h2><p>Changing or removing this password signs out other browsers using it.</p>
    <form method=post>{csrf}<label>New password · at least 15 characters<input type=password autocomplete=new-password minlength=15 maxlength=256 name=password required></label>
    <label>Confirm password<input type=password autocomplete=new-password name=confirm required></label><button name=action value=password>Save password</button></form>{remove}</section>",button("all",session.id,"Sign out all browsers")))
}

pub(super) async fn change(State(s): State<Arc<AppState>>, h: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, f) = match checked(&s, &h, &body).await {
        Ok(data) => data,
        Err(r) => return *r,
    };
    let action = f.get("action").map(String::as_str).unwrap_or("");
    if !session.fresh && action != "revoke" && action != "all" {
        return verify();
    }
    match update(&s.ui, &session, &f, action).await {
        Ok(true) if action == "all" => with_cookie(to_login(), "", &s, 0),
        Ok(true) => Redirect::to(PATH).into_response(),
        Ok(false) => failure(
            StatusCode::BAD_REQUEST,
            "Check that both passwords match and have at least 15 characters, or review your selection.",
        ),
        Err(e) => internal(e),
    }
}

async fn update(ui: &Owner, session: &Session, f: &Form, action: &str) -> anyhow::Result<bool> {
    let hash = if action == "password" {
        let Some(p) = f
            .get("password")
            .filter(|p| Some(*p) == f.get("confirm") && (15..=256).contains(&p.chars().count()))
        else {
            return Ok(false);
        };
        let p = p.clone();
        Some(
            tokio::task::spawn_blocking(move || {
                Argon2::default()
                    .hash_password(p.as_bytes(), &SaltString::generate(&mut OsRng))
                    .map(|v| v.to_string())
                    .map_err(|_| anyhow::anyhow!("password hashing failed"))
            })
            .await??,
        )
    } else {
        None
    };
    let id = f.get("id").and_then(|v| v.parse::<Uuid>().ok());
    let mut tx = ui.tx().await?;
    match action {
        "password" | "disable" => {
            sqlx::query("insert into orbit_owner_settings(tenant_id,password_hash) values($1,$2) on conflict(tenant_id) do update set password_hash=excluded.password_hash").bind(ui.tenant).bind(hash).execute(&mut *tx).await?;
            sqlx::query("delete from orbit_owner_sessions where tenant_id=$1 and method='Password' and id<>$2")
                .bind(ui.tenant)
                .bind(session.id)
                .execute(&mut *tx)
                .await?;
        }
        "days" => {
            let Some(days) = f
                .get("days")
                .and_then(|v| v.parse::<i32>().ok())
                .filter(|v| (1..=90).contains(v))
            else {
                return Ok(false);
            };
            sqlx::query("insert into orbit_owner_settings(tenant_id,remember_days) values($1,$2) on conflict(tenant_id) do update set remember_days=excluded.remember_days").bind(ui.tenant).bind(days).execute(&mut *tx).await?;
        }
        "remove" => {
            sqlx::query("delete from orbit_owner_passkeys where tenant_id=$1 and id=$2")
                .bind(ui.tenant)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        "revoke" | "all" => {
            sqlx::query("delete from orbit_owner_sessions where tenant_id=$1 and ($2 or id=$3)")
                .bind(ui.tenant)
                .bind(action == "all")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        _ => return Ok(false),
    }
    tx.commit().await?;
    Ok(true)
}
