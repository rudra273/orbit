//! What one request may see: the whole brain, or the part of it a client's grant covers
//! ([11 §4](../../../docs/architecture/11-security-privacy.md#4-access-control)).
//!
//! The mask itself is enforced in PostgreSQL (migration 0012): a request under a grant runs its
//! reads as the role `orbit_client` with the grant in transaction settings, and restrictive
//! policies hide every row outside it. [`Access::admits`] is the same rule in Rust, for checks
//! made before anything is read, such as whether a client may write into a project.
//!
//! With the `db` feature, [`db`] opens transactions with the access applied.

use crate::Sensitivity;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The data side of a grant: which compartments and up to which sensitivity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mask {
    pub grant_id: Uuid,
    /// Granted projects; `None` means every project.
    pub projects: Option<Vec<Uuid>>,
    /// Whether memory that belongs to no project is included.
    pub include_general: bool,
    /// The highest sensitivity the client may see.
    pub ceiling: Sensitivity,
}

/// Who a request reads for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Access {
    /// The owner, or Orbit's own workers: everything.
    #[default]
    Owner,
    /// A connected client, under its grant.
    Grant(Mask),
}

impl Access {
    /// Whether an item in these compartments (projects; empty = general) and at this
    /// sensitivity is inside the grant. Mirrors `orbit_admits` in migration 0012.
    pub fn admits(&self, compartments: &[Uuid], sensitivity: Sensitivity) -> bool {
        let Access::Grant(mask) = self else { return true };
        if sensitivity > mask.ceiling {
            return false;
        }
        if compartments.is_empty() {
            return mask.include_general;
        }
        match &mask.projects {
            None => true,
            Some(granted) => compartments.iter().all(|c| granted.contains(c)),
        }
    }

    /// Identifies what this access can see, for keying caches: equal keys, equal views.
    pub fn policy_key(&self) -> String {
        match self {
            Access::Owner => "owner".into(),
            Access::Grant(m) => {
                let projects = match &m.projects {
                    None => "*".to_string(),
                    Some(p) => {
                        let mut p: Vec<String> = p.iter().map(Uuid::to_string).collect();
                        p.sort();
                        p.join(",")
                    }
                };
                format!("p={projects};g={};c={}", m.include_general, m.ceiling.as_str())
            }
        }
    }

    /// The transaction settings that carry this access to the database's policies. Settings
    /// are transaction-local, so the owner needs none: unset means not under a grant.
    pub fn settings(&self) -> Vec<(&'static str, String)> {
        match self {
            Access::Owner => Vec::new(),
            Access::Grant(m) => vec![
                ("orbit.grant_id", m.grant_id.to_string()),
                (
                    "orbit.grant_projects",
                    match &m.projects {
                        None => "*".into(),
                        Some(p) => format!("{{{}}}", p.iter().map(Uuid::to_string).collect::<Vec<_>>().join(",")),
                    },
                ),
                (
                    "orbit.grant_general",
                    if m.include_general { "on" } else { "off" }.into(),
                ),
                ("orbit.grant_ceiling", m.ceiling.as_str().into()),
            ],
        }
    }

    pub fn is_owner(&self) -> bool {
        matches!(self, Access::Owner)
    }
}

/// Transactions with an [`Access`] applied.
#[cfg(feature = "db")]
pub mod db {
    use super::Access;
    use sqlx::{PgPool, Postgres, Transaction};
    use uuid::Uuid;

    /// The role reads under a grant run as; its policies are in migration 0012.
    pub const CLIENT_ROLE: &str = "orbit_client";

    /// A transaction for reading on behalf of `access`: under a grant it runs as the restricted
    /// role, so the database hides everything outside the grant from every statement in it.
    pub async fn read(
        pool: &PgPool,
        tenant: Uuid,
        access: &Access,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = system(pool, tenant, access).await?;
        if !access.is_owner() {
            sqlx::query(&format!("set local role {CLIENT_ROLE}"))
                .execute(&mut *tx)
                .await?;
        }
        Ok(tx)
    }

    /// A transaction with full visibility, for Orbit's own work (revision, admission). The grant
    /// is still in its settings, so a statement can filter with the `orbit_*_admitted` functions
    /// where it hands data to the client.
    pub async fn system(
        pool: &PgPool,
        tenant: Uuid,
        access: &Access,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("select set_config('orbit.tenant_id', $1, true)")
            .bind(tenant.to_string())
            .execute(&mut *tx)
            .await?;
        for (name, value) in access.settings() {
            sqlx::query("select set_config($1, $2, true)")
                .bind(name)
                .bind(value)
                .execute(&mut *tx)
                .await?;
        }
        Ok(tx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(projects: Option<Vec<Uuid>>, general: bool, ceiling: Sensitivity) -> Access {
        Access::Grant(Mask {
            grant_id: Uuid::nil(),
            projects,
            include_general: general,
            ceiling,
        })
    }

    #[test]
    fn owner_sees_everything() {
        assert!(Access::Owner.admits(&[Uuid::now_v7()], Sensitivity::Sensitive));
    }

    #[test]
    fn grants_need_every_compartment_and_the_ceiling() {
        let (orbit, atlas) = (Uuid::now_v7(), Uuid::now_v7());
        let g = grant(Some(vec![orbit]), true, Sensitivity::Work);
        assert!(g.admits(&[orbit], Sensitivity::Work));
        assert!(g.admits(&[], Sensitivity::Public));
        assert!(!g.admits(&[atlas], Sensitivity::Public));
        assert!(!g.admits(&[orbit, atlas], Sensitivity::Public));
        assert!(!g.admits(&[orbit], Sensitivity::Personal));
        assert!(!grant(Some(vec![orbit]), false, Sensitivity::Work).admits(&[], Sensitivity::Public));
        assert!(grant(None, false, Sensitivity::Work).admits(&[atlas], Sensitivity::Work));
    }

    #[test]
    fn policy_keys_ignore_project_order_and_the_grant_id() {
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        let one = grant(Some(vec![a, b]), true, Sensitivity::Work);
        let mut two = grant(Some(vec![b, a]), true, Sensitivity::Work);
        if let Access::Grant(m) = &mut two {
            m.grant_id = Uuid::now_v7();
        }
        assert_eq!(one.policy_key(), two.policy_key());
        assert_ne!(
            one.policy_key(),
            grant(Some(vec![a]), true, Sensitivity::Work).policy_key()
        );
    }
}
