//! The whole path a client takes, through the real router: discovery, the consent page, the
//! code exchange, MCP calls under the grant, scope challenges, and revocation.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Response, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use orbit_core::{AuthorRole, Integrity, Sensitivity};
use orbit_ledger::{IncomingEvent, SourceSpec, admit};
use orbit_memory::ProjectHints;
use orbit_server::{AppState, routes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const T: Uuid = Uuid::from_u128(0x0a7);
const OWNER_KEY: &str = "owner-key-for-tests-0123456789abcdef";
const ORIGIN: &str = "http://127.0.0.1:8787";
const CLIENT: &str = "test-client";
const REDIRECT: &str = "http://127.0.0.1/callback";
const VERIFIER: &str = "a-verifier-that-is-long-enough-for-rfc-7636-0123456789";

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response: Response<Body> = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, 1 << 24).await.unwrap();
    (parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned())
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::HOST, "127.0.0.1:8787")
        .body(Body::empty())
        .unwrap()
}

fn form(uri: &str, fields: &[(&str, &str)]) -> Request<Body> {
    let body = fields
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    Request::post(uri)
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

fn owner_json(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::AUTHORIZATION, format!("Bearer {OWNER_KEY}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// A `tools/call` to `/mcp`.
fn tool(token: &str, name: &str, arguments: Value) -> Request<Body> {
    let message = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {
            "name": name,
            "arguments": arguments,
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "0" },
                "io.modelcontextprotocol/clientCapabilities": {}
            }
        }
    });
    Request::post("/mcp")
        .header(header::HOST, "127.0.0.1:8787")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", "tools/call")
        .header("mcp-name", name)
        .body(Body::from(message.to_string()))
        .unwrap()
}

