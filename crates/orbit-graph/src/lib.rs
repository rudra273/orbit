//! The per-brain graph and Typed Spreading Activation
//! ([08 §5](../../../docs/architecture/08-retrieval.md), [05 §8](../../../docs/architecture/05-memory-model.md)).
//!
//! - [`graph`]: nodes and typed edges in memory.
//! - [`load`]: the projection from PostgreSQL, rebuilt when the brain changes.
//! - [`spread`]: the walk from seeds, weighted by the question's intent.
//!
//! PostgreSQL stays the system of record; the graph is a derived index that can always be rebuilt.

pub mod graph;
pub mod load;
pub mod spread;

pub use graph::{EdgeKind, Graph, NodeKind};
pub use load::GraphCache;
pub use spread::{Intent, intent_in, spread};
