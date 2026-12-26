use super::*;
use crate::ui::{kit, shell::Screen};
use chrono::{DateTime, Utc};
const PATH: &str = "/ui/settings/security";

pub(super) async fn screen(State(s): State<Arc<AppState>>, h: HeaderMap) -> Response {
    let Some((_, session)) = signed_in(&s, &h).await else {
        return to_login();
    };
    match render(&s, &h, &session).await {
        Ok(body) => {
            Screen::setting("Security and devices")
                .script(page::Script::Access)
                .render(&s, &body)
                .await
        }
        Err(e) => internal(e),
    }
}

async fn render(s: &AppState, h: &HeaderMap, session: &Session) -> sqlx::Result<String> {
    let ui = &s.ui;
    let (password, days) = ui.preferences().await?;
    let mut tx = ui.tx().await?;
    type Browser = (Uuid, String, String, DateTime<Utc>, DateTime<Utc>);
    let devices: Vec<Browser> = sqlx::query_as(
        "select id,device,method,last_seen,expires_at from orbit_owner_sessions where tenant_id=$1 and expires_at>now() order by last_seen desc",
    )
    .bind(ui.tenant)
    .fetch_all(&mut *tx)
    .await?;
    let keys: Vec<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
        "select id,label,created_at from orbit_owner_passkeys where tenant_id=$1 order by created_at desc",
    )
    .bind(ui.tenant)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let csrf = format!("<input type=hidden name=csrf value=\"{}\">", esc(&session.csrf));
    let button = |action: &str, id: Uuid, title: &str, cls: &str| {
        format!(
            "<form method=post>{csrf}<input type=hidden name=id value='{id}'><button class=\"{cls}\" name=action value={action}>{title}</button></form>"
        )
    };
    let entry = |title: &str, about: String, action: &str| {
        format!(
            "<li class=entry><span class=row-text><span class=row-title>{}</span>\
             <span class=row-support>{}</span></span>{action}</li>",
            esc(title),
            esc(&about)
        )
    };
    let browsers: String = devices
        .into_iter()
        .map(|(id, name, method, last, expiry)| {
            let action = if id == session.id {
                "<span class=\"tag ok\">This browser</span>".into()
            } else {
                button("revoke", id, "Sign out", "btn-ghost danger")
            };
            entry(
                &name,
                format!(
                    "{method} · active {} UTC · until {}",
                    last.format("%-d %b %H:%M"),
                    expiry.format("%-d %b %Y")
                ),
                &action,
            )
        })
        .collect();
    let credentials: String = keys
        .into_iter()
        .map(|(id, label, created)| {
            entry(
                &label,
                format!("Added {}", created.format("%-d %b %Y")),
                &button("remove", id, "Remove passkey", "btn-ghost danger"),
            )
        })
        .collect();
    let credentials = if credentials.is_empty() {
        "<p class=empty>No passkeys yet.</p>".into()
    } else {
        kit::list(&credentials)
    };
    let control = if session.fresh {
        format!("<div class=actions>{}</div>", keys::control(s, h, true))
    } else {
        String::new()
    };
    let (status, remove) = if password.is_some() {
        (
            "On",
            button("disable", session.id, "Remove password", "btn-ghost danger"),
        )
    } else {
        ("Off", String::new())
    };
    let pair = if s.has_https() {
        format!(
            "<form action='/ui/invite' method=post>{csrf}<button class=btn-tonal name=action value=new>Pair device</button></form>"
        )
    } else {
        "<span class=block-note>Turn on phone access above to pair a device by QR code.</span>".into()
    };
    let mobile_card = crate::ui::mac::mobile_panel(s, h, session, "security");
    let fresh = if session.fresh {
        String::new()
    } else {
        format!(
            "<div class=\"callout warn\">{}<span><a href='/ui/login?verify=security'><strong>Verify your identity</strong></a> before changing credentials, adding passkeys, or pairing a device.</span></div>",
            icons::ALERT
        )
    };
    Ok(format!(
        "<header class=page-head><h1>Security and devices</h1></header>\
         <div class=narrow>{fresh}{mobile_card}{}{}\
         <section class=\"block card\"><h2>Remember this browser</h2>\
           <form class=form-stack method=post>{csrf}\
             <div class=field><label for=remember-days>Days to stay signed in (1–90)</label>\
             <input id=remember-days type=number min=1 max=90 required name=days value='{days}' aria-describedby=remember-hint>\
             <span class=field-hint id=remember-hint>For new sign-ins. Without “Remember”, a sign-in lasts 12 hours.</span></div>\
             <div class=actions><button class=btn-tonal name=action value=days>Save</button></div>\
           </form></section>\
         <section class=\"block card\"><h2>Optional password · {status}</h2>\
           <p>A fallback for when a passkey is not available. Changing or removing it signs out other browsers that used it.</p>\
           <form class=form-stack method=post>{csrf}\
             <div class=field><label for=new-pw>New password (15 or more characters)</label>\
             <input id=new-pw type=password autocomplete=new-password minlength=15 maxlength=256 name=password required></div>\
             <div class=field><label for=confirm-pw>Repeat it</label>\
             <input id=confirm-pw type=password autocomplete=new-password name=confirm required></div>\
             <div class=actions><button class=btn-tonal name=action value=password>Save password</button></div>\
           </form>{remove}</section></div>",
        kit::section(
            "Passkeys",
            "",
            &format!(
                "<p class=block-note>Sign in with Touch ID, Face ID or your device lock. Removing a passkey signs out the browsers that used it.</p>\
                 {credentials}{control}<p id=feedback role=status></p>"
            )
        ),
        kit::section(
            "Signed-in devices",
            "",
            &format!(
                "<p class=block-note>Signing out works at once. For a lost device, remove its passkey too.</p>{}\
                 <div class=actions>{pair}{}</div>",
                kit::list(&browsers),
                button("all", session.id, "Sign out all browsers", "btn-ghost danger")
            )
        ),
    ))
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
