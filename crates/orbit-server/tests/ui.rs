//! The owner's UI through the real router: sign-in, browsing an inference down to the words it
//! rests on, confirming it from the review queue, and the guards (session, CSRF, escaping).
//! Needs PostgreSQL.

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, Response, StatusCode, header},
};
use chrono::{Duration, TimeZone, Utc};
use orbit_core::{AuthorRole, Integrity, Sensitivity};
use orbit_ledger::{IncomingEvent, Ledger, SourceSpec, admit};
use orbit_memory::{Act, ClaimProposal, EntityRef, Judgment, Memory, Object, QuoteRef, Speaker, When};
use orbit_server::{AppState, routes};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const T: Uuid = Uuid::from_u128(0x0b1);
const OWNER_KEY: &str = "owner-key-for-ui-tests-0123456789abcdef";

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response: Response<Body> = app.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, 1 << 24).await.unwrap();
    (parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned())
}

fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut r = Request::get(uri).header(header::HOST, "localhost");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::empty()).unwrap()
}

fn post(uri: &str, cookie: Option<&str>, fields: &[(&str, &str)]) -> Request<Body> {
    let body: String = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish();
    let mut r = Request::post(uri)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::from(body)).unwrap()
}

/// The value of `name=…"` in the page's first matching hidden field.
fn field(page: &str, name: &str) -> String {
    let marker = format!("name={name} value=\"");
    let at = page.find(&marker).expect("field on page") + marker.len();
    page[at..].split('"').next().unwrap().to_string()
}

