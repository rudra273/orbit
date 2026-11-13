//! Helpers for checking Orbit's invariants ([15 §3](../../../docs/validation/15-evaluation.md)).
//! The checks themselves are the tests in `tests/`, run with the database tests.

use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// Every table derived from evidence, as three text columns that define its content, in a total
/// order. Generated ids (such as `literal_id`) are left out: a rebuild may number rows
/// differently but must produce the same content.
const DERIVED: &[(&str, &str)] = &[
    (
        "evidence_search",
        "select evidence_id::text, tsv::text, '' from evidence_search order by 1",
    ),
    (
        "literal",
        "select kind, encode(exact_sha256, 'hex'), norm from literal order by 1, 2",
    ),
    (
        "literal_occurrence",
        "select o.evidence_id::text, l.kind || ':' || encode(l.exact_sha256, 'hex'),
                o.byte_start::text || '-' || o.byte_end::text || ':' || o.role
         from literal_occurrence o join literal l using (tenant_id, literal_id) order by 1, 2, 3",
    ),
    (
        "evidence_embedding",
        "select space_id || ':' || evidence_id::text || ':' || chunk::text, byte_start::text || '-' || byte_end::text,
                v::text || bits::text
         from evidence_embedding order by 1",
    ),
];

/// Tables holding derived state or progress through the change feed; the ledger is not among them.
const DERIVED_TABLES: &[&str] = &[
    "evidence_embedding",
    "embedding_space",
    "evidence_search",
    "literal_occurrence",
    "literal",
    "feed_cursor",
];

/// A hash of all state derived from the ledger for one brain, and the row count per table.
pub async fn derived_state(pool: &PgPool, tenant: Uuid) -> Result<(String, Vec<(&'static str, usize)>), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await?;
    let mut h = Sha256::new();
    let mut counts = Vec::new();
    for (table, query) in DERIVED {
        let rows: Vec<(String, String, String)> = sqlx::query_as(query).fetch_all(&mut *tx).await?;
        h.update(table.as_bytes());
        for (a, b, c) in &rows {
            for part in [a, b, c] {
                h.update((part.len() as u64).to_be_bytes());
                h.update(part.as_bytes());
            }
        }
        counts.push((*table, rows.len()));
    }
    tx.commit().await?;
    Ok((format!("{:x}", h.finalize()), counts))
}

/// Deletes every derived row and every change-feed cursor for one brain, leaving the ledger.
pub async fn drop_derived(pool: &PgPool, tenant: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await?;
    for table in DERIVED_TABLES {
        sqlx::query(&format!("delete from {table}")).execute(&mut *tx).await?;
    }
    tx.commit().await
}

/// One believed version, described only by content (names, values, times), so two brains can be compared.
pub type BeliefRow = (
    String,
    String,
    String,
    String,
    String,
    bool,
    String,
    String,
    String,
    String,
    String,
);

/// Every version believed now in one brain, sorted, without generated ids.
pub async fn belief_state(pool: &PgPool, tenant: Uuid) -> Result<Vec<BeliefRow>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("select set_config('orbit.tenant_id', $1, true)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await?;
    let rows = sqlx::query_as(
        "select s.canonical_name, s.type, b.predicate, b.scope_key, coalesce(o.canonical_name, l.exact, ''),
                b.negated, b.lifecycle::text, b.standing::text, b.basis::text, lower(b.valid)::text,
                coalesce(upper(b.valid)::text, '')
         from belief b
         join entity s on s.tenant_id = b.tenant_id and s.entity_id = b.subject_id
         left join entity o on o.tenant_id = b.tenant_id and o.entity_id = b.object_entity_id
         left join literal l on l.tenant_id = b.tenant_id and l.literal_id = b.object_literal_id
         where upper_inf(b.believed)
         order by 1, 2, 3, 4, 10, 5",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}
