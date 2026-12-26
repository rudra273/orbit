use super::*;
use axum::Json;
use serde_json::{Value, json};
use sqlx::types::Json as DbJson;
use webauthn_rs::prelude::*;

enum Ceremony {
    Register(Option<Uuid>, PasskeyRegistration),
    Login(PasskeyAuthentication),
}
pub(super) struct Challenge(Instant, Ceremony);

fn authenticator(s: &AppState) -> Option<Webauthn> {
    let issuer = s.active_issuer();
    let origin = Url::parse(&issuer).ok()?;
    if origin.scheme() != "https" && origin.domain() != Some("localhost") {
        return None;
    }
    WebauthnBuilder::new(origin.domain()?, &origin)
        .ok()?
        .rp_name("Orbit")
        .build()
        .ok()
}

pub(super) fn control(s: &AppState, h: &HeaderMap, register: bool) -> String {
    if authenticator(s).is_none() {
        return "<div class=callout>Passkeys require Orbit’s private HTTPS address. Turn on <strong>Phone access</strong> under Mac first.</div>"
            .into();
    }
    let issuer = s.active_issuer();
    if local(h) && issuer.starts_with("https://") {
        if register {
            return "<a class=\"button btn-tonal\" href='/ui/setup'>Create passkey on this Mac</a>".into();
        }
        return format!(
            "<a class=\"button btn-lg btn-block\" href='{}/ui/login'>Sign in with passkey</a>",
            esc(&issuer)
        );
    }
    if register {
        "<button type=button class=btn-tonal data-key=register>Add passkey</button>".into()
    } else {
        "<button type=button class=\"btn-lg btn-block\" data-key=login>Sign in with passkey</button>".into()
    }
}

pub(super) async fn handle(
    State(s): State<Arc<AppState>>,
    h: HeaderMap,
    Path(action): Path<String>,
    Json(input): Json<Value>,
) -> Response {
    let mut response = match run(&s, &h, &action, input).await {
        Ok(response) => response,
        Err(e) => {
            tracing::warn!("passkey request rejected: {e}");
            StatusCode::FORBIDDEN.into_response()
        }
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn run(s: &AppState, h: &HeaderMap, action: &str, input: Value) -> anyhow::Result<Response> {
    let issuer = s.active_issuer();
    anyhow::ensure!(
        h.get(header::ORIGIN).is_some_and(|v| v == issuer.as_str()),
        "unexpected origin"
    );
    let wa = authenticator(s).ok_or_else(|| anyhow::anyhow!("no relying party"))?;
    let ui = &s.ui;
    let owner = async {
        let (_, session) = signed_in(s, h).await.ok_or_else(|| anyhow::anyhow!("no session"))?;
        anyhow::ensure!(
            session.fresh && session.csrf_ok(input["csrf"].as_str().unwrap_or_default()),
            "verify again"
        );
        Ok::<_, anyhow::Error>(session.id)
    };
    if action == "finish" {
        let challenge = input["id"].as_str().unwrap_or_default();
        let Challenge(started, state) = ui
            .challenges
            .lock()
            .unwrap()
            .remove(challenge)
            .ok_or_else(|| anyhow::anyhow!("missing challenge"))?;
        anyhow::ensure!(started.elapsed() < Duration::from_secs(120), "expired");
        let credential = input["credential"].clone();
        match state {
            Ceremony::Register(id, state) => {
                if let Some(id) = id {
                    anyhow::ensure!(owner.await? == id, "session changed");
                }
                let key = wa.finish_passkey_registration(&serde_json::from_value(credential)?, &state)?;
                let mut tx = ui.tx().await?;
                let key_id = Uuid::new_v4();
                sqlx::query("insert into orbit_owner_passkeys(tenant_id,id,credential_id,credential,label) values($1,$2,$3,$4,$5)")
                    .bind(ui.tenant).bind(key_id).bind(key.cred_id().as_slice()).bind(DbJson(&key)).bind(device(h)).execute(&mut *tx).await?;
                tx.commit().await?;
                if id.is_none() {
                    return Ok(start(
                        s,
                        h,
                        input["remember"] == true,
                        "Passkey",
                        Some(key_id),
                        StatusCode::NO_CONTENT.into_response(),
                    )
                    .await);
                }
                return Ok(StatusCode::NO_CONTENT.into_response());
            }
            Ceremony::Login(state) => {
                let result = wa.finish_passkey_authentication(&serde_json::from_value(credential)?, &state)?;
                anyhow::ensure!(result.user_verified(), "verification required");
                let mut tx = ui.tx().await?;
                let (id, DbJson(mut key)): (Uuid, DbJson<Passkey>) = sqlx::query_as(
                    "select id,credential from orbit_owner_passkeys where tenant_id=$1 and credential_id=$2 for update",
                )
                .bind(ui.tenant)
                .bind(result.cred_id().as_slice())
                .fetch_one(&mut *tx)
                .await?;
                if key.update_credential(&result) == Some(true) {
                    sqlx::query("update orbit_owner_passkeys set credential=$1 where id=$2 and tenant_id=$3")
                        .bind(DbJson(key))
                        .bind(id)
                        .bind(ui.tenant)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
                return Ok(start(
                    s,
                    h,
                    input["remember"] == true,
                    "Passkey",
                    Some(id),
                    StatusCode::NO_CONTENT.into_response(),
                )
                .await);
            }
        }
    }
    let mut tx = ui.tx().await?;
    let keys: Vec<DbJson<Passkey>> =
        sqlx::query_scalar("select credential from orbit_owner_passkeys where tenant_id=$1")
            .bind(ui.tenant)
            .fetch_all(&mut *tx)
            .await?;
    tx.commit().await?;
    let (options, ceremony) = match action {
        "register" | "setup" => {
            let session = if action == "setup" {
                setup::consume(ui, input["proof"].as_str().unwrap_or_default()).await?;
                None
            } else {
                Some(owner.await?)
            };
            let ids = keys.iter().map(|k| k.cred_id().clone()).collect();
            let (options, state) = wa.start_passkey_registration(ui.tenant, "owner", "Orbit owner", Some(ids))?;
            (serde_json::to_value(options)?, Ceremony::Register(session, state))
        }
        "login" => {
            if keys.is_empty() {
                return Ok(StatusCode::NOT_FOUND.into_response());
            }
            let (options, state) =
                wa.start_passkey_authentication(&keys.into_iter().map(|k| k.0).collect::<Vec<_>>())?;
            (serde_json::to_value(options)?, Ceremony::Login(state))
        }
        _ => anyhow::bail!("invalid request"),
    };
    let id = token::generate(Kind::Session);
    let mut pending = ui.challenges.lock().unwrap();
    pending.retain(|_, c| c.0.elapsed() < Duration::from_secs(120));
    anyhow::ensure!(pending.len() < 128, "too many pending challenges");
    pending.insert(id.clone(), Challenge(Instant::now(), ceremony));
    Ok(Json(json!({"id":id,"options":options["publicKey"]})).into_response())
}
