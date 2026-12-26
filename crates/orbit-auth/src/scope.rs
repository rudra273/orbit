//! OAuth scopes. They decide which tools a client may call; what those tools can see is the
//! grant's [`Mask`](orbit_core::Mask).

use serde::{Deserialize, Serialize};
use std::fmt;

/// One scope. The MCP tools each need one (see `orbit-server` `mcp`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Scope {
    /// `orbit_context`.
    #[serde(rename = "orbit:context")]
    Context,
    /// `orbit_recall`, `orbit_timeline`.
    #[serde(rename = "orbit:recall")]
    Recall,
    /// `orbit_exact`.
    #[serde(rename = "orbit:exact")]
    Exact,
    /// `orbit_project`: resolve and brief (binding also needs `orbit:write`).
    #[serde(rename = "orbit:projects")]
    Projects,
    /// `orbit_remember`, `orbit_checkpoint`, `orbit_intend`, `orbit_intention_close`.
    #[serde(rename = "orbit:write")]
    Write,
    /// `orbit_correct`.
    #[serde(rename = "orbit:correct")]
    Correct,
    /// Extraction and consolidation tasks, drawn only from what the grant can see.
    #[serde(rename = "orbit:learn")]
    Learn,
    #[serde(rename = "orbit:activity")]
    Activity,
}

impl Scope {
    pub const ALL: [Scope; 8] = [
        Scope::Context,
        Scope::Recall,
        Scope::Exact,
        Scope::Projects,
        Scope::Write,
        Scope::Correct,
        Scope::Learn,
        Scope::Activity,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Context => "orbit:context",
            Scope::Recall => "orbit:recall",
            Scope::Exact => "orbit:exact",
            Scope::Projects => "orbit:projects",
            Scope::Write => "orbit:write",
            Scope::Correct => "orbit:correct",
            Scope::Learn => "orbit:learn",
            Scope::Activity => "orbit:activity",
        }
    }

    pub fn parse(s: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|x| x.as_str() == s)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A set of scopes, kept sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scopes(Vec<Scope>);

impl Scopes {
    pub fn new(scopes: impl IntoIterator<Item = Scope>) -> Self {
        let mut v: Vec<Scope> = scopes.into_iter().collect();
        v.sort();
        v.dedup();
        Scopes(v)
    }

    pub fn all() -> Self {
        Scopes::new(Scope::ALL)
    }

    /// A space-separated `scope` parameter; unknown scopes are ignored.
    pub fn parse(s: &str) -> Self {
        Scopes::new(s.split_whitespace().filter_map(Scope::parse))
    }

    pub fn contains(&self, scope: Scope) -> bool {
        self.0.contains(&scope)
    }

    pub fn intersect(&self, other: &Scopes) -> Scopes {
        Scopes::new(self.0.iter().copied().filter(|s| other.contains(*s)))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = Scope> + '_ {
        self.0.iter().copied()
    }

    /// The scope strings, for the database and responses.
    pub fn to_strings(&self) -> Vec<String> {
        self.0.iter().map(|s| s.as_str().to_string()).collect()
    }
}

impl fmt::Display for Scopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_scopes_only() {
        let s = Scopes::parse("orbit:recall offline_access orbit:context orbit:recall");
        assert_eq!(s.to_string(), "orbit:context orbit:recall");
        assert!(Scopes::all().contains(Scope::Learn));
        assert_eq!(
            Scopes::all().intersect(&Scopes::parse("orbit:exact")).to_string(),
            "orbit:exact"
        );
    }
}
