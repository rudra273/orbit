//! The authorization server's state in PostgreSQL (migration 0012).
//!
//! - Grants are created by the owner (on the consent page, or for a static token) and revoked
//!   by the owner. Revoking a grant revokes every credential issued under it.
//! - Codes are single use. A code presented twice revokes what the first use issued.
//! - Refresh tokens rotate: each use returns a new one and spends the old. Presenting a spent
//!   refresh token again means it was copied, so the whole family is revoked (OAuth 2.1 §4.3.1).
//! - Access tokens are bound to one resource (RFC 8707) and checked on every request, together
//!   with their grant's expiry and revocation.
//!
//! Every change is recorded in `auth_event`.

use crate::{
    AuthError,
    client::{Client, ClientKind, ClientMetadata, validate_redirect_uris},
    grant::{Grant, GrantSpec, Profile},
    principal::Principal,
    scope::Scopes,
    token::{self, Kind},
};
use chrono::{DateTime, Duration, Utc};
use orbit_core::{Access, Sensitivity, access::db};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// How long each kind of credential lasts. Never longer than the grant it belongs to.
#[derive(Clone, Copy, Debug)]
pub struct Lifetimes {
    pub code: Duration,
    pub access: Duration,
    pub refresh: Duration,
}

impl Default for Lifetimes {
    fn default() -> Self {
        Self {
            code: Duration::seconds(60),
            access: Duration::hours(1),
            refresh: Duration::days(30),
        }
    }
}

/// A token endpoint response (RFC 6749 §5.1).
#[derive(Clone, Debug, Serialize)]
pub struct TokenPair {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
    pub scope: String,
}

/// What the token endpoint receives with `grant_type=authorization_code`.
#[derive(Clone, Debug)]
pub struct CodeExchange<'a> {
    pub code: &'a str,
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub code_verifier: &'a str,
    pub resource: &'a str,
}

/// A completed connection. Only issued credentials count, never authorization codes.
#[derive(sqlx::FromRow)]
pub struct Connection {
    pub grant_id: Uuid,
    pub connected: bool,
    pub direct: bool,
    pub last_activity: DateTime<Utc>,
    pub last_request: Option<DateTime<Utc>>,
}

/// Grants, clients and credentials of one brain.
#[derive(Clone)]
pub struct AuthStore {
    pool: PgPool,
    tenant: Uuid,
    lifetimes: Lifetimes,
}

type GrantRow = (
    Uuid,
    String,
    String,
    Vec<String>,
    Option<Vec<Uuid>>,
    bool,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<Vec<String>>,
);

