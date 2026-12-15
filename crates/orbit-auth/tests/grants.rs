//! Grants and credentials against PostgreSQL: issuing, using, expiring and revoking.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use orbit_auth::{AuthError, AuthStore, CodeExchange, GrantSpec, Lifetimes, Principal, Profile, Scope};
use orbit_core::{Access, Sensitivity};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

const T: Uuid = Uuid::from_u128(0xa17);
const RESOURCE: &str = "https://orbit.example/mcp";
const CLIENT: &str = "https://client.example/oauth/metadata.json";
const REDIRECT: &str = "http://127.0.0.1/callback";
const VERIFIER: &str = "a-verifier-that-is-long-enough-for-rfc-7636-0123456789";

fn challenge() -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()))
}

async fn project(pool: &PgPool, name: &str) -> Uuid {
    let mut tx = orbit_core::access::db::system(pool, T, &Access::Owner).await.unwrap();
    let id = sqlx::query_scalar(
        "insert into entity (tenant_id, type, canonical_name, cluster_id) values ($1, 'project', $2, uuidv7())
         returning entity_id",
    )
    .bind(T)
    .bind(name)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn setup(pool: &PgPool) -> (AuthStore, Uuid) {
    let store = AuthStore::new(pool.clone(), T);
    store
        .register_client(CLIENT, "Example client", &[REDIRECT.to_string()])
        .await
        .unwrap();
    let orbit = project(pool, "orbit").await;
    (store, orbit)
}

fn coding(projects: Vec<Uuid>) -> GrantSpec {
    GrantSpec {
        projects: Some(projects),
        ..Profile::CodingAgent.spec()
    }
}

fn exchange<'a>(code: &'a str) -> CodeExchange<'a> {
    CodeExchange {
        code,
        client_id: CLIENT,
        redirect_uri: "http://127.0.0.1:53682/callback",
        code_verifier: VERIFIER,
        resource: RESOURCE,
    }
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn a_grant_is_issued_used_and_refreshed(pool: PgPool) {
    let (store, orbit) = setup(&pool).await;
    let grant = store.create_grant(CLIENT, &coding(vec![orbit])).await.unwrap();
    assert!(grant.public_id().starts_with("gr_"));

    let code = store
        .issue_code(
            grant.grant_id,
            RESOURCE,
            "http://127.0.0.1:53682/callback",
            &challenge(),
        )
        .await
        .unwrap();
    let pair = store.exchange_code(&exchange(&code)).await.unwrap();
    assert_eq!(pair.token_type, "Bearer");
    assert!(pair.expires_in > 3000);

    let principal = store.authenticate(&pair.access_token, RESOURCE).await.unwrap();
    let Principal::Client {
        grant: seen,
        client_name,
    } = &principal
    else {
        panic!("a client principal")
    };
    assert_eq!(client_name, "Example client");
    assert_eq!(seen.grant_id, grant.grant_id);
    assert!(principal.allows(Scope::Write));
    let Access::Grant(mask) = principal.access() else {
        panic!("a grant")
    };
    assert_eq!(mask.projects, Some(vec![orbit]));
    assert_eq!(mask.ceiling, Sensitivity::Work);

    // The access token is bound to its resource.
    let elsewhere = store
        .authenticate(&pair.access_token, "https://other.example/mcp")
        .await;
    assert!(matches!(elsewhere, Err(AuthError::InvalidToken(_))));

    // Refreshing rotates: a new pair, and the old refresh token is spent.
    let next = store
        .refresh(&pair.refresh_token, CLIENT, Some(RESOURCE))
        .await
        .unwrap();
    assert_ne!(next.refresh_token, pair.refresh_token);
    assert!(store.authenticate(&next.access_token, RESOURCE).await.is_ok());

    // Presenting the spent one again means it was copied: the whole family goes.
    let replay = store.refresh(&pair.refresh_token, CLIENT, Some(RESOURCE)).await;
    assert!(matches!(replay, Err(AuthError::InvalidGrant(_))));
    assert!(store.authenticate(&next.access_token, RESOURCE).await.is_err());
    assert!(store.refresh(&next.refresh_token, CLIENT, None).await.is_err());
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn codes_are_checked_and_single_use(pool: PgPool) {
    let (store, orbit) = setup(&pool).await;
    let grant = store.create_grant(CLIENT, &coding(vec![orbit])).await.unwrap();
    let code = store
        .issue_code(
            grant.grant_id,
            RESOURCE,
            "http://127.0.0.1:53682/callback",
            &challenge(),
        )
        .await
        .unwrap();
    let wrong = [
        CodeExchange {
            code_verifier: "another-verifier-that-is-long-enough-for-rfc-7636-012345",
            ..exchange(&code)
        },
        CodeExchange {
            redirect_uri: "http://127.0.0.1:9999/callback",
            ..exchange(&code)
        },
        CodeExchange {
            client_id: "someone-else",
            ..exchange(&code)
        },
    ];
    for x in &wrong {
        assert!(matches!(store.exchange_code(x).await, Err(AuthError::InvalidGrant(_))));
    }
    let other_resource = CodeExchange {
        resource: "https://other.example/mcp",
        ..exchange(&code)
    };
    assert!(matches!(
        store.exchange_code(&other_resource).await,
        Err(AuthError::InvalidTarget(_))
    ));

    // Used once; a second use is refused and revokes what the first issued.
    let pair = store.exchange_code(&exchange(&code)).await.unwrap();
    assert!(matches!(
        store.exchange_code(&exchange(&code)).await,
        Err(AuthError::InvalidGrant(_))
    ));
    assert!(store.authenticate(&pair.access_token, RESOURCE).await.is_err());

    // Only S256 challenges are accepted.
    assert!(
        store
            .issue_code(grant.grant_id, RESOURCE, REDIRECT, "plain")
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn credentials_and_grants_expire(pool: PgPool) {
    let (store, orbit) = setup(&pool).await;
    let grant = store.create_grant(CLIENT, &coding(vec![orbit])).await.unwrap();

    // An access token that has outlived its lifetime.
    let short = store.clone().with_lifetimes(Lifetimes {
        access: Duration::zero(),
        ..Lifetimes::default()
    });
    let code = short
        .issue_code(grant.grant_id, RESOURCE, REDIRECT, &challenge())
        .await
        .unwrap();
    let pair = short
        .exchange_code(&CodeExchange {
            redirect_uri: REDIRECT,
            ..exchange(&code)
        })
        .await
        .unwrap();
    assert!(matches!(
        store.authenticate(&pair.access_token, RESOURCE).await,
        Err(AuthError::InvalidToken(_))
    ));
    // Its refresh token still works and gives a live one.
    let fresh = store.refresh(&pair.refresh_token, CLIENT, None).await.unwrap();
    assert!(store.authenticate(&fresh.access_token, RESOURCE).await.is_ok());

    // An expired code.
    let lapsed = store.clone().with_lifetimes(Lifetimes {
        code: Duration::zero(),
        ..Lifetimes::default()
    });
    let code = lapsed
        .issue_code(grant.grant_id, RESOURCE, REDIRECT, &challenge())
        .await
        .unwrap();
    let expired = store
        .exchange_code(&CodeExchange {
            redirect_uri: REDIRECT,
            ..exchange(&code)
        })
        .await;
    assert!(matches!(expired, Err(AuthError::InvalidGrant(_))));

    // When the grant itself expires, every token under it stops working.
    let mut tx = orbit_core::access::db::system(&pool, T, &Access::Owner).await.unwrap();
    sqlx::query(
        "update access_grant set expires_at = now() - interval '1 second' where tenant_id = $1 and grant_id = $2",
    )
    .bind(T)
    .bind(grant.grant_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert!(store.authenticate(&fresh.access_token, RESOURCE).await.is_err());
    assert!(store.refresh(&fresh.refresh_token, CLIENT, None).await.is_err());

    // A grant must expire in the future, and may only name known projects.
    let past = GrantSpec {
        expires_at: Utc::now() - Duration::days(1),
        ..coding(vec![orbit])
    };
    assert!(store.create_grant(CLIENT, &past).await.is_err());
    assert!(store.create_grant(CLIENT, &coding(vec![Uuid::now_v7()])).await.is_err());
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn revocation_takes_effect_on_the_next_request(pool: PgPool) {
    let (store, orbit) = setup(&pool).await;

    // Revoking one access token leaves the rest of the grant alone.
    let grant = store.create_grant(CLIENT, &coding(vec![orbit])).await.unwrap();
    let code = store
        .issue_code(grant.grant_id, RESOURCE, REDIRECT, &challenge())
        .await
        .unwrap();
    let pair = store
        .exchange_code(&CodeExchange {
            redirect_uri: REDIRECT,
            ..exchange(&code)
        })
        .await
        .unwrap();
    store.revoke_token(&pair.access_token).await.unwrap();
    assert!(store.authenticate(&pair.access_token, RESOURCE).await.is_err());
    let again = store.refresh(&pair.refresh_token, CLIENT, None).await.unwrap();
    assert!(store.authenticate(&again.access_token, RESOURCE).await.is_ok());

    // Revoking a refresh token takes the access tokens of its family with it.
    store.revoke_token(&again.refresh_token).await.unwrap();
    assert!(store.authenticate(&again.access_token, RESOURCE).await.is_err());
    store.revoke_token("orb_at_not-a-token").await.unwrap();

    // A static token, for a client without OAuth, works until its grant is revoked.
    store.register_client("local-model", "Local model", &[]).await.unwrap();
    let local = store
        .create_grant("local-model", &Profile::ReadOnly.spec())
        .await
        .unwrap();
    let token = store.issue_static_token(local.grant_id, RESOURCE).await.unwrap();
    let principal = store.authenticate(&token, RESOURCE).await.unwrap();
    assert!(!principal.allows(Scope::Write));
    assert!(store.revoke_grant(local.grant_id).await.unwrap());
    assert!(!store.revoke_grant(local.grant_id).await.unwrap());
    assert!(store.authenticate(&token, RESOURCE).await.is_err());
    assert!(store.issue_static_token(local.grant_id, RESOURCE).await.is_err());

    let listed = store.grants().await.unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|g| g.revoked_at.is_some()));

    // Every change was recorded.
    let mut tx = orbit_core::access::db::system(&pool, T, &Access::Owner).await.unwrap();
    let kinds: Vec<String> = sqlx::query_scalar("select distinct kind from auth_event where tenant_id = $1")
        .bind(T)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    for k in [
        "grant_issued",
        "grant_revoked",
        "token_issued",
        "token_revoked",
        "static_token_issued",
    ] {
        assert!(kinds.iter().any(|x| x == k), "{k}");
    }
}

#[sqlx::test(migrator = "orbit_ledger::MIGRATOR")]
#[ignore = "needs PostgreSQL"]
async fn cleanup_skips_pending_and_completed_connections(pool: PgPool) {
    let (store, _) = setup(&pool).await;
    let mut grants = Vec::new();
    let mut codes = Vec::new();
    for _ in 0..3 {
        let grant = store.create_grant(CLIENT, &coding(vec![])).await.unwrap();
        codes.push(
            store
                .issue_code(
                    grant.grant_id,
                    RESOURCE,
                    "http://127.0.0.1:53682/callback",
                    &challenge(),
                )
                .await
                .unwrap(),
        );
        grants.push(grant.grant_id);
    }
    let pair = store.exchange_code(&exchange(&codes[2])).await.unwrap();
    let mut tx = orbit_core::access::db::system(&pool, T, &Access::Owner).await.unwrap();
    sqlx::query("update access_grant set created_at=now()-interval '1 hour' where tenant_id=$1")
        .bind(T)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("update oauth_token set expires_at=now()-interval '1 minute' where tenant_id=$1 and kind='code' and grant_id<>$2")
        .bind(T).bind(grants[1]).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(store.connections().await.unwrap().len(), 1);
    assert_eq!(store.cleanup_incomplete().await.unwrap(), 1);
    assert_eq!(store.cleanup_incomplete().await.unwrap(), 0);
    assert!(store.grant(grants[0]).await.unwrap().unwrap().revoked_at.is_some());
    store.exchange_code(&exchange(&codes[1])).await.unwrap();
    store.authenticate(&pair.access_token, RESOURCE).await.unwrap();
    let rows = store.connections().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|r| r.grant_id == grants[2] && r.connected && r.last_request.is_some())
    );
    store.revoke_token(&pair.refresh_token).await.unwrap();
    assert!(
        store
            .connections()
            .await
            .unwrap()
            .iter()
            .any(|r| r.grant_id == grants[2] && !r.connected)
    );
}