/// Three projects on PostgreSQL over three days, and the inference judged a pattern.
async fn seed(pool: &PgPool) -> Memory {
    let ledger = Ledger::new(pool.clone(), T);
    let memory = Memory::new(pool.clone(), T);
    for (i, name) in ["Heron", "Quill", "Wren"].into_iter().enumerate() {
        let source = ledger
            .upsert_source(&SourceSpec {
                kind: "conversation".into(),
                external_ref: name.into(),
                app: Some("claude-code".into()),
                model: None,
                title: Some(format!("{name} <planning>")),
                meta: Default::default(),
            })
            .await
            .unwrap();
        let text = format!("{name} will keep its data in PostgreSQL as the database.");
        let ev = ledger
            .append_batch(
                source,
                &[admit(IncomingEvent {
                    seq: 0,
                    author_role: AuthorRole::User,
                    author_ref: None,
                    occurred_at: Utc.with_ymd_and_hms(2026, 6, 1, 9, 0, 0).unwrap() + Duration::days(i as i64),
                    content: text.clone(),
                    idempotency_key: format!("{name}:0"),
                    integrity: Integrity::UserDirect,
                    sensitivity: Sensitivity::Work,
                })
                .unwrap()],
            )
            .await
            .unwrap()[0]
            .evidence_id
            .0;
        memory
            .submit(
                "test",
                &[ev],
                &[ClaimProposal {
                    speaker: Speaker::User,
                    act: Act::Decide,
                    subject: EntityRef {
                        name: name.into(),
                        kind: "project".into(),
                    },
                    predicate: "database".into(),
                    object: Object::Entity(EntityRef {
                        name: "PostgreSQL".into(),
                        kind: "technology".into(),
                    }),
                    negated: false,
                    scope: Default::default(),
                    quotes: vec![QuoteRef {
                        evidence_id: format!("ev_{}", ev.simple()),
                        text: "PostgreSQL as the database".into(),
                    }],
                    referenced: vec![],
                }],
            )
            .await
            .unwrap();
    }
    while let Some(task) = memory.next_consolidation("test").await.unwrap() {
        let verdict = match task.kind.as_str() {
            "induce" => "pattern",
            "associate" => "unrelated",
            _ => "different",
        };
        let judgments: Vec<Judgment> = (0..task.pairs.len().max(task.patterns.len()))
            .map(|pair| Judgment {
                pair,
                verdict: verdict.into(),
                statement: None,
            })
            .collect();
        memory
            .complete_consolidation(&task.task_id, "test", &judgments)
            .await
            .unwrap();
    }
    memory
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn the_owner_signs_in_reads_an_inference_and_confirms_it(pool: PgPool) {
    let memory = seed(&pool).await;
    assert_eq!(memory.reviews_waiting().await.unwrap(), 1);
    let state = Arc::new(AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        "http://localhost:8787",
        None,
    ));
    let app = routes::router(state, vec!["localhost".into()]);

    // Signed out: every page leads to the sign-in form.
    let (status, headers, _) = send(&app, get("/ui", None)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/ui/login");
    let (status, _, _) = send(&app, post("/ui/login", None, &[("owner_key", "wrong")])).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let set = headers[header::SET_COOKIE].to_str().unwrap().to_string();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict") && !set.contains("Secure"),
        "{set}"
    );
    let cookie = set.split(';').next().unwrap().to_string();
    let c = Some(cookie.as_str());

    // Home: review count and script-free layout.
    let (status, headers, home) = send(&app, get("/ui", c)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(home.contains("<b>1</b> waiting for your review"), "{home}");
    let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("form-action 'self'"));
    assert!(!home.contains("<script"));
    assert!(home.contains("Connect a client"));
    let (status, _, clients) = send(&app, get("/ui/clients", c)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(clients.contains("No active client grants."));
    assert!(clients.contains("value=\"antigravity\""));
    let csrf = field(&clients, "csrf");
    let (status, _, preview) = send(
        &app,
        post(
            "/ui/clients/setup",
            c,
            &[
                ("csrf", &csrf),
                ("action", "preview"),
                ("client", "claude-code"),
                ("client", "codex"),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(preview.contains("--client claude-code --client codex"));
    let (status, _, _) = send(
        &app,
        post(
            "/ui/clients/setup",
            c,
            &[("csrf", &csrf), ("action", "apply"), ("client", "codex")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let guesses = home
        .find("Orbit's guesses about you")
        .expect("the inference is shown apart");
    assert!(
        !home[..guesses].contains("tends to choose"),
        "not listed as a fact about you"
    );
    assert!(home[guesses..].contains("tends to choose"));

    // The review queue names the inference and links to its belief.
    let (_, _, queue) = send(&app, get("/ui/review", c)).await;
    assert!(
        queue.contains("inference") && queue.contains("repeated choices"),
        "{queue}"
    );
    let at = queue.find("/ui/belief/bl_").expect("a link") + "/ui/belief/".len();
    let belief_id: String = queue[at..]
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect();

    // The belief, down to the user's own words, escaped.
    let (status, _, page) = send(&app, get(&format!("/ui/belief/{belief_id}"), c)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("needs your confirmation"));
    assert!(page.contains("inferred by Orbit from 3 of your statements"), "{page}");
    assert_eq!(page.matches("<mark>PostgreSQL as the database</mark>").count(), 3);
    assert!(page.contains("Heron &lt;planning&gt;") && !page.contains("Heron <planning>"));
    let csrf = field(&page, "csrf");

    // Posting needs the session's CSRF token.
    let (status, _, _) = send(
        &app,
        post(
            &format!("/ui/belief/{belief_id}"),
            c,
            &[("action", "confirm"), ("csrf", "orb_ui_forged")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = send(
        &app,
        post(
            &format!("/ui/belief/{belief_id}"),
            None,
            &[("action", "confirm"), ("csrf", &csrf)],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "no session: back to sign-in");

    let (status, headers, _) = send(
        &app,
        post(
            &format!("/ui/belief/{belief_id}"),
            c,
            &[
                ("action", "confirm"),
                ("csrf", &csrf),
                ("words", "Yes, PostgreSQL is my usual pick."),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let back = headers[header::LOCATION].to_str().unwrap().to_string();
    assert!(back.starts_with("/ui/about/"), "{back}");
    let (_, _, about) = send(&app, get(&back, c)).await;
    assert!(about.contains("Done:"), "{about}");

    // The owner's own word: stated and confirmed, and the review is settled.
    let me = memory
        .mentioned("I")
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.kind == "self")
        .unwrap();
    let t = memory
        .beliefs(&[me.entity_id], &["tends_to_choose".into()], When::Now)
        .await
        .unwrap();
    assert_eq!((t[0].basis.as_str(), t[0].standing.as_str()), ("stated", "confirmed"));
    assert!(t[0].servable());
    assert_eq!(memory.reviews_waiting().await.unwrap(), 0);

    // Search escapes what it echoes.
    let (_, _, found) = send(&app, get("/ui/search?q=%3Cscript%3Ealert(1)%3C%2Fscript%3E", c)).await;
    assert!(found.contains("&lt;script&gt;") && !found.contains("<script>"));

    // Signing out ends the session.
    let (_, _, home) = send(&app, get("/ui", c)).await;
    let csrf = field(&home, "csrf");
    let (_, headers, _) = send(&app, post("/ui/logout", c, &[("csrf", &csrf)])).await;
    assert!(headers[header::SET_COOKIE].to_str().unwrap().contains("Max-Age=0"));
    let (status, _, _) = send(&app, get("/ui", c)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn the_owner_corrects_and_dismisses(pool: PgPool) {
    let memory = seed(&pool).await;
    let state = Arc::new(AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        "https://orbit.example",
        None,
    ));
    let app = routes::router(state, vec!["localhost".into()]);
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let set = headers[header::SET_COOKIE].to_str().unwrap().to_string();
    assert!(set.contains("Secure"), "over https the cookie is Secure");
    let cookie = set.split(';').next().unwrap().to_string();
    let c = Some(cookie.as_str());

    let heron = memory
        .mentioned("Heron")
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.name == "Heron")
        .unwrap();
    let id = memory
        .beliefs(&[heron.entity_id], &["database".into()], When::Now)
        .await
        .unwrap()[0]
        .id
        .clone();
    let (_, _, page) = send(&app, get(&format!("/ui/belief/{id}"), c)).await;
    let csrf = field(&page, "csrf");
    let (status, _, body) = send(
        &app,
        post(
            &format!("/ui/belief/{id}"),
            c,
            &[
                ("action", "correct"),
                ("csrf", &csrf),
                ("replacement", "SQLite"),
                ("words", "no"),
            ],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the words must contain the value: {body}"
    );
    let (status, _, _) = send(
        &app,
        post(
            &format!("/ui/belief/{id}"),
            c,
            &[("action", "correct"), ("csrf", &csrf), ("replacement", "SQLite")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let now = memory
        .beliefs(&[heron.entity_id], &["database".into()], When::Now)
        .await
        .unwrap();
    assert_eq!((now[0].value.as_str(), now[0].basis.as_str()), ("SQLite", "stated"));
    let (status, _, _) = send(&app, get(&format!("/ui/belief/{id}"), c)).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "the corrected version is no longer believed"
    );

    // Heron's change takes the pattern below the bar; the next consolidation withdraws the
    // inference and settles its review. Dismissing works on whatever is still open.
    memory.refresh_inferences().await.unwrap();
    let (_, _, queue) = send(&app, get("/ui/review", c)).await;
    assert!(queue.contains("Nothing waiting"), "{queue}");
    let review = memory.reviews(10).await.unwrap();
    assert!(review.is_empty());
    let (status, _, _) = send(
        &app,
        post(&format!("/ui/review/{}", Uuid::nil().simple()), c, &[("csrf", &csrf)]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn the_brain_draws_every_belief_and_sums_it_up(pool: PgPool) {
    let memory = seed(&pool).await;

    // The graph: three projects linked to PostgreSQL, and the user's guess about it.
    let graph = memory.brain(400, None).await.unwrap();
    assert_eq!(graph.edges.len(), 4, "{:?}", graph.edges);
    assert_eq!(graph.omitted, 0);
    let postgres = graph.nodes.iter().find(|n| n.label == "PostgreSQL").expect("a node");
    // Three projects use it, and the guess says the user tends to choose it.
    assert_eq!(graph.edges.iter().filter(|e| e.to == postgres.id).count(), 4);
    assert!(
        graph
            .edges
            .iter()
            .all(|e| !e.text.is_empty() && e.text.contains("PostgreSQL"))
    );
    assert!(graph.edges.iter().any(|e| e.basis == "inferred"));
    // Focused on one project: its own link, and what is known about PostgreSQL, not the rest.
    let heron = graph.nodes.iter().find(|n| n.label == "Heron").unwrap().entity.unwrap();
    let around = memory.brain(400, Some(heron)).await.unwrap();
    assert!(around.nodes.iter().any(|n| n.label == "Heron"));
    assert!(!around.nodes.iter().any(|n| n.label == "Quill"), "{:?}", around.nodes);

    // The numbers.
    let o = memory.overview().await.unwrap();
    assert_eq!(o.beliefs, 4);
    assert_eq!(o.projects, 3);
    assert_eq!(o.conversations, 3);
    assert_eq!(o.open_reviews, 1);
    let basis = |b: &str| o.by_basis.iter().find(|(x, _)| x == b).unwrap().1;
    assert_eq!((basis("stated"), basis("inferred")), (3, 1));
    assert_eq!(o.hubs[0].1, "PostgreSQL");

    // A client whose grant admits nothing sees an empty brain.
    let nothing = memory.with_access(orbit_core::Access::Grant(orbit_core::Mask {
        grant_id: Uuid::from_u128(9),
        projects: Some(vec![]),
        include_general: false,
        ceiling: Sensitivity::Personal,
    }));
    assert!(nothing.brain(400, None).await.unwrap().edges.is_empty());
    assert_eq!(nothing.overview().await.unwrap().beliefs, 0);

    // The page, signed in: the drawing, the points, and no script.
    let state = Arc::new(AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        "http://localhost:8787",
        None,
    ));
    let app = routes::router(state, vec!["localhost".into()]);
    let (status, headers, _) = send(&app, get("/ui/brain", None)).await;
    assert_eq!(
        (status, &headers[header::LOCATION]),
        (StatusCode::SEE_OTHER, &"/ui/login".parse().unwrap())
    );
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let c = Some(cookie.as_str());
    let (status, _, page) = send(&app, get("/ui/brain", c)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("<svg class=brain") && page.contains("class=\"e inferred\""),
        "{page}"
    );
    assert!(page.contains("Orbit believes <b>4</b> things"), "{page}");
    assert!(page.contains("made <b>1</b> guess about you"));
    assert!(!page.contains("<script"));
    let (_, _, filtered) = send(&app, get("/ui/brain?basis=inferred", c)).await;
    assert_eq!(filtered.matches("<path class=").count(), 1);
    let (status, _, focused) = send(&app, get(&format!("/ui/brain?focus={}", heron.simple()), c)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(focused.contains("Around <b>Heron</b>") && focused.contains("class=ring"));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn backups_control_memory_writes_without_disabling_reads(pool: PgPool) {
    let state = Arc::new(AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        "http://localhost:8787",
        None,
    ));
    let app = routes::router(state.clone(), vec!["localhost".into()]);
    assert_eq!(send(&app, get("/ui/backups", None)).await.0, StatusCode::SEE_OTHER);

    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap();
    let (_, _, page) = send(&app, get("/ui/backups", Some(cookie))).await;
    let csrf = field(&page, "csrf");
    let action = |value| post("/ui/backups", Some(cookie), &[("csrf", &csrf), ("action", value)]);
    assert_eq!(
        send(&app, post("/ui/backups", Some(cookie), &[("action", "pause")]))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(send(&app, action("pause")).await.0, StatusCode::SEE_OTHER);
    assert!(state.writes.paused());
    let reloaded = orbit_server::writes::WriteGate::new(pool.clone(), T);
    reloaded.load().await.unwrap();
    assert!(reloaded.paused());

    let ingest = || {
        Request::post("/v1/ingest/events")
            .header(header::AUTHORIZATION, format!("Bearer {OWNER_KEY}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"source":{"kind":"conversation","external_ref":"pause-test"},"events":[]}"#,
            ))
            .unwrap()
    };
    assert_eq!(send(&app, ingest()).await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(send(&app, get("/ui/brain", Some(cookie))).await.0, StatusCode::OK);
    assert_eq!(send(&app, action("resume")).await.0, StatusCode::SEE_OTHER);
    assert!(!state.writes.paused());
    assert_eq!(send(&app, ingest()).await.0, StatusCode::OK);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn embedding_settings_gate_both_roles_and_survive_restart(pool: PgPool) {
    use orbit_embed::{EmbedError, EmbedFuture, Embedder, Role, Space};
    use orbit_server::embeddings::{EmbeddingChoice, EmbeddingSettings};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Provider(AtomicUsize);
    impl Embedder for Provider {
        fn embed<'a>(&'a self, space: &'a Space, _: Role, _: &'a [String]) -> EmbedFuture<'a> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(vec![vec![1.0; space.dims]]) })
        }
    }

    let provider = Arc::new(Provider::default());
    let space = Space::hosted("test-hosted-embedding", 1);
    let local = orbit_embed::gemma2::space(256);
    let local_provider = Arc::new(Provider::default());
    let choices = || {
        vec![
            EmbeddingChoice {
                space: space.clone(),
                provider: provider.clone(),
            },
            EmbeddingChoice {
                space: local.clone(),
                provider: local_provider.clone(),
            },
        ]
    };
    let settings = Arc::new(EmbeddingSettings::load(pool.clone(), T, choices()).await.unwrap());
    let mut state = AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        "http://localhost:8787",
        Some(settings.clone()),
    );
    state.embeddings = Some(settings.clone());
    let app = routes::router(Arc::new(state), vec!["localhost".into()]);
    let path = "/ui/settings/embeddings";
    assert_eq!(send(&app, get(path, None)).await.0, StatusCode::SEE_OTHER);
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap();
    let (_, _, page) = send(&app, get(path, Some(cookie))).await;
    let csrf = field(&page, "csrf");
    assert!(page.contains("OpenRouter") && page.contains("test-hosted-embedding"));
    assert_eq!(
        send(&app, post(path, Some(cookie), &[("space", "")])).await.0,
        StatusCode::FORBIDDEN
    );
    let save = |mode| post(path, Some(cookie), &[("csrf", &csrf), ("space", mode)]);
    assert_eq!(send(&app, save("local")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(send(&app, save("")).await.0, StatusCode::SEE_OTHER);
    assert!(
        send(&app, get(path, Some(cookie)))
            .await
            .2
            .contains("Embeddings are off")
    );

    let reloaded = EmbeddingSettings::load(pool.clone(), T, choices()).await.unwrap();
    assert!(reloaded.selected().is_none());
    let inputs = ["test text".into()];
    for role in [Role::Query, Role::Document] {
        assert!(matches!(
            settings.embed(&space, role, &inputs).await,
            Err(EmbedError::Disabled)
        ));
    }
    assert_eq!(provider.0.load(Ordering::Relaxed), 0);
    assert_eq!(send(&app, save(&space.id)).await.0, StatusCode::SEE_OTHER);
    for role in [Role::Query, Role::Document] {
        settings.embed(&space, role, &inputs).await.unwrap();
    }
    assert_eq!(provider.0.load(Ordering::Relaxed), 2);
    assert_eq!(send(&app, save(&local.id)).await.0, StatusCode::SEE_OTHER);
    assert_eq!(settings.selected(), Some(&local));
    let page = send(&app, get(path, Some(cookie))).await.2;
    assert!(page.contains("EmbeddingGemma 2 · 256d") && page.contains("Indexing in the background"));
    for role in [Role::Query, Role::Document] {
        assert!(matches!(
            settings.embed(&space, role, &inputs).await,
            Err(EmbedError::Disabled)
        ));
        assert_eq!(settings.embed(&local, role, &inputs).await.unwrap()[0].len(), 256);
    }
    assert_eq!(provider.0.load(Ordering::Relaxed), 2);
    assert_eq!(local_provider.0.load(Ordering::Relaxed), 2);
    let reloaded = EmbeddingSettings::load(pool.clone(), T, choices()).await.unwrap();
    assert_eq!(reloaded.selected(), Some(&local));

    seed(&pool).await;
    let worker = tokio::spawn(orbit_server::indexing::dense(
        pool.clone(),
        T,
        Arc::new(orbit_server::writes::WriteGate::new(pool.clone(), T)),
        settings.clone(),
    ));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !settings.caught_up(&local).await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the selected model builds an active index");
    worker.abort();
    assert!(local_provider.0.load(Ordering::Relaxed) > 2);
    assert_eq!(provider.0.load(Ordering::Relaxed), 2);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn mac_health_and_one_shot_codex_decisions(pool: PgPool) {
    let mut state = AppState::new(pool, T, OWNER_KEY.into(), "https://localhost", None);
    let token = "ab".repeat(32);
    state.mac.configure(&token).unwrap();
    let app = routes::router(Arc::new(state), vec!["localhost".into()]);
    let companion_post = |path: &str, credential: &str, body: serde_json::Value| {
        Request::post(path)
            .header(header::AUTHORIZATION, format!("Bearer {credential}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    assert_eq!(
        send(&app, post("/ui/mac/check", None, &[])).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(send(&app, get("/ui/mac", None)).await.0, StatusCode::SEE_OTHER);
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = Some(headers[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap());
    let page = send(&app, get("/ui/mac", cookie)).await.2;
    assert!(page.contains("Check performance") && !page.contains("CPU in use"));
    let csrf = field(&page, "csrf");
    assert_eq!(
        send(&app, post("/ui/mac/check", cookie, &[("csrf", "wrong")])).await.0,
        StatusCode::FORBIDDEN
    );
    #[cfg(target_os = "macos")]
    {
        assert_eq!(
            send(&app, post("/ui/mac/check", cookie, &[("csrf", &csrf)])).await.0,
            StatusCode::SEE_OTHER
        );
        let (_, headers, reading) = send(&app, get("/ui/mac", cookie)).await;
        assert!(!headers.contains_key("refresh"));
        assert!(reading.contains("Battery") && reading.contains("Keep awake"));
        assert!(reading.contains("CPU in use") && reading.contains("Thermal state") && reading.contains("Checked "));
        assert_eq!(send(&app, get("/ui/mac", cookie)).await.2, reading);
    }
    for decision in ["allow", "deny"] {
        let request = serde_json::json!({"hook_event_name":"PermissionRequest", "session_id":"sid",
            "cwd":"/project", "tool_name":"Bash", "tool_input":{"command":"echo <tag>"}});
        let mut hook = Box::pin(send(&app, companion_post("/companion/permission", &token, request)));
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(5), &mut hook)
                .await
                .is_err()
        );
        let page = send(&app, get("/ui/mac", cookie)).await.2;
        assert!(page.contains("echo &lt;tag&gt;"));
        let action = page
            .split("action='/ui/mac/decision/")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap();
        let path = format!("/ui/mac/decision/{action}");
        let answer = |csrf| post(&path, cookie, &[("csrf", csrf), ("decision", decision)]);
        assert_eq!(send(&app, answer("wrong")).await.0, StatusCode::FORBIDDEN);
        assert_eq!(send(&app, answer(&csrf)).await.0, StatusCode::SEE_OTHER);
        assert_eq!(hook.await.2, decision);
        assert_eq!(send(&app, answer(&csrf)).await.0, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn phone_pairing_is_single_use_and_scoped_to_my_mac() {
    let pool = PgPool::connect_lazy("postgres://localhost/orbit").unwrap();
    let app = routes::router(
        Arc::new(AppState::new(
            pool,
            T,
            OWNER_KEY.into(),
            "https://mac.test.ts.net:8787",
            None,
        )),
        vec!["localhost".into()],
    );
    let issue = |key| {
        Request::post("/v1/mac/pair")
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(send(&app, issue("wrong")).await.0, StatusCode::UNAUTHORIZED);
    let (_, _, previous) = send(&app, issue(OWNER_KEY)).await;
    let (status, headers, code) = send(&app, issue(OWNER_KEY)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let redeem = |key| post("/ui/mac/pair", None, &[("code", key)]);
    assert_eq!(send(&app, redeem(&previous)).await.0, StatusCode::FORBIDDEN);
    let (status, headers, _) = send(&app, redeem(&code)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let set = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("Secure") && set.contains("Path=/ui/mac"));
    let c = Some(set.split(';').next().unwrap());
    assert_eq!(send(&app, redeem(&code)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, get("/ui/backups", c)).await.0, StatusCode::SEE_OTHER);
    assert_eq!(
        send(&app, get("/ui/settings/projects", c)).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        send(&app, post("/ui/settings/projects", c, &[("action", "add")]))
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(send(&app, get("/ui/agents", c)).await.0, StatusCode::SEE_OTHER);
    assert_eq!(send(&app, get("/ui/live", c)).await.0, StatusCode::SEE_OTHER);
    assert_eq!(
        send(&app, post("/ui/live", c, &[("action", "start")])).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(send(&app, get("/ui/agents/state", c)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&app, get("/ui/agents/live", c)).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        send(&app, post("/ui/agents/history", c, &[("action", "list")])).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        send(&app, post("/ui/agents", c, &[("action", "send")])).await.0,
        StatusCode::SEE_OTHER
    );
    let (status, _, page) = send(&app, get("/ui/mac", c)).await;
    assert_eq!(status, StatusCode::OK);
    let csrf = field(&page, "csrf");
    assert!(page.contains("Check performance"));
    #[cfg(target_os = "macos")]
    assert_eq!(
        send(&app, post("/ui/mac/check", c, &[("csrf", &csrf)])).await.0,
        StatusCode::SEE_OTHER
    );
    #[cfg(target_os = "macos")]
    {
        let change = |action, mode, minutes, token| {
            post(
                "/ui/mac/awake",
                c,
                &[
                    ("csrf", token),
                    ("action", action),
                    ("mode", mode),
                    ("minutes", minutes),
                ],
            )
        };
        let initial = send(&app, get("/ui/mac", c)).await.2;
        assert!(initial.contains("aria-checked=false"));
        assert!(
            initial.contains("Closed-lid mode")
                && initial.contains("value=battery selected")
                && initial.contains("value=180>3 hours")
                && initial.contains("value=240>4 hours (plugged in only)")
                && initial.contains("min=10 max=95 value=20")
                && initial.contains("min=60 max=70 value=65")
        );
        let lid = |token, minutes, floor, ceiling| {
            post(
                "/ui/mac/lid",
                c,
                &[
                    ("csrf", token),
                    ("action", "on"),
                    ("mode", "ac"),
                    ("ready", "yes"),
                    ("floor", floor),
                    ("ceiling", ceiling),
                    ("minutes", minutes),
                ],
            )
        };
        for (floor, ceiling) in [("9", "65"), ("96", "65"), ("20", "59"), ("20", "71"), ("", "65")] {
            assert_eq!(
                send(&app, lid(&csrf, "15", floor, ceiling)).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            send(&app, lid("wrong", "15", "20", "65")).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(send(&app, lid(&csrf, "0", "20", "65")).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            send(
                &app,
                post(
                    "/ui/mac/lid",
                    c,
                    &[("csrf", &csrf), ("action", "on"), ("mode", "ac"), ("minutes", "15")]
                )
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(&app, change("on", "ac", "15", "invalid")).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&app, change("on", "ac", "-1", &csrf)).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(&app, change("on", "ac", "15", &csrf)).await.0,
            StatusCode::SEE_OTHER
        );
        let enabled = send(&app, get("/ui/mac", c)).await.2;
        assert!(enabled.contains("On · Plugged in only"));
        assert_eq!(send(&app, lid(&csrf, "15", "20", "65")).await.0, StatusCode::CONFLICT);
        assert_eq!(
            send(&app, change("update", "any", "0", &csrf)).await.0,
            StatusCode::SEE_OTHER
        );
        assert!(
            send(&app, get("/ui/mac", c))
                .await
                .2
                .contains("On · Power or battery · until turned off")
        );
        assert_eq!(
            send(&app, change("off", "any", "0", &csrf)).await.0,
            StatusCode::SEE_OTHER
        );
        assert_eq!(send(&app, get("/ui/mac", c)).await.2, initial);
    }
    let stale = format!("/ui/mac/decision/{}", Uuid::nil());
    assert_eq!(
        send(&app, post(&stale, c, &[("csrf", "wrong"), ("decision", "allow")]))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, post(&stale, c, &[("csrf", &csrf), ("decision", "allow")]))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&app, post("/ui/mac/disconnect", c, &[("csrf", &csrf)])).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(send(&app, get("/ui/mac", c)).await.0, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn owner_chat_round_trip(pool: PgPool) {
    seed(&pool).await;
    let live = std::env::var("ORBIT_TEST_OLLAMA").as_deref() == Ok("1");
    let mut state = AppState::new(pool.clone(), T, OWNER_KEY.into(), "http://localhost", None);
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    if !live {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        state.chat.set_local_port(listener.local_addr().unwrap().port());
        let mock = Router::new()
            .route(
                "/api/show",
                axum::routing::post(|| async { axum::Json(serde_json::json!({"details":{"format":"gguf"}})) }),
            )
            .route(
                "/api/chat",
                axum::routing::post(move |axum::Json(payload): axum::Json<serde_json::Value>| async move {
                    let fail = payload.to_string().contains("test outage");
                    tx.send(payload).await.unwrap();
                    if fail {
                        "{\"message\":{\"content\":\"partial\"},\"done\":false}\n"
                    } else {
                        concat!(
                            "{\"message\":{\"content\":\"**PostgreSQL** \"},\"done\":false}\n",
                            "{\"message\":{\"content\":\"<script>oops</script>\"},\"done\":true}\n"
                        )
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    }
    let state = Arc::new(state);
    let app = routes::router(state.clone(), vec!["localhost".into()]);
    assert_eq!(send(&app, get("/ui/chat", None)).await.1[header::LOCATION], "/ui/login");
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next();
    let (_, _, page) = send(&app, get("/ui/chat", cookie)).await;
    assert!(page.contains("value=openrouter disabled"));
    let csrf = field(&page, "csrf");
    let id = field(&page, "id");
    let ask = |revision: &str, q: &str| {
        post(
            "/ui/chat",
            cookie,
            &[
                ("csrf", &csrf),
                ("id", &id),
                ("revision", revision),
                ("question", q),
                ("project", "Heron"),
            ],
        )
    };
    assert_eq!(send(&app, post("/ui/chat", cookie, &[])).await.0, StatusCode::FORBIDDEN);
    for provider in ["openrouter", "unknown"] {
        let blocked = post(
            "/ui/chat",
            cookie,
            &[
                ("csrf", &csrf),
                ("id", &id),
                ("revision", "0"),
                ("question", "test"),
                ("provider", provider),
            ],
        );
        assert_eq!(send(&app, blocked).await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(send(&app, ask("0", "   ")).await.0, StatusCode::BAD_REQUEST);
    state.writes.set_paused(true).await.unwrap();
    assert_eq!(send(&app, ask("0", "hi")).await.0, StatusCode::SERVICE_UNAVAILABLE);
    state.writes.set_paused(false).await.unwrap();
    let q = "What database does Heron use?";
    let (status, headers, _) = send(&app, ask("0", q)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let uri = format!("/ui/chat?id={id}");
    assert_eq!(headers[header::LOCATION], format!("{uri}#latest"));
    let (_, _, page) = send(&app, get(&uri, cookie)).await;
    assert!(page.contains("/ui/belief/bl_"));
    assert!(
        page.split("class=chat-answer>")
            .nth(1)
            .unwrap()
            .split("</p>")
            .next()
            .unwrap()
            .contains("PostgreSQL")
    );
    if !live {
        let first = rx.recv().await.unwrap();
        assert!(first["messages"][1]["content"].as_str().unwrap().contains("PostgreSQL"));
        assert!(page.contains("&lt;script&gt;") && !page.contains("<script>"));
    }
    assert_eq!(send(&app, ask("0", q)).await.0, StatusCode::CONFLICT);
    let streaming = |q: &str, rev: &str| {
        let mut request = ask(rev, q);
        request
            .headers_mut()
            .insert(header::ACCEPT, "application/x-ndjson".parse().unwrap());
        request
    };
    let (status, headers, stream) = send(&app, streaming("Repeat the database name only.", "1")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/x-ndjson");
    let frames: Vec<serde_json::Value> = stream.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert!(frames[0]["html"].is_string());
    assert_eq!(frames.last().unwrap()["done"], format!("{uri}#latest"));
    if !live {
        assert!(
            frames[0]["html"]
                .as_str()
                .unwrap()
                .contains("<strong>PostgreSQL</strong>")
        );
        assert!(!stream.contains("<script>"));
        let (_, _, interrupted) = send(&app, streaming("test outage", "2")).await;
        assert!(interrupted.contains("\"error\":") && !interrupted.contains("\"done\":"));
    }
    if !live {
        let follow = rx.recv().await.unwrap();
        assert_eq!(follow["messages"][1]["content"], q);
        assert_eq!(follow["messages"][2]["role"], "assistant");
        let (status, _, page) = send(&app, ask("2", "test outage <unsafe>")).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(page.contains("test outage &lt;unsafe&gt;"));
    }
    let (_, _, page) = send(&app, get(&uri, cookie)).await;
    assert_eq!(field(&page, "revision"), "2");
    assert_eq!(
        page.split("class=chat-answer>")
            .filter(|v| v.split("</p>").next().unwrap().contains("PostgreSQL"))
            .count(),
        2
    );
    let delete = |rev: &str| {
        post(
            "/ui/chat",
            cookie,
            &[("csrf", &csrf), ("id", &id), ("revision", rev), ("action", "delete")],
        )
    };
    assert_eq!(send(&app, delete("1")).await.0, StatusCode::CONFLICT);
    assert_eq!(send(&app, delete("2")).await.0, StatusCode::SEE_OTHER);
    assert_eq!(send(&app, get(&uri, cookie)).await.0, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn chat_offers_configured_providers_without_exposing_the_key(pool: PgPool) {
    let mut state = AppState::new(pool, T, OWNER_KEY.into(), "http://localhost", None);
    state.chat.configure_openrouter("private-test-key", "example/model");
    let app = routes::router(Arc::new(state), vec!["localhost".into()]);
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next();
    let (_, _, page) = send(&app, get("/ui/chat", cookie)).await;
    assert!(page.contains("OpenRouter · example/model") && page.contains("value=ollama"));
    assert!(!page.contains("private-test-key") && !page.contains(" selected>OpenRouter"));
    for id in [
        "openai/gpt-6-luna",
        "anthropic/claude-haiku-5.5",
        "meta/muse-ember-1.1:free",
        "google/gemini-4-hydrogen",
    ] {
        assert!(page.contains(&format!("openrouter:{id}")));
    }
    let rejected = post(
        "/ui/chat",
        cookie,
        &[
            ("csrf", &field(&page, "csrf")),
            ("id", &field(&page, "id")),
            ("revision", "0"),
            ("question", "test"),
            ("provider", "openrouter:unlisted/model"),
        ],
    );
    assert_eq!(send(&app, rejected).await.0, StatusCode::BAD_REQUEST);
    assert!(page.contains("Charges may apply"));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn owner_controls_existing_tokens_and_browser_consent(pool: PgPool) {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use orbit_auth::{Profile, Scope};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    let state = Arc::new(AppState::new(pool, T, OWNER_KEY.into(), "http://localhost:8787", None));
    let app = routes::router(state.clone(), vec!["localhost".into()]);
    let auth = &state.auth;
    auth.register_client("ag", "Antigravity", &[]).await.unwrap();
    let grant = auth.create_grant("ag", &Profile::ReadOnly.spec()).await.unwrap();
    let token = auth.issue_static_token(grant.grant_id, &state.resource).await.unwrap();
    let (_, h, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let c = h[header::SET_COOKIE].to_str().unwrap().split(';').next();
    let (_, _, page) = send(&app, get("/ui/clients", c)).await;
    assert!(page.contains("Enable writes") && !page.contains(&token));
    let csrf = field(&page, "csrf");
    let path = format!("/ui/clients/grants/{}", grant.public_id());
    let change = |key, profile| {
        post(
            &format!("{path}/permissions"),
            c,
            &[("csrf", key), ("profile", profile)],
        )
    };
    assert_eq!(send(&app, change("bad", "coding_agent")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, change(&csrf, "full")).await.0, StatusCode::BAD_REQUEST);
    for (profile, writes) in [("coding_agent", true), ("read_only", false)] {
        assert_eq!(send(&app, change(&csrf, profile)).await.0, StatusCode::SEE_OTHER);
        let p = auth.authenticate(&token, &state.resource).await.unwrap();
        for scope in [Scope::Write, Scope::Learn, Scope::Correct] {
            assert_eq!(p.allows(scope), writes);
        }
        let updated = auth.grant(grant.grant_id).await.unwrap().unwrap();
        assert_eq!(updated.mask(), grant.mask());
        assert_eq!(updated.expires_at, grant.expires_at);
    }
    send(&app, post(&format!("{path}/revoke"), c, &[("csrf", &csrf)])).await;
    assert!(auth.authenticate(&token, &state.resource).await.is_err());
    assert_eq!(send(&app, change(&csrf, "coding_agent")).await.0, StatusCode::CONFLICT);
    let (_, _, preview) = send(
        &app,
        post(
            "/ui/clients/setup",
            c,
            &[
                ("csrf", &csrf),
                ("action", "preview"),
                ("client", "antigravity"),
                ("antigravity", "browser"),
            ],
        ),
    )
    .await;
    assert!(preview.contains("--client antigravity --antigravity-oauth"));
    let register = |uri: &str| {
        Request::post("/oauth/register").header(header::CONTENT_TYPE,"application/json")
        .body(Body::from(json!({"client_name":"Antigravity","client_id":"ag","redirect_uris":[uri],"token_endpoint_auth_method":"none"}).to_string())).unwrap()
    };
    assert_eq!(
        send(&app, register("http://example.com/cb")).await.0,
        StatusCode::BAD_REQUEST
    );
    let callback = "https://antigravity.google/oauth-callback";
    let (status, _, body) = send(&app, register(callback)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let client: Value = serde_json::from_str(&body).unwrap();
    let id = client["client_id"].as_str().unwrap();
    assert!(id.starts_with("dcr-"));
    let verifier = "a".repeat(64);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let params = [
        ("client_id", id),
        ("response_type", "code"),
        ("redirect_uri", callback),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("scope", "orbit:recall orbit:write"),
    ];
    let query = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params)
        .finish();
    let (_, _, signed_out) = send(&app, get(&format!("/ui/oauth/authorize?{query}"), None)).await;
    assert!(signed_out.contains("name=owner_key") && !signed_out.contains("name=all_projects"));
    let mut login = params.to_vec();
    login.extend([("decision", "login"), ("owner_key", OWNER_KEY)]);
    let (status, h, _) = send(&app, post("/ui/oauth/authorize", None, &login)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let next = h[header::LOCATION].to_str().unwrap();
    assert!(next.starts_with("/ui/oauth/authorize?") && !next.contains(OWNER_KEY));
    let signed_in = h[header::SET_COOKIE].to_str().unwrap().split(';').next();
    let (_, _, review) = send(&app, get(next, signed_in)).await;
    assert!(review.contains("name=all_projects") && review.contains("Read and write"));
    assert_eq!(
        auth.grants().await.unwrap().len(),
        1,
        "sign-in alone never grants access"
    );
    let (_, _, page) = send(&app, get(&format!("/ui/oauth/authorize?{query}"), c)).await;
    assert!(page.contains("antigravity.google") && !page.contains("name=owner_key"));
    assert_eq!(field(&page, "csrf"), csrf);
    let approve = |key| {
        let mut f = params.to_vec();
        f.extend([
            ("csrf", key),
            ("decision", "approve"),
            ("profile", "read_only"),
            ("include_general", "on"),
        ]);
        post("/ui/oauth/authorize", c, &f)
    };
    assert_eq!(send(&app, approve("bad")).await.0, StatusCode::FORBIDDEN);
    let (status, h, _) = send(&app, approve(&csrf)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = reqwest::Url::parse(h[header::LOCATION].to_str().unwrap()).unwrap();
    let code = location
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let (status, _, body) = send(
        &app,
        post(
            "/oauth/token",
            None,
            &[
                ("client_id", id),
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", callback),
                ("code_verifier", &verifier),
            ],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tokens: Value = serde_json::from_str(&body).unwrap();
    let access = tokens["access_token"].as_str().unwrap();
    let oauth = auth
        .grants()
        .await
        .unwrap()
        .into_iter()
        .find(|g| g.client_id == id)
        .unwrap();
    assert!(
        auth.change_permissions(oauth.grant_id, Profile::CodingAgent)
            .await
            .unwrap()
    );
    let p = auth.authenticate(access, &state.resource).await.unwrap();
    assert!(p.allows(Scope::Write) && p.allows(Scope::Recall) && !p.allows(Scope::Correct));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn client_sessions_are_grouped_and_independently_revocable(pool: PgPool) {
    let state = Arc::new(AppState::new(pool, T, OWNER_KEY.into(), "http://localhost:8787", None));
    let app = routes::router(state.clone(), vec!["localhost".into()]);
    let auth = &state.auth;
    auth.register_client("codex", "Codex", &[]).await.unwrap();
    let mut ids = Vec::new();
    for i in 0..3 {
        let grant = auth
            .create_grant("codex", &orbit_auth::Profile::ReadOnly.spec())
            .await
            .unwrap();
        if i < 2 {
            auth.issue_static_token(grant.grant_id, &state.resource).await.unwrap();
        }
        ids.push(grant.public_id());
    }
    let (_, h, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let c = h[header::SET_COOKIE].to_str().unwrap().split(';').next();
    let (_, _, page) = send(&app, get("/ui/clients", c)).await;
    assert_eq!(page.matches("class=client-group").count(), 1);
    assert!(page.contains("2 sessions · 2 connected") && page.contains("Last activity"));
    assert!(page.contains(&ids[0]) && page.contains(&ids[1]) && !page.contains(&ids[2]));
    let csrf = field(&page, "csrf");
    send(
        &app,
        post(&format!("/ui/clients/grants/{}/revoke", ids[0]), c, &[("csrf", &csrf)]),
    )
    .await;
    let (_, _, page) = send(&app, get("/ui/clients", c)).await;
    assert!(!page.contains(&ids[0]) && page.contains(&ids[1]) && !page.contains("2 sessions"));
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn workspace_pairing_opens_full_navigation_and_signs_out(pool: PgPool) {
    let app = routes::router(
        Arc::new(AppState::new(
            pool,
            T,
            OWNER_KEY.into(),
            "https://mac.test.ts.net:8787",
            None,
        )),
        vec!["localhost".into()],
    );
    let issue = |key| {
        Request::post("/v1/ui/pair")
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(send(&app, issue("wrong")).await.0, StatusCode::UNAUTHORIZED);
    let (_, _, code) = send(&app, issue(OWNER_KEY)).await;
    let redeem = || post("/ui/mac/pair", None, &[("code", &code)]);
    let (status, headers, _) = send(&app, redeem()).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/ui");
    let set = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(set.starts_with("orbit_ui=") && set.contains("Path=/ui;") && set.contains("Secure"));
    assert_eq!(send(&app, redeem()).await.0, StatusCode::FORBIDDEN);
    let cookie = Some(set.split(';').next().unwrap());
    let (status, _, page) = send(&app, get("/ui/mac", cookie)).await;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/ui/agents",
        "/ui/live",
        "/ui/chat",
        "/ui/brain",
        "/ui/review",
        "/ui/clients",
        "/ui/backups",
        "/ui/settings/embeddings",
    ] {
        assert!(page.contains(&format!("href=\"{path}\"")));
    }
    let (status, _, projects) = send(&app, get("/ui/settings/projects", cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(projects.contains("Add project") && projects.contains("Allowed agents"));
    assert_eq!(
        send(
            &app,
            post("/ui/settings/projects", cookie, &[("action", "add"), ("csrf", "bad")])
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, headers, agents) = send(&app, get("/ui/agents", cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        agents.contains("class=\"is-agents\"")
            && agents.contains("agent-compose")
            && agents.contains("agents-drawer")
            && agents.contains("role=\"tablist\"")
            && agents.contains("agent-results")
            && agents.contains("href=\"/ui/agents\" aria-current=page")
            && agents.contains("script nonce=")
    );
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("connect-src 'self'")
    );
    assert!(agents.contains("data-notifications"));
    assert!(
        headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("worker-src 'self'")
    );
    let (status, headers, worker) = send(&app, get("/ui/agent-worker.js", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/javascript");
    assert!(worker.contains("notificationclick"));
    assert_eq!(
        send(
            &app,
            post("/ui/agents/push", cookie, &[("action", "key"), ("csrf", "wrong")])
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(send(&app, get("/ui/agents/state", cookie)).await.0, StatusCode::OK);
    let (status, headers, live) = send(&app, get("/ui/agents/live", cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(
        ["codex", "claude", "antigravity"]
            .iter()
            .all(|p| live.contains(&format!("\"{p}\":{{\"ok\"")))
    );
    assert_eq!(
        send(&app, post("/ui/agents/live", cookie, &[("csrf", "wrong")]))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            post("/ui/agents/history", cookie, &[("action", "list"), ("csrf", "wrong")])
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            post("/ui/agents", cookie, &[("action", "send"), ("csrf", "wrong")])
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let csrf = field(&page, "csrf");
    assert_eq!(
        send(&app, post("/ui/logout", cookie, &[("csrf", &csrf)])).await.0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(send(&app, get("/ui/mac", cookie)).await.0, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn owner_password_persistence_expiration_and_recovery_boundary(pool: PgPool) {
    const SECURITY: &str = "/ui/settings/security";
    const PASSWORD: &str = "an isolated test password";
    let restart = || {
        routes::router(
            Arc::new(AppState::new(
                pool.clone(),
                T,
                OWNER_KEY.into(),
                "https://mac.test.ts.net:8787",
                None,
            )),
            vec!["localhost".into()],
        )
    };
    let app = restart();
    let login = || post("/ui/login", None, &[("owner_key", OWNER_KEY), ("remember", "on")]);
    let mut remote = login();
    remote
        .headers_mut()
        .insert("x-forwarded-for", "100.64.0.2".parse().unwrap());
    assert_eq!(send(&app, remote).await.0, StatusCode::UNAUTHORIZED);
    let mut cross = login();
    cross
        .headers_mut()
        .insert("sec-fetch-site", "cross-site".parse().unwrap());
    assert_eq!(send(&app, cross).await.0, StatusCode::FORBIDDEN);
    let (_, h, _) = send(&app, login()).await;
    let set = h[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("Max-Age=2592000"));
    let owner = Some(set.split(';').next().unwrap());
    let page = send(&app, get(SECURITY, owner)).await.2;
    assert!(page.contains("Optional password · Off"));
    let csrf = field(&page, "csrf");
    let save = |token| {
        post(
            SECURITY,
            owner,
            &[
                ("csrf", token),
                ("action", "password"),
                ("password", PASSWORD),
                ("confirm", PASSWORD),
            ],
        )
    };
    assert_eq!(send(&app, save("bad")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, save(&csrf)).await.0, StatusCode::SEE_OTHER);
    let app = restart();
    assert_eq!(send(&app, get(SECURITY, owner)).await.0, StatusCode::OK);
    assert_eq!(
        send(
            &app,
            post(SECURITY, owner, &[("csrf", &csrf), ("action", "days"), ("days", "7")])
        )
        .await
        .0,
        StatusCode::SEE_OTHER
    );
    let password = |p| post("/ui/login", None, &[("password", p), ("remember", "on")]);
    assert_eq!(send(&app, password("invalid")).await.0, StatusCode::UNAUTHORIZED);
    let (_, h, _) = send(&app, password(PASSWORD)).await;
    let set = h[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("Max-Age=604800"));
    let second = Some(set.split(';').next().unwrap());
    assert_eq!(send(&app, get(SECURITY, second)).await.0, StatusCode::OK);
    assert_eq!(
        send(&app, post(SECURITY, owner, &[("csrf", &csrf), ("action", "disable")]))
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    assert_eq!(send(&app, get(SECURITY, second)).await.0, StatusCode::SEE_OTHER);
    assert_eq!(send(&app, password(PASSWORD)).await.0, StatusCode::UNAUTHORIZED);
    let mut tx = orbit_core::access::db::system(&pool, T, &orbit_core::Access::Owner)
        .await
        .unwrap();
    sqlx::query("update orbit_owner_sessions set verified_at=now()-interval '6 minutes'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(send(&app, save(&csrf)).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        send(&app, post("/ui/invite", owner, &[("csrf", &csrf), ("action", "new")]))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let mut tx = orbit_core::access::db::system(&pool, T, &orbit_core::Access::Owner)
        .await
        .unwrap();
    sqlx::query("update orbit_owner_sessions set expires_at=now()")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(send(&app, get(SECURITY, owner)).await.0, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn qr_requires_matching_approval_and_redeems_once(pool: PgPool) {
    const ORIGIN: &str = "https://mac.test.ts.net:8787";
    let app = routes::router(
        Arc::new(AppState::new(pool, T, OWNER_KEY.into(), ORIGIN, None)),
        vec!["localhost".into()],
    );
    let (_, h, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let owner = Some(h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap());
    let csrf = field(&send(&app, get("/ui/settings/security", owner)).await.2, "csrf");
    let invite = send(&app, post("/ui/invite", owner, &[("csrf", &csrf), ("action", "new")]))
        .await
        .2;
    let secret = invite.split("/ui/connect#").nth(1).unwrap().split('\'').next().unwrap();
    let id = field(&invite, "id");
    let exchange = |key: &str, value: &str| {
        Request::post("/ui/connect")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::json!({(key):value}).to_string()))
            .unwrap()
    };
    let claim: serde_json::Value = serde_json::from_str(&send(&app, exchange("secret", secret)).await.2).unwrap();
    assert_eq!(send(&app, exchange("secret", secret)).await.0, StatusCode::FORBIDDEN);
    let poll = || exchange("receipt", claim["receipt"].as_str().unwrap());
    assert_eq!(send(&app, poll()).await.0, StatusCode::ACCEPTED);
    let approve = |code| {
        post(
            "/ui/invite",
            owner,
            &[("csrf", &csrf), ("action", "approve"), ("id", &id), ("code", code)],
        )
    };
    assert_eq!(send(&app, approve("wrong")).await.0, StatusCode::CONFLICT);
    assert_eq!(
        send(&app, approve(claim["code"].as_str().unwrap())).await.0,
        StatusCode::SEE_OTHER
    );
    let (status, h, _) = send(&app, poll()).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(h.contains_key(header::SET_COOKIE));
    assert_eq!(send(&app, poll()).await.0, StatusCode::GONE);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn first_passkey_requires_local_owner_and_single_use_proof(pool: PgPool) {
    const ORIGIN: &str = "https://mac.test.ts.net:8787";
    let app = routes::router(
        Arc::new(AppState::new(pool, T, OWNER_KEY.into(), ORIGIN, None)),
        vec!["localhost".into()],
    );
    let mut remote = get("/ui/login", None);
    remote
        .headers_mut()
        .insert(header::HOST, "mac.test.ts.net:8787".parse().unwrap());
    let page = send(&app, remote).await.2;
    assert!(page.contains("Set up this Mac") && !page.contains("data-key=login") && !page.contains("name=owner_key"));
    let authorize = |key| post("/ui/setup", None, &[("owner_key", key)]);
    let mut forwarded = authorize(OWNER_KEY);
    forwarded
        .headers_mut()
        .insert("x-forwarded-proto", "https".parse().unwrap());
    assert_eq!(send(&app, forwarded).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&app, authorize("incorrect")).await.0, StatusCode::FORBIDDEN);
    let page = send(&app, authorize(OWNER_KEY)).await.2;
    assert!(!page.contains(OWNER_KEY));
    let proof = page.split("/ui/enroll#").nth(1).unwrap().split('\'').next().unwrap();
    let begin = |origin: &str, value: &str| {
        Request::post("/ui/passkey/setup")
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::json!({"proof":value}).to_string()))
            .unwrap()
    };
    assert_eq!(send(&app, begin(ORIGIN, "wrong")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        send(&app, begin("https://wrong.example", proof)).await.0,
        StatusCode::FORBIDDEN
    );
    let (status, h, _) = send(&app, begin(ORIGIN, proof)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!h.contains_key(header::SET_COOKIE));
    assert_eq!(send(&app, begin(ORIGIN, proof)).await.0, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn pwa_assets_review_return_and_exact_search_work(pool: PgPool) {
    let memory = seed(&pool).await;
    let state = Arc::new(AppState::new(pool, T, OWNER_KEY.into(), "http://localhost:8787", None));
    let app = routes::router(state, vec!["localhost".into()]);

    // PWA manifest & icon are accessible and valid.
    let (status, headers, manifest) = send(&app, get("/ui/manifest.webmanifest", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("manifest+json")
    );
    let parsed: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(parsed["display"], "standalone");
    let (status, headers, icon) = send(&app, get("/ui/icon.svg", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("image/svg+xml")
    );
    assert!(icon.contains("<svg"));

    // Sign in.
    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next();

    // Empty search renders a clean search page instead of redirecting away.
    let (status, _, empty_search) = send(&app, get("/ui/search", cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(empty_search.contains("Search memory") && !empty_search.contains("<script"));

    // Exact literal mode renders cleanly and stays script-free.
    let (status, _, exact_page) = send(&app, get("/ui/search?mode=exact&q=PostgreSQL", cookie)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(exact_page.contains("Byte-exact matches") && !exact_page.contains("<script"));

    // 1-tap confirm from the review queue stays in the review flow.
    let (_, _, queue) = send(&app, get("/ui/review", cookie)).await;
    let csrf = field(&queue, "csrf");
    let at = queue.find("/ui/belief/bl_").expect("a belief link") + "/ui/belief/".len();
    let belief_id: String = queue[at..]
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect();
    let (status, headers, _) = send(
        &app,
        post(
            &format!("/ui/belief/{belief_id}"),
            cookie,
            &[("csrf", &csrf), ("action", "confirm"), ("return", "review")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        headers[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with("/ui/review?done=")
    );
    assert_eq!(memory.reviews_waiting().await.unwrap(), 0);
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn mobile_toggle_enforces_local_fresh_owner_boundaries(pool: PgPool) {
    let state = Arc::new(AppState::new(
        pool.clone(),
        T,
        OWNER_KEY.into(),
        "http://127.0.0.1:8787",
        None,
    ));
    let app = routes::router(state.clone(), vec!["localhost".into(), "127.0.0.1".into()]);

    // Unauthenticated redirects to login.
    assert_eq!(
        send(&app, post("/ui/mac/mobile", None, &[("action", "on")])).await.0,
        StatusCode::SEE_OTHER
    );

    let (_, headers, _) = send(&app, post("/ui/login", None, &[("owner_key", OWNER_KEY)])).await;
    let cookie = headers[header::SET_COOKIE].to_str().unwrap().split(';').next();

    let (_, _, mac_page) = send(&app, get("/ui/mac", cookie)).await;
    assert!(mac_page.contains("Mobile access (Tailscale)") && mac_page.contains("Off · Local only"));
    let csrf = field(&mac_page, "csrf");

    // Wrong CSRF fails.
    assert_eq!(
        send(
            &app,
            post("/ui/mac/mobile", cookie, &[("csrf", "bad"), ("action", "on")])
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // Remote/forwarded request cannot start mobile access.
    let mut remote_on = post("/ui/mac/mobile", cookie, &[("csrf", &csrf), ("action", "on")]);
    remote_on
        .headers_mut()
        .insert("x-forwarded-for", "100.64.0.2".parse().unwrap());
    assert_eq!(send(&app, remote_on).await.0, StatusCode::FORBIDDEN);

    // Stopping when already off is a clean idempotent redirect.
    let (status, headers, _) = send(
        &app,
        post(
            "/ui/mac/mobile",
            cookie,
            &[("csrf", &csrf), ("action", "off"), ("return", "security")],
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers[header::LOCATION], "/ui/settings/security#mobile");

    // A choice saved before a restart shows as on, and turning it off removes it.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mobile.json");
    std::fs::write(&file, r#"{"host":"mac.tail1.ts.net"}"#).unwrap();
    state.tailscale.configure(file.clone());
    let (_, _, page) = send(&app, get("/ui/mac", cookie)).await;
    assert!(page.contains("Not connected") && page.contains("Stop mobile access"));
    let off = [("csrf", csrf.as_str()), ("action", "off")];
    assert_eq!(
        send(&app, post("/ui/mac/mobile", cookie, &off)).await.0,
        StatusCode::SEE_OTHER
    );
    assert!(!file.exists());
    let (_, _, page) = send(&app, get("/ui/mac", cookie)).await;
    assert!(page.contains("Off · Local only"));

    // Stale session requires step-up verification.
    let mut tx = orbit_core::access::db::system(&pool, T, &orbit_core::Access::Owner)
        .await
        .unwrap();
    sqlx::query("update orbit_owner_sessions set verified_at=now()-interval '6 minutes'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let (_, _, page) = send(&app, get("/ui/live", cookie)).await;
    assert!(page.contains(r#"id="start" hidden"#) && page.contains("/ui/login?verify=live"));
    let (status, headers, _) = send(&app, post("/ui/live", cookie, &[("csrf", &csrf), ("action", "start")])).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(headers["x-orbit-verify"], "live");
    state.tailscale.configure_loopback("127.0.0.1:8787".parse().unwrap());
    // Verifying from the mobile access panel returns to it, with the start button ready.
    let (_, _, page) = send(&app, get("/ui/mac", cookie)).await;
    assert!(page.contains("/ui/login?verify=mac") && !page.contains("value=on>Start mobile access"));
    let (_, _, login) = send(&app, get("/ui/login?verify=mac", cookie)).await;
    assert!(login.contains(r#"name=destination value=mac data-next="/ui/mac#mobile""#));
    for (destination, expected) in [("mac", "/ui/mac#mobile"), ("//evil.example", "/ui")] {
        let fields = [("owner_key", OWNER_KEY), ("destination", destination)];
        let (_, headers, _) = send(&app, post("/ui/login", None, &fields)).await;
        assert_eq!(headers[header::LOCATION], expected);
        let verified = headers[header::SET_COOKIE].to_str().unwrap().split(';').next();
        let (_, _, page) = send(&app, get("/ui/mac", verified)).await;
        assert!(page.contains("value=on>Start mobile access"));
    }
    let (_, _, login) = send(&app, get("/ui/login?verify=live", cookie)).await;
    assert!(login.contains("name=destination value=live"));
    let (_, headers, _) = send(
        &app,
        post("/ui/login", None, &[("owner_key", OWNER_KEY), ("destination", "live")]),
    )
    .await;
    assert_eq!(headers[header::LOCATION], "/ui/live");
    let fresh = headers[header::SET_COOKIE].to_str().unwrap().split(';').next();
    let (_, _, live) = send(&app, get("/ui/live", fresh)).await;
    assert!(live.contains(r#"id="verify" hidden"#) && !live.contains(r#"id="start" hidden"#));
    assert_eq!(
        send(
            &app,
            post("/ui/mac/mobile", cookie, &[("csrf", &csrf), ("action", "on")])
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}
