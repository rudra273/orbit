//! Entities: the people, projects, services and technologies beliefs are about.
//!
//! Resolution is by exact alias within a type, after normalising case and spacing. Nothing is
//! merged destructively: two spellings of one thing stay two entities until a `same_as` link
//! says otherwise ([05 §8](../../../docs/architecture/05-memory-model.md)). The owner is one entity
//! of type `self`, whatever name a client gives it.

use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub const SELF_TYPE: &str = "self";
const SELF_NAME: &str = "the owner";

/// A named thing, as a client refers to it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub struct EntityRef {
    /// As written in the conversation: "Heron", "PostgreSQL 18", "Asha".
    pub name: String,
    /// project | person | service | technology | organisation | place | self (the owner).
    #[serde(rename = "type")]
    pub kind: String,
}

/// Lower case, single spaces, trimmed: the lookup key for a name.
pub fn norm(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A valid entity type: lower case letters, at most 24.
pub fn valid_type(kind: &str) -> bool {
    (1..=24).contains(&kind.len()) && kind.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// Finds the entity a reference names, creating it if there is none.
pub async fn resolve(tx: &mut Transaction<'_, Postgres>, tenant: Uuid, r: &EntityRef) -> Result<Uuid, sqlx::Error> {
    let (kind, name) = if r.kind == SELF_TYPE {
        (SELF_TYPE, SELF_NAME)
    } else {
        (r.kind.as_str(), r.name.trim())
    };
    let key = norm(name);
    let found: Option<Uuid> = sqlx::query_scalar(
        "select e.entity_id from entity_alias a join entity e using (tenant_id, entity_id)
         where a.tenant_id = $1 and a.norm = $2 and e.type = $3 order by e.created_at limit 1",
    )
    .bind(tenant)
    .bind(&key)
    .bind(kind)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = found {
        return Ok(id);
    }
    let id = Uuid::now_v7();
    sqlx::query(
        "insert into entity (tenant_id, entity_id, type, canonical_name, cluster_id) values ($1, $2, $3, $4, $2)",
    )
    .bind(tenant)
    .bind(id)
    .bind(kind)
    .bind(name)
    .execute(&mut **tx)
    .await?;
    sqlx::query("insert into entity_alias (tenant_id, entity_id, alias, norm) values ($1, $2, $3, $4)")
        .bind(tenant)
        .bind(id)
        .bind(name)
        .bind(&key)
        .execute(&mut **tx)
        .await?;
    Ok(id)
}

/// A known entity named in a piece of text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub entity_id: Uuid,
    pub name: String,
    pub kind: String,
}

/// Entities whose alias appears in `text` as whole words, longest first. The owner is named
/// by first-person words ("I", "my") rather than by an alias.
pub async fn mentioned(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    text: &str,
) -> Result<Vec<Mention>, sqlx::Error> {
    let haystack = format!(" {} ", words(text));
    let aliases: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "select e.entity_id, a.norm, e.canonical_name, e.type from entity_alias a join entity e using (tenant_id, entity_id)
         where a.tenant_id = $1 order by length(a.norm) desc",
    )
    .bind(tenant)
    .fetch_all(&mut **tx)
    .await?;
    let first_person = [" i ", " my ", " me ", " i'd ", " i'm ", " mine "]
        .iter()
        .any(|w| haystack.contains(w));
    let mut out: Vec<Mention> = Vec::new();
    for (id, alias, name, kind) in aliases {
        let hit = if kind == SELF_TYPE {
            first_person
        } else {
            haystack.contains(&format!(" {} ", words(&alias)))
        };
        if hit && !out.iter().any(|m| m.entity_id == id) {
            out.push(Mention {
                entity_id: id,
                name,
                kind,
            });
        }
    }
    Ok(out)
}

/// Lower case words separated by single spaces; punctuation other than apostrophes and dots
/// inside a word becomes a space, so "Heron's" still names Heron.
pub(crate) fn words(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == '\'' {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| c == '.' || c == '\'' || c == '-'))
        .map(|w| w.strip_suffix("'s").unwrap_or(w))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_as_whole_words() {
        assert_eq!(
            words("Where does Heron's API keep data?"),
            "where does heron api keep data"
        );
        assert_eq!(words("PostgreSQL 18, then MySQL 8.4."), "postgresql 18 then mysql 8.4");
        assert_eq!(norm("  Asha   Rao "), "asha rao");
        assert!(valid_type("technology") && !valid_type("Tech Stack"));
    }
}