#[derive(sqlx::FromRow)]
struct ClientRow {
    client_id: String,
    kind: String,
    client_name: String,
    redirect_uris: Vec<String>,
    fetched_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct CodeRow {
    grant_id: Uuid,
    family_id: Uuid,
    resource: String,
    redirect_uri: Option<String>,
    code_challenge: Option<String>,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct RefreshRow {
    grant_id: Uuid,
    family_id: Uuid,
    resource: String,
    expires_at: DateTime<Utc>,
    used_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct AccessRow {
    grant_id: Uuid,
    resource: String,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

const GRANT_COLUMNS: &str = "g.grant_id, g.client_id, g.profile, g.scopes, g.projects, g.include_general, \
                             g.ceiling::text, g.created_at, g.expires_at, g.revoked_at, \
                             coalesce(g.requested_scopes, case when exists (select 1 from oauth_token t \
                             where t.tenant_id=g.tenant_id and t.grant_id=g.grant_id and t.kind <> 'static') \
                             then g.scopes end)";

impl AuthStore {
    pub fn new(pool: PgPool, tenant: Uuid) -> Self {
        Self {
            pool,
            tenant,
            lifetimes: Lifetimes::default(),
        }
    }

    pub fn with_lifetimes(mut self, lifetimes: Lifetimes) -> Self {
        self.lifetimes = lifetimes;
        self
    }

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        db::system(&self.pool, self.tenant, &Access::Owner).await
    }

    // Clients ---------------------------------------------------------------------------------

    /// Registers a client by hand (the owner's choice). `redirect_uris` may be empty for a
    /// client that will only ever use a static token.
    pub async fn register_client(
        &self,
        client_id: &str,
        client_name: &str,
        redirect_uris: &[String],
    ) -> Result<Client, AuthError> {
        if client_id.trim().is_empty() || client_name.trim().is_empty() {
            return Err(AuthError::InvalidRequest("a client needs an id and a name".into()));
        }
        if !redirect_uris.is_empty() {
            validate_redirect_uris(redirect_uris)?;
        }
        let mut tx = self.begin().await?;
        sqlx::query(
            "insert into oauth_client (tenant_id, client_id, kind, client_name, redirect_uris)
             values ($1, $2, 'registered', $3, $4)
             on conflict (tenant_id, client_id) do update set client_name = excluded.client_name,
               redirect_uris = excluded.redirect_uris
             where oauth_client.kind = 'registered'",
        )
        .bind(self.tenant)
        .bind(client_id)
        .bind(client_name)
        .bind(redirect_uris)
        .execute(&mut *tx)
        .await?;
        event(&mut tx, self.tenant, "client_registered", Some(client_id), None).await?;
        tx.commit().await?;
        self.client(client_id)
            .await?
            .ok_or_else(|| AuthError::InvalidRequest("that client id belongs to a metadata document".into()))
    }

    /// Public registration supplies no credentials and grants no access. Bound
    /// outstanding registrations per tenant and never overwrite an existing ID.
    pub async fn register_public(&self, name: &str, redirects: &[String]) -> Result<Option<String>, AuthError> {
        validate_redirect_uris(redirects)?;
        let mut tx = self.begin().await?;
        sqlx::query("select pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(self.tenant.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "delete from oauth_client c where tenant_id=$1 and metadata->>'dynamic'='true'
            and created_at < now() - interval '1 day' and not exists
            (select 1 from access_grant g where g.tenant_id=c.tenant_id and g.client_id=c.client_id)",
        )
        .bind(self.tenant)
        .execute(&mut *tx)
        .await?;
        let id = format!("dcr-{}", Uuid::now_v7().simple());
        let inserted = sqlx::query("insert into oauth_client (tenant_id,client_id,kind,client_name,redirect_uris,metadata)
            select $1,$2,'registered',$3,$4,jsonb_build_object('dynamic',true)
            where (select count(*) from oauth_client c where tenant_id=$1 and metadata->>'dynamic'='true'
            and not exists (select 1 from access_grant g where g.tenant_id=c.tenant_id and g.client_id=c.client_id)) < 256")
            .bind(self.tenant).bind(&id).bind(name).bind(redirects).execute(&mut *tx).await?;
        if inserted.rows_affected() == 0 {
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(id))
    }

    /// Stores a validated metadata document.
    pub async fn put_metadata_client(&self, metadata: &ClientMetadata) -> Result<Client, AuthError> {
        let mut tx = self.begin().await?;
        sqlx::query(
            "insert into oauth_client (tenant_id, client_id, kind, client_name, redirect_uris, metadata, fetched_at)
             values ($1, $2, 'metadata_document', $3, $4, $5, now())
             on conflict (tenant_id, client_id) do update set client_name = excluded.client_name,
               redirect_uris = excluded.redirect_uris, metadata = excluded.metadata, fetched_at = now()
             where oauth_client.kind = 'metadata_document'",
        )
        .bind(self.tenant)
        .bind(&metadata.client_id)
        .bind(&metadata.client_name)
        .bind(&metadata.redirect_uris)
        .bind(serde_json::to_value(metadata).unwrap_or_default())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.client(&metadata.client_id)
            .await?
            .ok_or_else(|| AuthError::InvalidClient("the client was not stored".into()))
    }

    pub async fn client(&self, client_id: &str) -> Result<Option<Client>, AuthError> {
        let mut tx = self.begin().await?;
        let row: Option<ClientRow> = sqlx::query_as(
            "select client_id, kind, client_name, redirect_uris, fetched_at from oauth_client
             where tenant_id = $1 and client_id = $2",
        )
        .bind(self.tenant)
        .bind(client_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row.map(client_from_row))
    }

    pub async fn clients(&self) -> Result<Vec<Client>, AuthError> {
        let mut tx = self.begin().await?;
        let rows: Vec<ClientRow> = sqlx::query_as(
            "select client_id, kind, client_name, redirect_uris, fetched_at from oauth_client
             where tenant_id = $1 order by created_at",
        )
        .bind(self.tenant)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows.into_iter().map(client_from_row).collect())
    }

    // Grants ----------------------------------------------------------------------------------

    /// Creates a grant for a known client. The projects must be project entities.
    pub async fn create_grant(&self, client_id: &str, spec: &GrantSpec) -> Result<Grant, AuthError> {
        self.create_with_request(client_id, spec, None).await
    }

    pub async fn create_with_request(
        &self,
        client_id: &str,
        spec: &GrantSpec,
        requested: Option<&Scopes>,
    ) -> Result<Grant, AuthError> {
        if requested.is_some_and(|limit| spec.scopes.intersect(limit) != spec.scopes) {
            return Err(AuthError::InvalidScope("grant exceeds requested scopes".into()));
        }
        if spec.scopes.is_empty() {
            return Err(AuthError::InvalidScope("a grant needs at least one scope".into()));
        }
        if spec.expires_at <= Utc::now() {
            return Err(AuthError::InvalidRequest("a grant must expire in the future".into()));
        }
        let mut tx = self.begin().await?;
        if let Some(projects) = &spec.projects {
            let known: i64 = sqlx::query_scalar(
                "select count(*) from entity where tenant_id = $1 and entity_id = any($2) and type = 'project'",
            )
            .bind(self.tenant)
            .bind(projects)
            .fetch_one(&mut *tx)
            .await?;
            if known != projects.len() as i64 {
                return Err(AuthError::InvalidRequest(
                    "every granted project must be a known project".into(),
                ));
            }
        }
        let grant_id: Uuid = sqlx::query_scalar(
            "insert into access_grant (tenant_id, client_id, profile, scopes, projects, include_general, ceiling, expires_at, requested_scopes)
             values ($1, $2, $3, $4, $5, $6, $7::sensitivity, $8, $9) returning grant_id",
        )
        .bind(self.tenant)
        .bind(client_id)
        .bind(spec.profile.as_str())
        .bind(spec.scopes.to_strings())
        .bind(&spec.projects)
        .bind(spec.include_general)
        .bind(spec.ceiling.as_str())
        .bind(spec.expires_at)
        .bind(requested.map(Scopes::to_strings))
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_foreign_key_violation() => {
                AuthError::InvalidClient(format!("no client {client_id}"))
            }
            _ => AuthError::Database(e),
        })?;
        event(&mut tx, self.tenant, "grant_issued", Some(client_id), Some(grant_id)).await?;
        tx.commit().await?;
        self.grant(grant_id)
            .await?
            .ok_or_else(|| AuthError::InvalidRequest("the grant was not stored".into()))
    }

    pub async fn grant(&self, grant_id: Uuid) -> Result<Option<Grant>, AuthError> {
        let mut tx = self.begin().await?;
        let row: Option<GrantRow> = sqlx::query_as(&format!(
            "select {GRANT_COLUMNS} from access_grant g where g.tenant_id = $1 and g.grant_id = $2"
        ))
        .bind(self.tenant)
        .bind(grant_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        row.map(grant_from_row).transpose()
    }

    /// Every grant, newest first, including expired and revoked ones.
    pub async fn grants(&self) -> Result<Vec<Grant>, AuthError> {
        let mut tx = self.begin().await?;
        let rows: Vec<GrantRow> = sqlx::query_as(&format!(
            "select {GRANT_COLUMNS} from access_grant g where g.tenant_id = $1 order by g.created_at desc"
        ))
        .bind(self.tenant)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter().map(grant_from_row).collect()
    }

    /// Include completed sessions with expired credentials so the owner can
    /// distinguish them from connections that can still access Orbit.
    pub async fn connections(&self) -> Result<Vec<Connection>, AuthError> {
        let mut tx = self.begin().await?;
        let rows = sqlx::query_as(
            "select g.grant_id, g.last_activity_at as last_request,
                    greatest(g.last_activity_at,max(t.created_at)) as last_activity,
                    bool_or(t.kind='static' and t.revoked_at is null and t.expires_at>now()) as direct,
                    bool_or(t.revoked_at is null and t.expires_at > now()
                            and (t.kind <> 'refresh' or t.used_at is null)) as connected
             from access_grant g join oauth_token t using (tenant_id,grant_id)
             where g.tenant_id=$1 and g.revoked_at is null and g.expires_at > now()
               and t.kind in ('access','refresh','static')
             group by g.tenant_id,g.grant_id order by connected desc,last_activity desc",
        )
        .bind(self.tenant)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// An abandoned browser approval has no credentials except expired codes.
    /// Lock codes like exchange_code does, then recheck in a fresh snapshot.
    pub async fn cleanup_incomplete(&self) -> Result<usize, AuthError> {
        let mut tx = self.begin().await?;
        let candidates: Vec<Uuid> = sqlx::query_scalar(
            "select g.grant_id from access_grant g
             where g.tenant_id=$1 and g.revoked_at is null
               and (g.requested_scopes is not null or exists
                   (select 1 from oauth_token t where t.tenant_id=$1 and t.grant_id=g.grant_id and t.kind='code'))
               and g.created_at < now() - interval '2 minutes'
               and not exists (select 1 from oauth_token t where t.tenant_id=$1 and t.grant_id=g.grant_id
                   and (t.kind <> 'code' or t.used_at is not null or t.expires_at > now()))
             for update skip locked",
        )
        .bind(self.tenant)
        .fetch_all(&mut *tx)
        .await?;
        if candidates.is_empty() {
            tx.commit().await?;
            return Ok(0);
        }
        sqlx::query("select 1 from oauth_token where tenant_id=$1 and grant_id=any($2) for update")
            .bind(self.tenant)
            .bind(&candidates)
            .execute(&mut *tx)
            .await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "update access_grant g set revoked_at=now() where tenant_id=$1 and grant_id=any($2)
             and not exists (select 1 from oauth_token t where t.tenant_id=$1 and t.grant_id=g.grant_id
                 and (t.kind <> 'code' or t.used_at is not null or t.expires_at > now()))
             returning g.grant_id",
        )
        .bind(self.tenant)
        .bind(&candidates)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            "update oauth_token set revoked_at=now() where tenant_id=$1 and grant_id=any($2) and revoked_at is null",
        )
        .bind(self.tenant)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
        for id in &ids {
            event(&mut tx, self.tenant, "grant_revoked", None, Some(*id)).await?;
        }
        tx.commit().await?;
        Ok(ids.len())
    }

    /// Change only tool permissions. Never revive an expired or revoked credential.
    pub async fn change_permissions(&self, id: Uuid, profile: Profile) -> Result<bool, AuthError> {
        if profile == Profile::Full {
            return Ok(false);
        }
        let mut tx = self.begin().await?;
        let row: Option<GrantRow> = sqlx::query_as(&format!(
            "select {GRANT_COLUMNS} from access_grant g where tenant_id=$1 and grant_id=$2
             and revoked_at is null and expires_at > now() for update"
        ))
        .bind(self.tenant)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else { return Ok(false) };
        let grant = grant_from_row(row)?;
        let mut scopes = profile.scopes();
        if let Some(limit) = &grant.requested_scopes {
            scopes = scopes.intersect(limit);
        }
        if scopes.is_empty()
            || (profile == Profile::CodingAgent && scopes == scopes.intersect(&Profile::ReadOnly.scopes()))
        {
            return Ok(false);
        }
        sqlx::query(
            "update access_grant set profile=$3, scopes=$4, requested_scopes=$5 where tenant_id=$1 and grant_id=$2",
        )
        .bind(self.tenant)
        .bind(id)
        .bind(profile.as_str())
        .bind(scopes.to_strings())
        .bind(grant.requested_scopes.as_ref().map(Scopes::to_strings))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "insert into auth_event (tenant_id, kind, client_id, grant_id, detail)
            values ($1, 'grant_permissions_changed', $2, $3, $4)",
        )
        .bind(self.tenant)
        .bind(grant.client_id)
        .bind(id)
        .bind(serde_json::json!({"before":grant.scopes,"after":scopes}))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Revokes a grant and every credential issued under it. False if it was not active.
    pub async fn revoke_grant(&self, grant_id: Uuid) -> Result<bool, AuthError> {
        let mut tx = self.begin().await?;
        let revoked = sqlx::query(
            "update access_grant set revoked_at = now() where tenant_id = $1 and grant_id = $2 and revoked_at is null",
        )
        .bind(self.tenant)
        .bind(grant_id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        sqlx::query(
            "update oauth_token set revoked_at = now() where tenant_id = $1 and grant_id = $2 and revoked_at is null",
        )
        .bind(self.tenant)
        .bind(grant_id)
        .execute(&mut *tx)
        .await?;
        if revoked {
            event(&mut tx, self.tenant, "grant_revoked", None, Some(grant_id)).await?;
        }
        tx.commit().await?;
        Ok(revoked)
    }

    // Credentials -----------------------------------------------------------------------------

    /// An authorization code for a grant just approved on the consent page.
    pub async fn issue_code(
        &self,
        grant_id: Uuid,
        resource: &str,
        redirect_uri: &str,
        code_challenge: &str,
    ) -> Result<String, AuthError> {
        if !token::valid_challenge(code_challenge) {
            return Err(AuthError::InvalidRequest(
                "code_challenge must be an S256 challenge".into(),
            ));
        }
        let mut tx = self.begin().await?;
        let expires = self.capped(&mut tx, grant_id, self.lifetimes.code).await?;
        let code = token::generate(Kind::Code);
        insert_token(
            &mut tx,
            self.tenant,
            NewToken {
                value: &code,
                kind: Kind::Code,
                grant_id,
                family_id: Uuid::now_v7(),
                resource,
                redirect_uri: Some(redirect_uri),
                code_challenge: Some(code_challenge),
                expires_at: expires,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(code)
    }

    /// Redeems a code (once) for an access token and a refresh token.
    pub async fn exchange_code(&self, x: &CodeExchange<'_>) -> Result<TokenPair, AuthError> {
        let mut tx = self.begin().await?;
        let row: Option<CodeRow> = sqlx::query_as(
            "select grant_id, family_id, resource, redirect_uri, code_challenge, expires_at, used_at
                 from oauth_token where tenant_id = $1 and token_hash = $2 and kind = 'code' and revoked_at is null
                 for update",
        )
        .bind(self.tenant)
        .bind(token::hash(x.code))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(CodeRow {
            grant_id,
            family_id: family,
            resource,
            redirect_uri,
            code_challenge: challenge,
            expires_at,
            used_at,
        }) = row
        else {
            return Err(AuthError::InvalidGrant("unknown or revoked code".into()));
        };
        if used_at.is_some() {
            // A code used twice: revoke whatever the first use issued.
            revoke_family(&mut tx, self.tenant, family).await?;
            event(&mut tx, self.tenant, "code_reuse", None, Some(grant_id)).await?;
            tx.commit().await?;
            return Err(AuthError::InvalidGrant("the code was already used".into()));
        }
        let grant = active_grant(&mut tx, self.tenant, grant_id).await?;
        let checks = [
            (expires_at > Utc::now(), "the code has expired"),
            (grant.client_id == x.client_id, "the code was issued to another client"),
            (
                redirect_uri.as_deref() == Some(x.redirect_uri),
                "redirect_uri does not match",
            ),
            (
                challenge
                    .as_deref()
                    .is_some_and(|c| token::pkce_matches(x.code_verifier, c)),
                "code_verifier does not match",
            ),
        ];
        if let Some((_, why)) = checks.iter().find(|(ok, _)| !ok) {
            return Err(AuthError::InvalidGrant((*why).into()));
        }
        if resource != x.resource {
            return Err(AuthError::InvalidTarget(
                "resource does not match the authorization request".into(),
            ));
        }
        sqlx::query("update oauth_token set used_at = now() where tenant_id = $1 and token_hash = $2")
            .bind(self.tenant)
            .bind(token::hash(x.code))
            .execute(&mut *tx)
            .await?;
        let pair = self.issue_pair(&mut tx, &grant, family, &resource).await?;
        tx.commit().await?;
        Ok(pair)
    }

    /// Spends a refresh token for a new pair. Presenting a spent one revokes its family.
    pub async fn refresh(
        &self,
        refresh_token: &str,
        client_id: &str,
        resource: Option<&str>,
    ) -> Result<TokenPair, AuthError> {
        let mut tx = self.begin().await?;
        let row: Option<RefreshRow> = sqlx::query_as(
            "select grant_id, family_id, resource, expires_at, used_at from oauth_token
             where tenant_id = $1 and token_hash = $2 and kind = 'refresh' and revoked_at is null for update",
        )
        .bind(self.tenant)
        .bind(token::hash(refresh_token))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(RefreshRow {
            grant_id,
            family_id: family,
            resource: bound,
            expires_at,
            used_at,
        }) = row
        else {
            return Err(AuthError::InvalidGrant("unknown or revoked refresh token".into()));
        };
        if used_at.is_some() {
            revoke_family(&mut tx, self.tenant, family).await?;
            event(&mut tx, self.tenant, "refresh_reuse", Some(client_id), Some(grant_id)).await?;
            tx.commit().await?;
            return Err(AuthError::InvalidGrant(
                "the refresh token was already used; every token from it is revoked".into(),
            ));
        }
        if expires_at <= Utc::now() {
            return Err(AuthError::InvalidGrant("the refresh token has expired".into()));
        }
        let grant = active_grant(&mut tx, self.tenant, grant_id).await?;
        if grant.client_id != client_id {
            return Err(AuthError::InvalidGrant(
                "the refresh token was issued to another client".into(),
            ));
        }
        if resource.is_some_and(|r| r != bound) {
            return Err(AuthError::InvalidTarget("resource does not match the grant".into()));
        }
        sqlx::query("update oauth_token set used_at = now() where tenant_id = $1 and token_hash = $2")
            .bind(self.tenant)
            .bind(token::hash(refresh_token))
            .execute(&mut *tx)
            .await?;
        let pair = self.issue_pair(&mut tx, &grant, family, &bound).await?;
        tx.commit().await?;
        Ok(pair)
    }

    /// A token for a client that cannot do OAuth, valid until its grant expires. Shown once.
    pub async fn issue_static_token(&self, grant_id: Uuid, resource: &str) -> Result<String, AuthError> {
        let mut tx = self.begin().await?;
        let grant = active_grant(&mut tx, self.tenant, grant_id).await?;
        let value = token::generate(Kind::Static);
        insert_token(
            &mut tx,
            self.tenant,
            NewToken {
                value: &value,
                kind: Kind::Static,
                grant_id,
                family_id: Uuid::now_v7(),
                resource,
                redirect_uri: None,
                code_challenge: None,
                expires_at: grant.expires_at,
            },
        )
        .await?;
        event(
            &mut tx,
            self.tenant,
            "static_token_issued",
            Some(&grant.client_id),
            Some(grant_id),
        )
        .await?;
        tx.commit().await?;
        Ok(value)
    }

    /// Revokes a credential (RFC 7009). A refresh token takes its family with it. Unknown
    /// tokens are not an error.
    pub async fn revoke_token(&self, value: &str) -> Result<(), AuthError> {
        let mut tx = self.begin().await?;
        let row: Option<(String, Uuid, Uuid)> = sqlx::query_as(
            "select kind, family_id, grant_id from oauth_token where tenant_id = $1 and token_hash = $2",
        )
        .bind(self.tenant)
        .bind(token::hash(value))
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((kind, family, grant)) = row {
            if kind == "refresh" || kind == "code" {
                revoke_family(&mut tx, self.tenant, family).await?;
            } else {
                sqlx::query(
                    "update oauth_token set revoked_at = now() where tenant_id = $1 and token_hash = $2 and revoked_at is null",
                )
                .bind(self.tenant)
                .bind(token::hash(value))
                .execute(&mut *tx)
                .await?;
            }
            event(&mut tx, self.tenant, "token_revoked", None, Some(grant)).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The principal a bearer token stands for, if it is a live access or static token for
    /// `resource` under an active grant.
    pub async fn authenticate(&self, bearer: &str, resource: &str) -> Result<Principal, AuthError> {
        let mut tx = self.begin().await?;
        let row: Option<AccessRow> = sqlx::query_as(
            "select grant_id, resource, expires_at, revoked_at from oauth_token
             where tenant_id = $1 and token_hash = $2 and kind in ('access', 'static')",
        )
        .bind(self.tenant)
        .bind(token::hash(bearer))
        .fetch_optional(&mut *tx)
        .await?;
        let Some(AccessRow {
            grant_id,
            resource: bound,
            expires_at,
            revoked_at,
        }) = row
        else {
            return Err(AuthError::InvalidToken("unknown token".into()));
        };
        if revoked_at.is_some() {
            return Err(AuthError::InvalidToken("the token was revoked".into()));
        }
        if expires_at <= Utc::now() {
            return Err(AuthError::InvalidToken("the token has expired".into()));
        }
        if bound != resource {
            return Err(AuthError::InvalidToken("the token is for another resource".into()));
        }
        let grant = active_grant(&mut tx, self.tenant, grant_id)
            .await
            .map_err(|_| AuthError::InvalidToken("the grant has expired or was revoked".into()))?;
        let client_name: String =
            sqlx::query_scalar("select client_name from oauth_client where tenant_id = $1 and client_id = $2")
                .bind(self.tenant)
                .bind(&grant.client_id)
                .fetch_one(&mut *tx)
                .await?;
        // Bound write volume for clients polling or issuing many calls at once.
        sqlx::query(
            "update access_grant set last_activity_at=now()
            where tenant_id=$1 and grant_id=$2
            and (last_activity_at is null or last_activity_at < now() - interval '1 minute')",
        )
        .bind(self.tenant)
        .bind(grant_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Principal::Client { grant, client_name })
    }

    async fn issue_pair(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        grant: &Grant,
        family: Uuid,
        resource: &str,
    ) -> Result<TokenPair, AuthError> {
        let access = token::generate(Kind::Access);
        let refresh = token::generate(Kind::Refresh);
        let access_expires = (Utc::now() + self.lifetimes.access).min(grant.expires_at);
        let refresh_expires = (Utc::now() + self.lifetimes.refresh).min(grant.expires_at);
        for (value, kind, expires_at) in [
            (&access, Kind::Access, access_expires),
            (&refresh, Kind::Refresh, refresh_expires),
        ] {
            insert_token(
                tx,
                self.tenant,
                NewToken {
                    value,
                    kind,
                    grant_id: grant.grant_id,
                    family_id: family,
                    resource,
                    redirect_uri: None,
                    code_challenge: None,
                    expires_at,
                },
            )
            .await?;
        }
        event(
            tx,
            self.tenant,
            "token_issued",
            Some(&grant.client_id),
            Some(grant.grant_id),
        )
        .await?;
        Ok(TokenPair {
            access_token: access,
            token_type: "Bearer",
            expires_in: (access_expires - Utc::now()).num_seconds().max(0),
            refresh_token: refresh,
            scope: grant.scopes.to_string(),
        })
    }

    /// Now plus `lifetime`, but no later than the grant's expiry; the grant must be active.
    async fn capped(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        grant_id: Uuid,
        lifetime: Duration,
    ) -> Result<DateTime<Utc>, AuthError> {
        let grant = active_grant(tx, self.tenant, grant_id).await?;
        Ok((Utc::now() + lifetime).min(grant.expires_at))
    }
}

struct NewToken<'a> {
    value: &'a str,
    kind: Kind,
    grant_id: Uuid,
    family_id: Uuid,
    resource: &'a str,
    redirect_uri: Option<&'a str>,
    code_challenge: Option<&'a str>,
    expires_at: DateTime<Utc>,
}

async fn insert_token(
    tx: &mut Transaction<'static, Postgres>,
    tenant: Uuid,
    t: NewToken<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "insert into oauth_token (tenant_id, token_hash, kind, grant_id, family_id, resource, redirect_uri,
                                  code_challenge, expires_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(tenant)
    .bind(token::hash(t.value))
    .bind(t.kind.as_str())
    .bind(t.grant_id)
    .bind(t.family_id)
    .bind(t.resource)
    .bind(t.redirect_uri)
    .bind(t.code_challenge)
    .bind(t.expires_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn revoke_family(tx: &mut Transaction<'static, Postgres>, tenant: Uuid, family: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "update oauth_token set revoked_at = now() where tenant_id = $1 and family_id = $2 and revoked_at is null",
    )
    .bind(tenant)
    .bind(family)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn active_grant(
    tx: &mut Transaction<'static, Postgres>,
    tenant: Uuid,
    grant_id: Uuid,
) -> Result<Grant, AuthError> {
    let row: Option<GrantRow> = sqlx::query_as(&format!(
        "select {GRANT_COLUMNS} from access_grant g where g.tenant_id = $1 and g.grant_id = $2"
    ))
    .bind(tenant)
    .bind(grant_id)
    .fetch_optional(&mut **tx)
    .await?;
    let grant = row
        .map(grant_from_row)
        .transpose()?
        .ok_or_else(|| AuthError::InvalidGrant("unknown grant".into()))?;
    if !grant.is_active(Utc::now()) {
        return Err(AuthError::InvalidGrant("the grant has expired or was revoked".into()));
    }
    Ok(grant)
}

async fn event(
    tx: &mut Transaction<'static, Postgres>,
    tenant: Uuid,
    kind: &str,
    client_id: Option<&str>,
    grant_id: Option<Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query("insert into auth_event (tenant_id, kind, client_id, grant_id) values ($1, $2, $3, $4)")
        .bind(tenant)
        .bind(kind)
        .bind(client_id)
        .bind(grant_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn client_from_row(r: ClientRow) -> Client {
    Client {
        client_id: r.client_id,
        kind: if r.kind == "metadata_document" {
            ClientKind::MetadataDocument
        } else {
            ClientKind::Registered
        },
        client_name: r.client_name,
        redirect_uris: r.redirect_uris,
        fetched_at: r.fetched_at,
    }
}

fn grant_from_row(r: GrantRow) -> Result<Grant, AuthError> {
    let (
        grant_id,
        client_id,
        profile,
        scopes,
        projects,
        include_general,
        ceiling,
        created_at,
        expires_at,
        revoked_at,
        requested,
    ) = r;
    let bad = |what: &str| AuthError::InvalidGrant(format!("stored grant has an unknown {what}"));
    Ok(Grant {
        requested_scopes: requested.map(|s| Scopes::parse(&s.join(" "))),
        grant_id,
        client_id,
        profile: Profile::parse(&profile).ok_or_else(|| bad("profile"))?,
        scopes: Scopes::parse(&scopes.join(" ")),
        projects,
        include_general,
        ceiling: parse_sensitivity(&ceiling).ok_or_else(|| bad("ceiling"))?,
        created_at,
        expires_at,
        revoked_at,
    })
}

/// Parses a sensitivity label (`public`, `work`, `personal`, `sensitive`).
pub fn parse_sensitivity(s: &str) -> Option<Sensitivity> {
    [
        Sensitivity::Public,
        Sensitivity::Work,
        Sensitivity::Personal,
        Sensitivity::Sensitive,
    ]
    .into_iter()
    .find(|x| x.as_str() == s)
}
