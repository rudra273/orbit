//! The QR only permits requesting access. The initiating browser must approve
//! the specific claim, and only the claimant knows the redemption secret.
use super::*;
use axum::Json;
use qrcode::{QrCode, render::svg};
use serde_json::{Value, json};

pub(super) struct Invite {
    id: Uuid,
    owner: Uuid,
    created: Instant,
    secret: String,
    claim: Option<Claim>,
}
struct Claim {
    receipt: String,
    code: String,
    device: String,
    approved: bool,
}
impl Invite {
    fn active(&self) -> bool {
        self.created.elapsed() < Duration::from_secs(120)
    }
}

pub(super) async fn manage(State(s): State<Arc<AppState>>, h: HeaderMap, RawForm(body): RawForm) -> Response {
    let (session, f) = match checked(&s, &h, &body).await {
        Ok(data) => data,
        Err(r) => return *r,
    };
    if !session.fresh {
        return verify();
    }
    let issuer = s.active_issuer();
    if !issuer.starts_with("https://") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let action = f.get("action").map(String::as_str).unwrap_or("");
    let mut pending = s.ui.pairing.lock().unwrap();
    if action == "new" {
        let id = Uuid::new_v4();
        let secret = token::generate(Kind::Session);
        let url = format!("{issuer}/ui/connect#{secret}");
        let Ok(qr) = QrCode::new(&url) else {
            return failure(StatusCode::BAD_REQUEST, "Cannot generate pairing code.");
        };
        let svg = qr.render::<svg::Color>().min_dimensions(300, 300).build();
        let svg = svg.trim_start_matches("<?xml version=\"1.0\" standalone=\"yes\"?>");
        *pending = Some(Invite {
            id,
            owner: session.id,
            created: Instant::now(),
            secret,
            claim: None,
        });
        return html(
            StatusCode::OK,
            "Pair device",
            &format!(
                "<main class=auth-shell><div class=auth-card>\
                 <div class=auth-card-brand>{}<span class=\"pill ok\">2 min expiry</span></div>\
                 <h1>Pair device</h1>\
                 <p class=muted style=\"font-size:.88rem\">Scan with your phone on Tailscale, or <a href='{}' target=_blank rel=noreferrer>open in this browser</a>. Then verify the 6-character code.</p>\
                 <div class=pair-qr>{svg}</div>\
                 <div id=pair-code class=pair-code hidden></div>\
                 <p id=feedback role=status class=callout>Waiting for a device to scan…</p>\
                 <form id=invite method=post action='/ui/invite' class=form-stack>\
                   <input type=hidden name=csrf value=\"{}\"><input type=hidden name=id value=\"{id}\">\
                   <input type=hidden name=code>\
                   <button hidden class=\"btn-lg btn-block\" name=action value=approve>Approve full owner access</button>\
                   <button class=\"secondary btn-block\" name=action value=cancel>Cancel</button>\
                 </form>\
                 </div></main>",
                page::BRAND,
                esc(&url),
                esc(&session.csrf)
            ),
        );
    }
    let Some(inv) = pending
        .as_mut()
        .filter(|i| i.active() && i.owner == session.id && f.get("id") == Some(&i.id.to_string()))
    else {
        return StatusCode::GONE.into_response();
    };
    match action {
        "status" => return Json(inv.claim.as_ref().map(|c| json!({"code":c.code,"device":c.device}))).into_response(),
        "cancel" => *pending = None,
        "approve" => {
            let Some(c) = inv.claim.as_mut().filter(|c| Some(&c.code) == f.get("code")) else {
                return StatusCode::CONFLICT.into_response();
            };
            c.approved = true;
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    }
    Redirect::to("/ui/settings/security").into_response()
}

pub(super) async fn screen() -> Response {
    html(
        StatusCode::OK,
        "Pair device",
        &format!(
            "<main class=auth-shell><div class=auth-card>\
             <div class=auth-card-brand>{}<span class=\"pill ok\">Tailscale</span></div>\
             <h1>Connect to Orbit</h1>\
             <div id=pair-code class=pair-code hidden></div>\
             <p id=feedback role=status class=callout>Requesting approval from your Mac…</p>\
             <div class=auth-footer><a href='/ui/login'>Back to sign-in</a></div>\
             </div></main>",
            page::BRAND
        ),
    )
}

pub(super) async fn exchange(State(s): State<Arc<AppState>>, h: HeaderMap, Json(f): Json<Value>) -> Response {
    let issuer = s.active_issuer();
    if !h.get(header::ORIGIN).is_some_and(|v| v == issuer.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let owner = {
        let mut pending = s.ui.pairing.lock().unwrap();
        let Some(i) = pending.as_mut().filter(|i| i.active()) else {
            return StatusCode::GONE.into_response();
        };
        if i.claim.is_none() && f["secret"] == i.secret {
            let receipt = token::generate(Kind::Session);
            let code = Uuid::new_v4().simple().to_string()[..6].to_uppercase();
            let response = Json(json!({"receipt":receipt,"code":code})).into_response();
            i.claim = Some(Claim {
                receipt,
                code,
                device: device(&h),
                approved: false,
            });
            return response;
        }
        let Some(c) = i.claim.as_ref().filter(|c| f["receipt"] == c.receipt) else {
            return StatusCode::FORBIDDEN.into_response();
        };
        if !c.approved {
            return StatusCode::ACCEPTED.into_response();
        }
        pending.take().unwrap().owner
    };
    let Ok(mut tx) = s.ui.tx().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let valid = sqlx::query_scalar::<_, bool>(
        "select exists(select 1 from orbit_owner_sessions where tenant_id=$1 and id=$2 and expires_at>now())",
    )
    .bind(s.ui.tenant)
    .bind(owner)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(false);
    drop(tx);
    if !valid {
        return StatusCode::FORBIDDEN.into_response();
    }
    start(&s, &h, true, "QR pairing", None, StatusCode::NO_CONTENT.into_response()).await
}
