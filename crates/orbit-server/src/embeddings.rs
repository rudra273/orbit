//! Owner-selected embedding space and the provider gate used for indexing and recall.

use orbit_core::{Access, access::db};
use orbit_embed::{EmbedError, EmbedFuture, Embedder, Role, Space};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

pub struct EmbeddingChoice {
    pub space: Space,
    pub provider: Arc<dyn Embedder>,
}

pub struct EmbeddingSettings {
    pool: PgPool,
    tenant: Uuid,
    choices: Vec<EmbeddingChoice>,
    selected: watch::Sender<Option<usize>>,
    update: Mutex<()>,
}

impl EmbeddingSettings {
    pub async fn load(pool: PgPool, tenant: Uuid, choices: Vec<EmbeddingChoice>) -> Result<Self, sqlx::Error> {
        let mut tx = db::system(&pool, tenant, &Access::Owner).await?;
        let saved: Option<(bool, Option<String>)> =
            sqlx::query_as("select enabled, space_id from orbit_embedding_settings where tenant_id = $1")
                .bind(tenant)
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        let selected = match saved {
            Some((true, Some(id))) => choices.iter().position(|choice| choice.space.id == id),
            // The original toggle only controlled the environment-configured hosted model.
            Some((true, None)) => choices.iter().position(|choice| choice.space.hosted),
            Some((false, _)) => None,
            None => (!choices.is_empty()).then_some(0),
        };
        Ok(Self {
            pool,
            tenant,
            choices,
            selected: watch::channel(selected).0,
            update: Mutex::new(()),
        })
    }

    pub fn spaces(&self) -> impl Iterator<Item = &Space> {
        self.choices.iter().map(|choice| &choice.space)
    }

    pub fn selected(&self) -> Option<&Space> {
        self.selected.borrow().map(|index| &self.choices[index].space)
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Option<usize>> {
        self.selected.subscribe()
    }

    pub(crate) fn space_at(&self, index: usize) -> &Space {
        &self.choices[index].space
    }

    pub async fn select(&self, id: Option<&str>) -> Result<bool, sqlx::Error> {
        let selected = match id {
            Some(id) => match self.choices.iter().position(|choice| choice.space.id == id) {
                Some(index) => Some(index),
                None => return Ok(false),
            },
            None => None,
        };
        let _update = self.update.lock().await;
        let mut tx = db::system(&self.pool, self.tenant, &Access::Owner).await?;
        sqlx::query(
            "insert into orbit_embedding_settings (tenant_id, enabled, space_id) values ($1, $2, $3)
             on conflict (tenant_id) do update set enabled = excluded.enabled, space_id = excluded.space_id",
        )
        .bind(self.tenant)
        .bind(selected.is_some())
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.selected.send_if_modified(|current| {
            if *current == selected {
                return false;
            }
            *current = selected;
            true
        });
        Ok(true)
    }

    pub async fn caught_up(&self, space: &Space) -> Result<bool, sqlx::Error> {
        let mut tx = db::system(&self.pool, self.tenant, &Access::Owner).await?;
        sqlx::query_scalar(
            "select exists(select 1 from embedding_space where tenant_id = $1 and space_id = $2 and state = 'active')
             and coalesce((select last_seq from feed_cursor where tenant_id = $1 and consumer = $3), 0)
                 >= coalesce((select max(tenant_seq) from outbox where tenant_id = $1), 0)",
        )
        .bind(self.tenant)
        .bind(&space.id)
        .bind(format!("dense:{}", space.id))
        .fetch_one(&mut *tx)
        .await
    }
}

impl Embedder for EmbeddingSettings {
    fn embed<'a>(&'a self, space: &'a Space, role: Role, texts: &'a [String]) -> EmbedFuture<'a> {
        Box::pin(async move {
            let mut selection = self.selected.subscribe();
            let index = (*selection.borrow_and_update()).ok_or(EmbedError::Disabled)?;
            let choice = &self.choices[index];
            if choice.space != *space {
                return Err(EmbedError::Disabled);
            }
            tokio::select! {
                biased;
                _ = selection.changed() => Err(EmbedError::Disabled),
                result = async { choice.provider.embed(space, role, texts).await } => result,
            }
        })
    }
}
