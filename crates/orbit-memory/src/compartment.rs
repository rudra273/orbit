//! Where a write lands: the project its source belongs to, checked against the writer's grant
//! ([11 §4.1](../../../docs/architecture/11-security-privacy.md#41-grants)).
//!
//! Every write is stored as evidence in a source, and a source belongs to at most one project
//! (`source.project_id`, empty = general). That label decides who can read the write and
//! everything derived from it, so it is fixed before anything is stored:
//!
//! - the projects a write names (explicitly, or as a claim's subject, object or scope) must
//!   resolve to one project the writer can see;
//! - a client whose grant covers exactly one project writes into it by default;
//! - the result must be inside the grant: a client cannot write into a project it cannot read,
//!   or into general memory when its grant excludes it.

use crate::{Memory, MemoryError, project::ProjectHints};
use orbit_core::{Access, Sensitivity};
use uuid::Uuid;

/// The sensitivity client writes are stored at (see `write::write_evidence`).
const WRITE_SENSITIVITY: Sensitivity = Sensitivity::Work;

impl Memory {
    /// The project a write belongs to. `explicit` is a project already resolved; `names` are
    /// project names the write mentions. A name the writer cannot see is refused under a grant
    /// limited to some projects; for the owner and all-project grants it is left to intake,
    /// and the write's evidence stays general.
    pub(crate) async fn write_target(
        &self,
        explicit: Option<Uuid>,
        names: &[String],
    ) -> Result<Option<Uuid>, MemoryError> {
        let limited = matches!(&self.access, Access::Grant(m) if m.projects.is_some());
        let mut projects: Vec<Uuid> = explicit.into_iter().collect();
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            let hints = ProjectHints {
                name: Some(name.to_string()),
                ..Default::default()
            };
            match self.resolve_project(&hints).await? {
                Some((id, _)) => projects.push(id),
                None if limited => {
                    return Err(MemoryError::Invalid(format!(
                        "no project named {name} in this client's grant"
                    )));
                }
                None => {}
            }
        }
        projects.sort();
        projects.dedup();
        if projects.len() > 1 {
            return Err(MemoryError::Invalid(
                "a write belongs to one project; this one names several".into(),
            ));
        }
        let only_granted = match &self.access {
            Access::Grant(m) => match m.projects.as_deref() {
                Some([only]) => Some(*only),
                _ => None,
            },
            Access::Owner => None,
        };
        let target = projects.pop().or(only_granted);
        self.check_writable(target)?;
        Ok(target)
    }

    /// Refuses a write into a compartment outside the grant.
    pub(crate) fn check_writable(&self, project: Option<Uuid>) -> Result<(), MemoryError> {
        let compartments: Vec<Uuid> = project.into_iter().collect();
        if self.access.admits(&compartments, WRITE_SENSITIVITY) {
            return Ok(());
        }
        Err(MemoryError::Invalid(match project {
            Some(_) => "that project is outside this client's grant".into(),
            None => "this client's grant does not include general memory; name one of its projects".into(),
        }))
    }

    /// The compartments of a belief, as the database computes them for the mask.
    pub(crate) async fn belief_compartments(&self, belief: Uuid) -> Result<Vec<Uuid>, MemoryError> {
        let mut tx = self.begin().await?;
        let compartments: Vec<Uuid> = sqlx::query_scalar("select orbit_belief_compartments($1, $2)")
            .bind(self.tenant_id)
            .bind(belief)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(compartments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::Mask;

    fn memory(access: Access) -> Memory {
        // A lazy pool never connects; check_writable needs none.
        let pool = sqlx::PgPool::connect_lazy("postgres://unused@127.0.0.1/unused").expect("lazy pool");
        Memory::new(pool, Uuid::nil()).with_access(access)
    }

    fn grant(projects: Option<Vec<Uuid>>, general: bool) -> Access {
        Access::Grant(Mask {
            grant_id: Uuid::nil(),
            projects,
            include_general: general,
            ceiling: Sensitivity::Work,
        })
    }

    #[tokio::test]
    async fn writes_stay_inside_the_grant() {
        let (orbit, atlas) = (Uuid::now_v7(), Uuid::now_v7());
        let m = memory(grant(Some(vec![orbit]), false));
        assert!(m.check_writable(Some(orbit)).is_ok());
        assert!(m.check_writable(Some(atlas)).is_err());
        assert!(m.check_writable(None).is_err());
        assert!(memory(grant(None, true)).check_writable(None).is_ok());
        assert!(memory(Access::Owner).check_writable(Some(atlas)).is_ok());
    }
}
