//! Project memory: which project a client is in, and the living brief built from its beliefs
//! ([09](../../../docs/architecture/09-project-memory.md)).
//!
//! **Binding.** A client passes hints — a git remote, the repository's root commit, a folder, a
//! name — and Orbit resolves them through `project_binding`, falling back to the name. Binding
//! a hint is explicit (`bind`), never guessed.
//!
//! **The brief.** Sections are assembled from the project's current beliefs by template, grouped
//! by kind; values are rendered from their handles, so commands and versions are byte-exact; and
//! every line carries the ids of the beliefs it rests on. No model writes any of it. The brief's
//! version is a hash of the belief versions it cites, so a client can tell when it changed.
//! **Delta**: the beliefs about the project opened or closed since a time.

use crate::{BeliefItem, Memory, MemoryError, When, entity};
use chrono::{DateTime, Utc};
use orbit_core::sha256;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Default, Deserialize, schemars::JsonSchema)]
pub struct ProjectHints {
    /// The project's name, if known.
    #[serde(default)]
    pub name: Option<String>,
    /// `git remote get-url origin`.
    #[serde(default)]
    pub git_remote: Option<String>,
    /// `git rev-list --max-parents=0 HEAD`: stable across clones and renames.
    #[serde(default)]
    pub root_commit: Option<String>,
    /// The workspace folder.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct BriefLine {
    pub text: String,
    /// The beliefs this line rests on.
    pub cites: Vec<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct BriefSection {
    pub title: String,
    pub lines: Vec<BriefLine>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema)]
pub struct Brief {
    pub project: String,
    /// Changes whenever a belief the brief cites changes.
    pub version: String,
    pub sections: Vec<BriefSection>,
    /// Suggestions about the project that were never decided.
    pub proposed: Vec<BriefLine>,
}

/// Section order and titles, by belief kind.
const SECTIONS: &[(&str, &str)] = &[
    ("project.stack", "Stack"),
    ("project.rationale", "Why"),
    ("project.decision", "Rejected options"),
    ("project.architecture", "Architecture"),
    ("project.procedure", "Commands"),
    ("project.config", "Configuration"),
    ("project.people", "People"),
];

fn normalise(kind: &str, fingerprint: &str) -> String {
    let f = fingerprint.trim().to_lowercase();
    let f = f.trim_end_matches('/');
    let f = if kind == "git_remote" {
        f.trim_end_matches(".git")
    } else {
        f
    };
    f.to_string()
}

impl ProjectHints {
    fn fingerprints(&self) -> Vec<(&'static str, String)> {
        [
            ("git_remote", &self.git_remote),
            ("root_commit", &self.root_commit),
            ("folder", &self.folder),
        ]
        .into_iter()
        .filter_map(|(k, v)| {
            v.as_deref()
                .filter(|v| !v.trim().is_empty())
                .map(|v| (k, normalise(k, v)))
        })
        .collect()
    }
}

impl Memory {
    /// The project the hints point at: a bound fingerprint first (root commit, remote, folder),
    /// then a project of that name.
    pub async fn resolve_project(&self, hints: &ProjectHints) -> Result<Option<(Uuid, String)>, MemoryError> {
        let mut tx = self.read().await?;
        for (kind, fingerprint) in hints.fingerprints() {
            let found: Option<(Uuid, String)> = sqlx::query_as(
                "select e.entity_id, e.canonical_name from project_binding b join entity e
                   on e.tenant_id = b.tenant_id and e.entity_id = b.project_id
                 where b.tenant_id = $1 and b.kind = $2 and b.fingerprint = $3",
            )
            .bind(self.tenant_id)
            .bind(kind)
            .bind(&fingerprint)
            .fetch_optional(&mut *tx)
            .await?;
            if found.is_some() {
                tx.commit().await?;
                return Ok(found);
            }
        }
        let by_name = match hints.name.as_deref().filter(|n| !n.trim().is_empty()) {
            Some(name) => sqlx::query_as(
                "select e.entity_id, e.canonical_name from entity_alias a join entity e using (tenant_id, entity_id)
                     where a.tenant_id = $1 and a.norm = $2 and e.type = 'project' order by e.created_at limit 1",
            )
            .bind(self.tenant_id)
            .bind(entity::norm(name))
            .fetch_optional(&mut *tx)
            .await?,
            None => None,
        };
        tx.commit().await?;
        Ok(by_name)
    }

