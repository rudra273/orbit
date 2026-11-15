//! What a connected AI sends when it proposes claims, and what Orbit answers.
//!
//! A proposal carries structure and quotes only. Orbit writes the statement itself from the
//! predicate's phrase, so a model never types a value Orbit will later repeat (INV-3).

use crate::entity::EntityRef;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    User,
    Assistant,
    /// A file or tool output (turns whose speaker is `tool`): what an artefact says, not a
    /// person. Only `assert` fits it. A file imported from the user's own repository makes the
    /// belief `observed`; tool output inside an agent session only `reported`.
    Tool,
}

/// The speech act: what the speaker did with the claim. Only a user's `decide`, `prefer`,
/// `assert`, `correct` or `ratify` can make something the owner's position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Assert,
    Prefer,
    Decide,
    Plan,
    Correct,
    Reject,
    Ratify,
    Report,
    /// The speaker only suggested it ("you could use X"); never a decision on its own.
    Propose,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Object {
    /// A named thing: the technology, person, service or project.
    Entity(EntityRef),
    /// A value exactly as written in a quote: a number, a command, a version line. It must
    /// appear byte for byte inside one of the content quotes.
    Value(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub struct QuoteRef {
    /// The turn the words come from, as given in the task (`ev_…`).
    pub evidence_id: String,
    /// The speaker's exact words, copied from that turn. Keep it short: the sentence that says it.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
pub struct ClaimProposal {
    pub speaker: Speaker,
    pub act: Act,
    pub subject: EntityRef,
    /// A predicate from the catalogue in the task, or a new lower_snake_case name.
    pub predicate: String,
    pub object: Object,
    /// True for "not X" ("we are not using Redis").
    #[serde(default)]
    pub negated: bool,
    /// Where it applies, such as {"environment": "production"} or {"area": "systems programming"}.
    /// Leave empty when it applies everywhere.
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    /// The speaker's own words that say it. At least one, from the speaker's turns.
    pub quotes: Vec<QuoteRef>,
    /// Words from another speaker that this claim refers to, such as the suggestion a user agrees to.
    #[serde(default)]
    pub referenced: Vec<QuoteRef>,
}

/// What happened to one proposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct ClaimOutcome {
    pub index: usize,
    /// accepted | rejected
    pub status: String,
    /// For an accepted claim, its id (`cl_…`).
    pub claim_id: Option<String>,
    /// For a rejected one, why, in a form the model can act on.
    pub reason: Option<String>,
    /// explicit | implicit, for accepted claims.
    pub explicitness: Option<String>,
}
