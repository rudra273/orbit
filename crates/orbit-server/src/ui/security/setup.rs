//! Authorize a registration on loopback, then perform WebAuthn on Orbit's
//! canonical HTTPS origin. Only a short-lived single-use proof crosses origins.
use super::*;

pub(super) struct Permit {
    issued: Instant,
    digest: Vec<u8>,
    session: Option<Uuid>,
}

pub(super) async fn has_key(ui: &Owner) -> sqlx::Result<bool> {
    let mut tx = ui.tx().await?;
    let found = sqlx::query_scalar("select exists(select 1 from orbit_owner_passkeys where tenant_id=$1)")
        .bind(ui.tenant)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(found)
}

pub(super) fn link(s: &AppState) -> String {
    let port = s.ui.local_port;
    format!("<a class=\"button btn-lg btn-block\" href='http://127.0.0.1:{port}/ui/setup'>Set up this Mac</a>")
}

pub(super) async fn page(State(s): State<Arc<AppState>>, h: HeaderMap, Query(q): Query<Form>) -> Response {
    if !local(&h) || !s.has_https() {
        return to_login();
    }
    // SameSite=Strict omits the local session on the first navigation from
    // HTTPS. Resume from the loopback document before asking for recovery.
    if !q.contains_key("local") && h.get("sec-fetch-site").is_some_and(|v| v == "cross-site") {
        return html(
            StatusCode::OK,
            "Set up Orbit",
            &format!(
                "<main class=auth-shell><div class=auth-card><div class=auth-card-brand>{}</div>\
                 <p class=callout><a id=handoff href='/ui/setup?local=1'>Checking your Mac sign-in…</a></p></div></main>",
                page::BRAND
            ),
        );
    }
    let proof = match signed_in(&s, &h).await {
        Some((_, session)) if session.fresh => format!(
            "<input type=hidden name=csrf value=\"{}\"><div class=\"callout ok\">You’re signed in on this Mac. Continue to save a passkey with your device lock.</div>",
            esc(&session.csrf)
        ),
        _ => "<p class=muted>Enter the owner key once on this Mac. Then follow your browser’s prompt to save a passkey.</p>\
              <div class=field><label for=setup-key>Owner key</label>\
              <input id=setup-key name=owner_key type=password required autocomplete=off autofocus>\
              <span class=field-hint>Use <code>ORBIT_TOKEN</code> from Orbit’s <code>.env</code> file.</span></div>"
            .into(),
    };
    html(
        StatusCode::OK,
        "Set up Orbit",
        &format!(
            "<main class=auth-shell><div class=auth-card>\
             <div class=auth-card-brand>{}<span class=pill>Step 1 of 2</span></div>\
             <h1>Set up this Mac</h1>\
             <form class=form-stack method=post>{proof}<button class=\"btn-lg btn-block\">Continue to passkey</button></form>\
             <div class=auth-footer><a href='/ui/login'>Other sign-in options</a></div>\
             </div></main>",
            page::BRAND
        ),
    )
}

pub(super) async fn authorize(State(s): State<Arc<AppState>>, h: HeaderMap, RawForm(body): RawForm) -> Response {
    let issuer = s.active_issuer();
    if !local(&h) || !issuer.starts_with("https://") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let fields = form(&body);
    let session = if recovery(&s, &h, fields.get("owner_key").map_or("", String::as_str)) {
        None
    } else if let Ok((session, _)) = checked(&s, &h, &body).await
        && session.fresh
    {
        Some(session.id)
    } else {
        return html(
            StatusCode::FORBIDDEN,
            "Set up Orbit",
            &format!(
                "<main class=auth-shell><div class=auth-card><div class=auth-card-brand>{}</div>\
                 <h1>Check your owner key</h1><p class=muted>Orbit couldn’t verify this request.</p>\
                 <a class=\"button secondary btn-block\" href='/ui/setup'>Try again</a></div></main>",
                page::BRAND
            ),
        );
    };
    let secret = token::generate(Kind::Session);
    *s.ui.setup.lock().unwrap() = Some(Permit {
        issued: Instant::now(),
        digest: token::hash(&secret),
        session,
    });
    // The fragment never reaches the HTTP request or access logs. Only
    // navigate to the configured issuer, never a caller-provided return URL.
    html(
        StatusCode::OK,
        "Set up Orbit",
        &format!(
            "<main class=auth-shell><div class=auth-card><div class=auth-card-brand>{}</div>\
             <h1>Opening passkey setup…</h1>\
             <p class=muted>Continuing securely to your private HTTPS address.</p>\
             <a class=\"button btn-lg btn-block\" id=handoff href='{}/ui/enroll#{secret}'>Continue</a></div></main>",
            page::BRAND,
            esc(&issuer)
        ),
    )
}

pub(super) async fn enroll(State(s): State<Arc<AppState>>) -> Response {
    let days = match s.ui.preferences().await {
        Ok((_, days)) => days,
        Err(e) => return internal(e),
    };
    html(
        StatusCode::OK,
        "Set up Orbit",
        &format!(
            "<main class=auth-shell><div class=auth-card>\
             <div class=auth-card-brand>{}<span class=\"pill ok\">Step 2 of 2</span></div>\
             <h1>Create your passkey</h1>\
             <p class=muted>Choose where to save it and confirm with Touch ID or your device lock.</p>\
             <div class=form-stack style=\"margin-top:1rem\">\
               <label><input type=checkbox name=remember id=remember checked> Remember this browser for {days} days</label>\
               <button class=\"btn-lg btn-block\" data-key=setup>Create passkey</button>\
               <p id=feedback role=status class=muted style=\"font-size:.86rem;margin:0\"></p>\
             </div>\
             <div class=auth-footer><a href='/ui/login'>Back to sign-in</a></div>\
             </div></main>",
            page::BRAND
        ),
    )
}

pub(super) async fn consume(ui: &Owner, secret: &str) -> anyhow::Result<()> {
    let permit = {
        let mut pending = ui.setup.lock().unwrap();
        anyhow::ensure!(
            pending
                .as_ref()
                .is_some_and(|p| p.issued.elapsed() < Duration::from_secs(120)
                    && constant_time_eq(&p.digest, &token::hash(secret))),
            "invalid setup proof"
        );
        pending.take().unwrap()
    };
    if let Some(id) = permit.session {
        let mut tx = ui.tx().await?;
        let valid: bool = sqlx::query_scalar(
            "select exists(select 1 from orbit_owner_sessions where tenant_id=$1 and id=$2 and expires_at>now() and verified_at>now()-interval '5 minutes')",
        )
        .bind(ui.tenant)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        anyhow::ensure!(valid, "setup session expired");
    }
    Ok(())
}
