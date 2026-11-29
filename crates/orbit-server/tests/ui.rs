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

    // Home: the review count; every page forbids scripts and framing.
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
