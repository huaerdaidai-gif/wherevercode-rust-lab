//! Error types (moved verbatim from `lib.rs`).

use crate::{Kind, State};

/// Error returned by [`State::parse`] for a non-canonical state name.
/// Carries the original input verbatim for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateParseError {
    pub input: String,
}

impl std::fmt::Display for StateParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown task state: {:?}", self.input)
    }
}

impl std::error::Error for StateParseError {}

/// Details of a rejected task state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionError {
    pub(crate) kind: Kind,
    pub(crate) from: State,
    pub(crate) action: String,
}

impl TransitionError {
    /// Kind of task on which the transition was attempted.
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// State from which the transition was attempted.
    pub const fn from(&self) -> State {
        self.from
    }

    /// Contract action that was rejected.
    pub fn action(&self) -> &str {
        &self.action
    }
}

impl std::fmt::Display for TransitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "illegal task transition: kind={:?}, from={:?}, action={:?}",
            self.kind, self.from, self.action
        )
    }
}

impl std::error::Error for TransitionError {}