    /// Binds every fingerprint in the hints to the named project, creating the project if needed.
    /// Conversations already recorded from a bound folder join the project.
    ///
    /// Under a grant the project must be one the client can see (only an all-project grant may
    /// create one), and a fingerprint already bound to another project is not moved.
    pub async fn bind_project(&self, name: &str, hints: &ProjectHints) -> Result<Uuid, MemoryError> {
        if name.trim().is_empty() {
            return Err(MemoryError::Invalid("a project needs a name".into()));
        }
        if !self.access.is_owner() {
            let named = ProjectHints {
                name: Some(name.into()),
                ..Default::default()
            };
            let existing = self.resolve_project(&named).await?.map(|(id, _)| id);
            self.write_target(existing, &[name.to_string()]).await?;
        }
        let mut tx = self.begin().await?;
        let project = entity::resolve(
            &mut tx,
            self.tenant_id,
            &entity::EntityRef {
                name: name.into(),
                kind: "project".into(),
            },
        )
        .await?;
        self.check_writable(Some(project))?;
        for (kind, fingerprint) in hints.fingerprints() {
            if !self.access.is_owner() {
                let taken: Option<Uuid> = sqlx::query_scalar(
                    "select project_id from project_binding where tenant_id = $1 and kind = $2 and fingerprint = $3",
                )
                .bind(self.tenant_id)
                .bind(kind)
                .bind(&fingerprint)
                .fetch_optional(&mut *tx)
                .await?;
                if taken.is_some_and(|p| p != project) {
                    return Err(MemoryError::Invalid(format!(
                        "that {kind} is already bound to another project; the owner can move it"
                    )));
                }
            }
            sqlx::query(
                "insert into project_binding (tenant_id, kind, fingerprint, project_id) values ($1, $2, $3, $4)
                 on conflict (tenant_id, kind, fingerprint) do update set project_id = excluded.project_id",
            )
            .bind(self.tenant_id)
            .bind(kind)
            .bind(&fingerprint)
            .bind(project)
            .execute(&mut *tx)
            .await?;
            if kind == "folder" {
                // Conversations recorded in that folder before it was bound.
                sqlx::query(
                    "update source set project_id = $3
                     where tenant_id = $1 and project_id is null
                       and lower(rtrim(btrim(meta->>'cwd'), '/')) = $2",
                )
                .bind(self.tenant_id)
                .bind(&fingerprint)
                .bind(project)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(project)
    }

    /// Every project the reader can see, by name.
    pub async fn projects(&self) -> Result<Vec<(Uuid, String)>, MemoryError> {
        let mut tx = self.read().await?;
        let rows = sqlx::query_as(
            "select entity_id, canonical_name from entity where tenant_id = $1 and type = 'project'
             order by lower(canonical_name)",
        )
        .bind(self.tenant_id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// The project a recorded folder belongs to, by its binding.
    pub async fn project_for_folder(&self, folder: &str) -> Result<Option<Uuid>, MemoryError> {
        let hints = ProjectHints {
            folder: Some(folder.into()),
            ..Default::default()
        };
        Ok(self.resolve_project(&hints).await?.map(|(id, _)| id))
    }

    /// A project's name.
    pub(crate) async fn project_name(&self, project: Uuid) -> Result<String, MemoryError> {
        let mut tx = self.read().await?;
        let name: String =
            sqlx::query_scalar("select canonical_name from entity where tenant_id = $1 and entity_id = $2")
                .bind(self.tenant_id)
                .bind(project)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(name)
    }

    /// The living brief of a project.
    pub async fn brief(&self, project: Uuid, name: &str) -> Result<Brief, MemoryError> {
        let beliefs = self.beliefs(&[project], &[], When::Now).await?;
        let mut sections = Vec::new();
        for (kind, title) in SECTIONS {
            let lines: Vec<BriefLine> = beliefs.iter().filter(|b| b.kind == *kind).map(line).collect();
            if !lines.is_empty() {
                sections.push(BriefSection {
                    title: (*title).into(),
                    lines,
                });
            }
        }
        let other: Vec<BriefLine> = beliefs
            .iter()
            .filter(|b| !SECTIONS.iter().any(|(k, _)| *k == b.kind))
            .map(line)
            .collect();
        if !other.is_empty() {
            sections.push(BriefSection {
                title: "Other".into(),
                lines: other,
            });
        }
        let proposed = self
            .undecided(&[project], &[])
            .await?
            .into_iter()
            .map(|(_, predicate, value, source)| BriefLine {
                text: format!(
                    "{} {value} was suggested by the {}, not decided",
                    predicate.replace('_', " "),
                    source.role
                ),
                cites: vec![source.evidence_id],
            })
            .collect();
        let mut ids: Vec<&str> = beliefs.iter().map(|b| b.id.as_str()).collect();
        ids.sort();
        let version = sha256(ids.join(",").as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Brief {
            project: name.into(),
            version,
            sections,
            proposed,
        })
    }

    /// Beliefs about a project that were opened or closed in system time since `since`.
    pub async fn changes_since(&self, project: Uuid, since: DateTime<Utc>) -> Result<Vec<BeliefItem>, MemoryError> {
        let changed: Vec<Uuid> = {
            let mut tx = self.read().await?;
            let ids = sqlx::query_scalar(
                "select belief_id from belief where tenant_id = $1 and subject_id = $2 and upper_inf(believed)
                   and lower(believed) > $3",
            )
            .bind(self.tenant_id)
            .bind(project)
            .bind(since)
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            ids
        };
        self.beliefs_by_id(&changed).await
    }
}

fn line(b: &BeliefItem) -> BriefLine {
    let scope = if b.scope.is_empty() {
        String::new()
    } else {
        format!(
            " ({})",
            b.scope
                .iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let standing = if b.standing == "disputed" { " — disputed" } else { "" };
    BriefLine {
        text: format!("{}{scope}{standing}", b.text),
        cites: vec![b.id.clone()],
    }
}

impl Brief {
    /// The brief as an `AGENTS.md`: a generated-file header, sections, and belief ids in comments.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "<!-- Generated by Orbit from its memory of {}; brief version {}. Edits here are not read back yet: \
             correct a memory through Orbit instead. -->\n\n# {}\n",
            self.project, self.version, self.project
        );
        for s in &self.sections {
            out += &format!("\n## {}\n\n", s.title);
            for l in &s.lines {
                out += &format!("- {} <!-- {} -->\n", l.text, l.cites.join(" "));
            }
        }
        if !self.proposed.is_empty() {
            out += "\n## Proposed, not decided\n\n";
            for l in &self.proposed {
                out += &format!("- {} <!-- {} -->\n", l.text, l.cites.join(" "));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_are_normalised() {
        let h = ProjectHints {
            git_remote: Some("https://github.com/Owner/Orbit.git/".into()),
            folder: Some(" ".into()),
            ..Default::default()
        };
        assert_eq!(
            h.fingerprints(),
            vec![("git_remote", "https://github.com/owner/orbit".to_string())]
        );
    }
}