fn urlencode(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Two projects with one conversation each, recorded through REST ingest by folder.
async fn brain(app: &Router, state: &AppState, pool: &PgPool) {
    for (name, dir) in [("Orbit", "/work/orbit"), ("Atlas", "/work/atlas")] {
        let hints = ProjectHints {
            folder: Some(dir.into()),
            ..Default::default()
        };
        state.memory.bind_project(name, &hints).await.unwrap();
    }
    for (dir, text) in [
        (
            "/work/orbit",
            "Orbit stores its memory in PostgreSQL. Marker ORBITSEEN-1.",
        ),
        (
            "/work/atlas",
            "Atlas stores its memory in MongoDB. Marker ATLASHIDDEN-2.",
        ),
    ] {
        let event = IncomingEvent {
            seq: 0,
            author_role: AuthorRole::User,
            author_ref: None,
            occurred_at: Utc::now(),
            content: text.into(),
            idempotency_key: dir.into(),
            integrity: Integrity::UserDirect,
            sensitivity: Sensitivity::Work,
        };
        admit(event.clone()).unwrap();
        let source = SourceSpec {
            kind: "conversation".into(),
            external_ref: dir.into(),
            app: Some("claude-code".into()),
            model: None,
            title: None,
            meta: serde_json::Map::from_iter([("cwd".to_string(), json!(dir))]),
        };
        let (status, _, body) = send(
            app,
            owner_json(
                "POST",
                "/v1/ingest/events",
                json!({ "source": source, "events": [event] }),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let raw = orbit_index::RawIndexer::new(pool.clone(), T);
    while raw.run_once(100).await.unwrap() > 0 {}
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_client_connects_reads_its_grant_and_loses_it(pool: PgPool) {
    exercise(pool, false).await;
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn mobile_keeps_local_oauth_and_separates_https_tokens(pool: PgPool) {
    exercise(pool, true).await;
}

async fn exercise(pool: PgPool, mobile: bool) {
    let public = "https://mac.example.ts.net:8787";
    let mut state = AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        if mobile { public } else { ORIGIN },
        None,
    );
    if mobile {
        state.enable_local_mcp("127.0.0.1:8787".parse().unwrap()).unwrap();
    }
    let state = Arc::new(state);
    let app = routes::router(state.clone(), vec!["127.0.0.1".into(), "mac.example.ts.net".into()]);
    if mobile {
        for host in ["mac.example.ts.net:8787", "untrusted.example", "127.0.0.1:8787"] {
            let mut req = get("/.well-known/oauth-protected-resource/mcp");
            req.headers_mut().insert(header::HOST, host.parse().unwrap());
            if host.starts_with("127.") {
                req.headers_mut().insert("x-forwarded-proto", "https".parse().unwrap());
            }
            let metadata: Value = serde_json::from_str(&send(&app, req).await.2).unwrap();
            assert_eq!(metadata["resource"], format!("{public}/mcp"));
        }
    }
    brain(&app, &state, &pool).await;

    // Discovery: an unauthenticated MCP call points at the resource metadata.
    let (status, headers, _) = send(&app, tool("", "orbit_recall", json!({ "query": "x" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let challenge = headers[header::WWW_AUTHENTICATE].to_str().unwrap();
    assert!(challenge.contains("resource_metadata=\"http://127.0.0.1:8787/.well-known/oauth-protected-resource/mcp\""));
    let (_, _, prm) = send(&app, get("/.well-known/oauth-protected-resource/mcp")).await;
    let prm: Value = serde_json::from_str(&prm).unwrap();
    assert_eq!(prm["resource"], "http://127.0.0.1:8787/mcp");
    let (_, _, asm) = send(&app, get("/.well-known/oauth-authorization-server")).await;
    let asm: Value = serde_json::from_str(&asm).unwrap();
    assert_eq!(asm["issuer"], ORIGIN);
    assert_eq!(asm["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(asm["authorization_response_iss_parameter_supported"], true);

    // The owner key is not an MCP credential.
    let (status, _, _) = send(&app, tool(OWNER_KEY, "orbit_recall", json!({ "query": "x" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The owner pre-registers the client; it asks for authorization.
    let (status, _, body) = send(
        &app,
        owner_json(
            "POST",
            "/v1/clients",
            json!({ "client_id": CLIENT, "client_name": "Test <Client>", "redirect_uris": [REDIRECT] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()));
    let params = [
        ("response_type", "code"),
        ("client_id", CLIENT),
        ("redirect_uri", "http://127.0.0.1:53682/callback"),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("state", "s-123"),
        ("resource", "http://127.0.0.1:8787/mcp"),
    ];
    let query = params
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let (status, headers, page) = send(&app, get(&format!("/oauth/authorize?{query}"))).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Test &lt;Client&gt;"), "names are escaped");
    assert!(page.contains("<code>127.0.0.1</code>"), "the redirect host is shown");
    assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("form-action 'self' http://127.0.0.1:53682;")
    );

    // An unregistered redirect URI is refused on the page, never redirected to.
    let bad = query.replace("127.0.0.1%3A53682", "evil.example");
    let (status, headers, _) = send(&app, get(&format!("/oauth/authorize?{bad}"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(headers.get(header::LOCATION).is_none());

    // The owner approves Orbit only, with the owner key.
    let orbit = state
        .memory
        .projects()
        .await
        .unwrap()
        .into_iter()
        .find(|(_, n)| n == "Orbit")
        .unwrap()
        .0
        .to_string();
    let mut fields: Vec<(&str, &str)> = params.to_vec();
    fields.extend([
        ("owner_key", "wrong"),
        ("decision", "approve"),
        ("profile", "coding_agent"),
        ("project", orbit.as_str()),
        ("ceiling", "work"),
        ("days", "30"),
    ]);
    let (status, _, _) = send(&app, form("/oauth/authorize", &fields)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    fields[7] = ("owner_key", OWNER_KEY);
    let (status, headers, _) = send(&app, form("/oauth/authorize", &fields)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = reqwest::Url::parse(headers[header::LOCATION].to_str().unwrap()).unwrap();
    let q: std::collections::HashMap<_, _> = location.query_pairs().into_owned().collect();
    assert_eq!(q["state"], "s-123");
    assert_eq!(q["iss"], ORIGIN);
    let code = q["code"].clone();

    // The code becomes tokens, once.
    let exchange = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("client_id", CLIENT),
        ("redirect_uri", "http://127.0.0.1:53682/callback"),
        ("code_verifier", VERIFIER),
        ("resource", "http://127.0.0.1:8787/mcp"),
    ];
    let (status, headers, body) = send(&app, form("/oauth/token", &exchange)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let tokens: Value = serde_json::from_str(&body).unwrap();
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let (status, _, body) = send(&app, form("/oauth/token", &exchange)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("invalid_grant"));
    // Reusing the code revoked what it issued; refresh with a fresh pair instead.
    let refresh = [
        ("grant_type", "refresh_token"),
        ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
        ("client_id", CLIENT),
    ];
    let (status, _, _) = send(&app, form("/oauth/token", &refresh)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the family was revoked");
    let (status, _, _) = send(&app, tool(&access, "orbit_recall", json!({ "query": "x" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A second authorization, used properly.
    let (_, headers, _) = send(&app, form("/oauth/authorize", &fields)).await;
    let location = reqwest::Url::parse(headers[header::LOCATION].to_str().unwrap()).unwrap();
    let code: String = location
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let mut exchange = exchange.to_vec();
    exchange[1] = ("code", code.as_str());
    let (_, _, body) = send(&app, form("/oauth/token", &exchange)).await;
    let tokens: Value = serde_json::from_str(&body).unwrap();
    let access = tokens["access_token"].as_str().unwrap().to_string();

    if mobile {
        let mut req = tool(&access, "orbit_recall", json!({"query":"x"}));
        req.headers_mut()
            .insert(header::HOST, "mac.example.ts.net:8787".parse().unwrap());
        assert_eq!(send(&app, req).await.0, StatusCode::UNAUTHORIZED);
        let mut req = form(
            "/oauth/token",
            &[
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT),
                ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
            ],
        );
        req.headers_mut()
            .insert(header::HOST, "mac.example.ts.net:8787".parse().unwrap());
        assert_eq!(send(&app, req).await.0, StatusCode::BAD_REQUEST);
    }
    // MCP under the grant: Orbit is visible, Atlas is not.
    let (status, _, body) = send(&app, tool(&access, "orbit_recall", json!({ "query": "memory marker" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("ORBITSEEN-1"), "{body}");
    assert!(!body.contains("ATLASHIDDEN-2"), "{body}");
    let (_, _, body) = send(
        &app,
        tool(
            &access,
            "orbit_project",
            json!({ "action": "resolve", "hints": { "folder": "/work/atlas" } }),
        ),
    )
    .await;
    assert!(
        body.contains("\\\"project\\\":null") || body.contains("\"project\":null"),
        "{body}"
    );

    // A read-only static token gets a scope challenge for a write, naming the scope.
    let (status, _, body) = send(
        &app,
        owner_json(
            "POST",
            "/v1/grants",
            json!({ "client_id": "local-model", "profile": "read_only", "projects": ["Orbit"] }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let readonly = created["token"].as_str().unwrap().to_string();
    let (status, headers, _) = send(
        &app,
        tool(
            &readonly,
            "orbit_remember",
            json!({ "content": "x", "said_by": "assistant" }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let challenge = headers[header::WWW_AUTHENTICATE].to_str().unwrap();
    assert!(challenge.contains("error=\"insufficient_scope\"") && challenge.contains("scope=\"orbit:write\""));
    let (status, _, _) = send(
        &app,
        tool(
            &readonly,
            "orbit_project",
            json!({ "action": "bind", "hints": { "name": "Orbit" } }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "binding is a write");

    // The owner lists and revokes; the next call is refused.
    let (_, _, body) = send(&app, owner_json("GET", "/v1/grants", json!(null))).await;
    let grants: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(grants.as_array().unwrap().len(), 3);
    let id = created["grant"]["id"].as_str().unwrap();
    let (status, _, body) = send(&app, owner_json("DELETE", &format!("/v1/grants/{id}"), json!(null))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, _) = send(&app, tool(&readonly, "orbit_recall", json!({ "query": "x" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // RFC 7009 revocation of the OAuth client's refresh token takes its access token with it.
    let (status, _, _) = send(
        &app,
        form("/oauth/revoke", &[("token", tokens["refresh_token"].as_str().unwrap())]),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(&app, tool(&access, "orbit_recall", json!({ "query": "x" }))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
