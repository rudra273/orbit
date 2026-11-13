//! What a request authenticated as.

use crate::{grant::Grant, scope::Scope};
use orbit_core::Access;

/// The owner (with the owner key), or a client under its grant.
#[derive(Clone, Debug)]
pub enum Principal {
    Owner,
    Client { grant: Grant, client_name: String },
}

impl Principal {
    /// The data this principal may read.
    pub fn access(&self) -> Access {
        match self {
            Principal::Owner => Access::Owner,
            Principal::Client { grant, .. } => grant.access(),
        }
    }

    /// Whether it may use tools that need `scope`. The owner may use all of them.
    pub fn allows(&self, scope: Scope) -> bool {
        match self {
            Principal::Owner => true,
            Principal::Client { grant, .. } => grant.scopes.contains(scope),
        }
    }

    /// The name to record writes under: the client's registered name, not one it claims.
    pub fn client_label(&self) -> Option<&str> {
        match self {
            Principal::Owner => None,
            Principal::Client { client_name, .. } => Some(client_name),
        }
    }

    pub fn is_owner(&self) -> bool {
        matches!(self, Principal::Owner)
    }
}
