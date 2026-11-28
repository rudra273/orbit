//! Drain and pause memory writers for a deployment cutover.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use orbit_core::{Access, access::db};
use sqlx::PgPool;
use tokio::sync::{RwLock, RwLockReadGuard, watch};
use uuid::Uuid;

pub struct WriteGate {
    pool: PgPool,
    tenant: Uuid,
    active: RwLock<()>,
    paused: watch::Sender<bool>,
}

pub const PAUSED_MESSAGE: &str = "Memory writes are paused. Resume writes in Backups and try again.";

pub fn rejected() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, PAUSED_MESSAGE).into_response()
}

impl WriteGate {
    pub fn new(pool: PgPool, tenant: Uuid) -> Self {
        Self {
            pool,
            tenant,
            active: RwLock::new(()),
            paused: watch::channel(false).0,
        }
    }

    pub async fn load(&self) -> Result<(), sqlx::Error> {
        let mut tx = db::system(&self.pool, self.tenant, &Access::Owner).await?;
        let paused = sqlx::query_scalar::<_, bool>("select paused from orbit_write_pause where tenant_id = $1")
            .bind(self.tenant)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false);
        tx.commit().await?;
        self.paused.send_replace(paused);
        Ok(())
    }

    pub fn paused(&self) -> bool {
        *self.paused.borrow()
    }

    /// A writer holds this permit through the completion of its work.
    pub async fn enter(&self) -> Option<RwLockReadGuard<'_, ()>> {
        let permit = self.active.read().await;
        (!self.paused()).then_some(permit)
    }

    /// Workers wait while paused and let any in-flight batch finish before a pause takes effect.
    pub async fn wait(&self) -> RwLockReadGuard<'_, ()> {
        let mut pause = self.paused.subscribe();
        loop {
            if let Some(permit) = self.enter().await {
                return permit;
            }
            pause.wait_for(|paused| !*paused).await.expect("gate owns the sender");
        }
    }

    pub async fn set_paused(&self, paused: bool) -> Result<(), sqlx::Error> {
        let _drained = self.active.write().await;
        let mut tx = db::system(&self.pool, self.tenant, &Access::Owner).await?;
        sqlx::query(
            "insert into orbit_write_pause (tenant_id, paused) values ($1, $2)
             on conflict (tenant_id) do update set paused = excluded.paused",
        )
        .bind(self.tenant)
        .bind(paused)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.paused.send_replace(paused);
        Ok(())
    }
}
