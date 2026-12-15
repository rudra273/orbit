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
    format!("<a class=button href='http://127.0.0.1:{port}/ui/setup'>Set up this Mac</a>")
}

pub(super) async fn page(State(s): State<Arc<AppState>>, h: HeaderMap, Query(q): Query<Form>) -> Response {
    if !local(&h) || !s.issuer.starts_with("https://") {
        return to_login();
    }
    // SameSite=Strict omits the local session on the first navigation from
    // HTTPS. Resume from the loopback document before asking for recovery.
    if !q.contains_key("local") && h.get("sec-fetch-site").is_some_and(|v| v == "cross-site") {
        return html(
            StatusCode::OK,
            "Set up Orbit",
            "<main class=standalone><a id=handoff href='/ui/setup?local=1'>Checking your Mac sign-in…</a></main>",
        );
    }
    let proof = match signed_in(&s,&h).await {
        Some((_,session)) if session.fresh=>format!("<input type=hidden name=csrf value=\"{}\"><p>You're signed in on this Mac. Continue to save a passkey with your device lock.</p>",esc(&session.csrf)),
        _=>"<p>Enter the owner key once on this Mac. Then follow your browser’s prompt to save a passkey.</p><label>Owner key<input name=owner_key type=password required autocomplete=off autofocus></label><p class=hint>Use ORBIT_TOKEN from Orbit’s .env file.</p>".into()
    };
    html(
        StatusCode::OK,
        "Set up Orbit",
        &format!(
            "<main class=standalone>{}<h1>Set up this Mac</h1><form class=auth-form method=post>{proof}<button>Continue to passkey</button></form><p><a href='/ui/login'>Other sign-in options</a></p></main>",
            page::BRAND
        ),
    )
}

pub(super) async fn authorize(State(s): State<Arc<AppState>>, h: HeaderMap, RawForm(body): RawForm) -> Response {
    if !local(&h) || !s.issuer.starts_with("https://") {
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
            "<main class=standalone><h1>Check your owner key</h1><p>Orbit couldn’t verify this request.</p><a href='/ui/setup'>Try again</a></main>",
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
            "<main class=standalone><p>Opening passkey setup…</p><a id=handoff href='{}/ui/enroll#{secret}'>Continue</a></main>",
            esc(&s.issuer)
        ),
    )
}

pub(super) async fn enroll(State(s): State<Arc<AppState>>) -> Response {
    let days = match s.ui.preferences().await {
        Ok((_, days)) => days,
        Err(e) => return internal(e),
    };
    html(StatusCode::OK,"Set up Orbit",&format!("<main class=standalone>{}<h1>Create your passkey</h1><p>Choose where to save it and confirm with Touch ID or your device lock.</p>
    <div class=auth-form><label><input type=checkbox name=remember id=remember checked> Remember this browser for {days} days</label>
    <button data-key=setup>Create passkey</button><p id=feedback role=status></p></div><a href='/ui/login'>Back to sign-in</a></main>",page::BRAND))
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
        let valid:bool=sqlx::query_scalar("select exists(select 1 from orbit_owner_sessions where tenant_id=$1 and id=$2 and expires_at>now() and verified_at>now()-interval '5 minutes')")
            .bind(ui.tenant).bind(id).fetch_one(&mut *tx).await?;
        anyhow::ensure!(valid, "setup session expired");
    }
    Ok(())
}
