//! Grants: what the owner allowed one client to see and do.
//!
//! A grant has two halves. Its [`Scopes`] gate which tools the client may call. Its
//! [`Mask`](orbit_core::Mask) — projects, whether general memory is included, a sensitivity
//! ceiling — gates which rows those tools can read; the database enforces it (migration 0012).
//! Every grant expires, and the owner can revoke it at any time; both take effect on the next
//! request, because every request looks its token up.

use crate::scope::{Scope, Scopes};
use chrono::{DateTime, Duration, Utc};
use orbit_core::{Access, Mask, Sensitivity};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How long a grant lasts unless the owner chooses otherwise.
pub const DEFAULT_GRANT_DAYS: i64 = 90;

/// One-click starting points for the consent screen ([10 §6]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// The chosen projects, coding preferences and other general memory up to `work`; reads and
    /// writes.
    CodingAgent,
    /// Reads only, up to `work`.
    ReadOnly,
    /// Everything, including `sensitive`.
    Full,
}

impl Profile {
    pub const ALL: [Profile; 3] = [Profile::CodingAgent, Profile::ReadOnly, Profile::Full];

    pub fn as_str(self) -> &'static str {
        match self {
            Profile::CodingAgent => "coding_agent",
            Profile::ReadOnly => "read_only",
            Profile::Full => "full",
        }
    }

    pub fn parse(s: &str) -> Option<Profile> {
        Profile::ALL.into_iter().find(|p| p.as_str() == s)
    }

    pub fn title(self) -> &'static str {
        match self {
            Profile::CodingAgent => "Coding agent",
            Profile::ReadOnly => "Read-only",
            Profile::Full => "Full",
        }
    }

    pub fn scopes(self) -> Scopes {
        match self {
            Profile::CodingAgent | Profile::Full => {
                Scopes::new(Scope::ALL.into_iter().filter(|s| *s != Scope::Activity))
            }
            Profile::ReadOnly => Scopes::new([Scope::Context, Scope::Recall, Scope::Exact, Scope::Projects]),
        }
    }

    pub fn default_ceiling(self) -> Sensitivity {
        match self {
            Profile::CodingAgent | Profile::ReadOnly => Sensitivity::Work,
            Profile::Full => Sensitivity::Sensitive,
        }
    }

    /// The owner's choices with this profile's defaults: all projects for `Full`, none chosen
    /// otherwise.
    pub fn spec(self) -> GrantSpec {
        GrantSpec {
            profile: self,
            scopes: self.scopes(),
            projects: match self {
                Profile::Full => None,
                _ => Some(Vec::new()),
            },
            include_general: true,
            ceiling: self.default_ceiling(),
            expires_at: Utc::now() + Duration::days(DEFAULT_GRANT_DAYS),
        }
    }
}

/// What the owner chooses for a new grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSpec {
    pub profile: Profile,
    pub scopes: Scopes,
    /// Project entity ids; `None` means every project, now and later.
    pub projects: Option<Vec<Uuid>>,
    pub include_general: bool,
    pub ceiling: Sensitivity,
    pub expires_at: DateTime<Utc>,
}

/// A stored grant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Grant {
    pub grant_id: Uuid,
    pub requested_scopes: Option<Scopes>,
    pub client_id: String,
    pub profile: Profile,
    pub scopes: Scopes,
    pub projects: Option<Vec<Uuid>>,
    pub include_general: bool,
    pub ceiling: Sensitivity,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl Grant {
    /// The id clients and the owner see: `gr_…`.
    pub fn public_id(&self) -> String {
        format!("gr_{}", self.grant_id.simple())
    }

    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at > now
    }

    /// The data half, for the database's policies.
    pub fn mask(&self) -> Mask {
        Mask {
            grant_id: self.grant_id,
            projects: self.projects.clone(),
            include_general: self.include_general,
            ceiling: self.ceiling,
        }
    }

    pub fn access(&self) -> Access {
        Access::Grant(self.mask())
    }
}

/// Parses `gr_…` (or a bare uuid).
pub fn parse_grant_id(s: &str) -> Option<Uuid> {
    Uuid::parse_str(s.strip_prefix("gr_").unwrap_or(s)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_have_the_documented_defaults() {
        assert!(!Profile::ReadOnly.scopes().contains(Scope::Write));
        assert!(Profile::CodingAgent.scopes().contains(Scope::Learn));
        assert_eq!(Profile::Full.spec().projects, None);
        assert_eq!(Profile::CodingAgent.spec().ceiling, Sensitivity::Work);
        assert_eq!(Profile::parse("read_only"), Some(Profile::ReadOnly));
    }

    #[test]
    fn grant_ids_round_trip() {
        let id = Uuid::now_v7();
        assert_eq!(parse_grant_id(&format!("gr_{}", id.simple())), Some(id));
    }
}
