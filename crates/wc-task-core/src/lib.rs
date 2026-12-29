//! Task-dispatch state machine pilot.
//!
//! The transition table mirrors `contracts/transitions.json` v1 exactly.
//! `transition(kind, from, action)` returns the next state, or `None` when
//! the (kind, from, action) triple is not a legal row.

/// Task kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Work,
    Review,
    Pack,
}

/// Task state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Queued,
    Claimed,
    Reviewing,
    Approved,
    NeedsDecision,
    Done,
    Cancelled,
}

impl State {
    /// Canonical wire name, matching `states[].id` in `transitions.json`.
    pub fn as_str(&self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Claimed => "claimed",
            State::Reviewing => "reviewing",
            State::Approved => "approved",
            State::NeedsDecision => "needs_decision",
            State::Done => "done",
            State::Cancelled => "cancelled",
        }
    }

    /// Parse a canonical wire name, returning an explicit error that
    /// carries the offending input. Matching is exact: case, surrounding
    /// whitespace, NUL and non-ASCII bytes are all rejected, never trimmed
    /// or normalised.
    pub fn parse(s: &str) -> Result<State, StateParseError> {
        State::from_str(s).ok_or_else(|| StateParseError {
            input: s.to_owned(),
        })
    }

    /// Parse a canonical wire name. Unknown names return `None`.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<State> {
        match s {
            "queued" => Some(State::Queued),
            "claimed" => Some(State::Claimed),
            "reviewing" => Some(State::Reviewing),
            "approved" => Some(State::Approved),
            "needs_decision" => Some(State::NeedsDecision),
            "done" => Some(State::Done),
            "cancelled" => Some(State::Cancelled),
            _ => None,
        }
    }
}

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

impl std::str::FromStr for State {
    type Err = StateParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        State::parse(s)
    }
}

/// Terminal states are pinned by `terminal_states` in `transitions.json`.
pub fn is_terminal(state: State) -> bool {
    matches!(state, State::Approved | State::Done | State::Cancelled)
}

/// Resolve one transition row.
///
/// * `from == None` means creation (the `start_task` row).
/// * `kind` = `any` rows in the table apply to every kind.
/// * `"same"` target returns the source state.
/// * Unknown action / wrong kind / wrong source / illegal creation return `None`.
pub fn transition(kind: Kind, from: Option<State>, action: &str) -> Option<State> {
    match action {
        // created
        "start_task" => match (kind, from) {
            (Kind::Work, None) => Some(State::Queued),
            _ => None,
        },

        // claim_task (kind: any)
        "claim_task" => match from {
            Some(State::Queued) => Some(State::Claimed),
            _ => None,
        },
        // claim_task (re-claim by holder) (kind: any)
        "claim_task (re-claim by holder)" => match from {
            Some(State::Claimed) => Some(State::Claimed),
            _ => None,
        },
        // report_progress (kind: any)
        "report_progress" => match from {
            Some(State::Claimed) => Some(State::Claimed),
            _ => None,
        },
        // heartbeat (kind: any)
        "heartbeat" => match from {
            Some(State::Claimed) => Some(State::Claimed),
            _ => None,
        },

        // release_task, split by kind
        "release_task" => match (kind, from) {
            (Kind::Work, Some(State::Claimed)) => Some(State::NeedsDecision),
            (Kind::Pack, Some(State::Claimed)) => Some(State::Queued),
            (Kind::Review, Some(State::Claimed)) => Some(State::Cancelled),
            _ => None,
        },

        // submit_result, work variants
        "submit_result (work, pack agent exists and branch given)" => match (kind, from) {
            (Kind::Work, Some(State::Claimed)) => Some(State::Reviewing),
            _ => None,
        },
        "submit_result (work, reviewer set)" => match (kind, from) {
            (Kind::Work, Some(State::Claimed)) => Some(State::Reviewing),
            _ => None,
        },
        "submit_result (work, no reviewer)" => match (kind, from) {
            (Kind::Work, Some(State::Claimed)) => Some(State::NeedsDecision),
            _ => None,
        },

        // attach_delivery_diff (final page), pack
        "attach_delivery_diff (final page)" => match (kind, from) {
            (Kind::Pack, Some(State::Claimed)) => Some(State::Done),
            _ => None,
        },

        // submit_result verdicts, review
        "submit_result verdict=approve" => match (kind, from) {
            (Kind::Review, Some(State::Claimed)) => Some(State::Done),
            _ => None,
        },
        "submit_result verdict=changes_requested (round < max_rounds)" => match (kind, from) {
            (Kind::Review, Some(State::Claimed)) => Some(State::Done),
            _ => None,
        },
        "submit_result verdict=changes_requested (round == max_rounds)" => match (kind, from) {
            (Kind::Review, Some(State::Claimed)) => Some(State::Done),
            _ => None,
        },

        // decide_task
        "decide_task done" => match (kind, from) {
            (Kind::Work, Some(State::NeedsDecision)) => Some(State::Done),
            _ => None,
        },
        "decide_task cancel" => match (kind, from) {
            (Kind::Work, Some(State::NeedsDecision)) => Some(State::Cancelled),
            _ => None,
        },

        // update_task
        "update_task (content)" => match (kind, from) {
            (Kind::Work, Some(State::Queued)) | (Kind::Work, Some(State::Claimed)) => from,
            _ => None,
        },
        "update_task (reassign)" => match (kind, from) {
            (Kind::Work, Some(State::Queued)) | (Kind::Work, Some(State::Claimed)) => {
                Some(State::Queued)
            }
            _ => None,
        },

        // withdraw_task
        "withdraw_task" => match (kind, from) {
            (Kind::Work, Some(State::Queued))
            | (Kind::Work, Some(State::Claimed))
            | (Kind::Work, Some(State::Reviewing)) => Some(State::Cancelled),
            _ => None,
        },

        // reopen_task
        "reopen_task" => match (kind, from) {
            (Kind::Work, Some(State::Approved))
            | (Kind::Work, Some(State::Done))
            | (Kind::Work, Some(State::Cancelled)) => Some(State::Queued),
            _ => None,
        },

        // ui_delete_task (soft delete), "same"
        "ui_delete_task (soft delete)" => match (kind, from) {
            (Kind::Work, Some(State::Approved))
            | (Kind::Work, Some(State::Done))
            | (Kind::Work, Some(State::Cancelled)) => from,
            _ => None,
        },

        // system: lease sweep (kind: any)
        "system: lease sweep" => match from {
            Some(State::Claimed) => Some(State::Queued),
            _ => None,
        },

        // system: pack timeout (30 min unclaimed)
        "system: pack timeout (30 min unclaimed)" => match (kind, from) {
            (Kind::Pack, Some(State::Queued)) => Some(State::Cancelled),
            _ => None,
        },

        _ => None,
    }
}

/// A task value with an encapsulated kind and state.
///
/// Use [`Task::queued`] to materialize a queued task and
/// [`Task::try_transition`] to apply a contract action. The fields are private
/// so callers cannot bypass transition validation by mutating task state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    kind: Kind,
    state: State,
}

impl Task {
    /// Construct a task in the queued state.
    ///
    /// This constructor materializes an already-created task. For validating
    /// task creation itself, use `transition(kind, None, "start_task")`.
    pub const fn queued(kind: Kind) -> Self {
        Self {
            kind,
            state: State::Queued,
        }
    }

    /// Return this task's kind without allowing it to be changed.
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Return this task's current state without allowing it to be changed.
    pub const fn state(&self) -> State {
        self.state
    }

    /// Apply a contract action if it is legal for this task's kind and state.
    ///
    /// On an illegal transition, the task is left unchanged and an error
    /// describing the rejected transition is returned.
    pub fn try_transition(&mut self, action: &str) -> Result<State, TransitionError> {
        match transition(self.kind, Some(self.state), action) {
            Some(next) => {
                self.state = next;
                Ok(next)
            }
            None => Err(TransitionError {
                kind: self.kind,
                from: self.state,
                action: action.to_owned(),
            }),
        }
    }
}

/// Details of a rejected task state transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionError {
    kind: Kind,
    from: State,
    action: String,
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

#[cfg(test)]
mod task_value_tests {
    use super::{Kind, State, Task};

    #[test]
    fn task_exposes_read_only_values_and_applies_valid_transitions() {
        let mut task = Task::queued(Kind::Work);
        assert_eq!(task.kind(), Kind::Work);
        assert_eq!(task.state(), State::Queued);

        assert_eq!(task.try_transition("claim_task"), Ok(State::Claimed));
        assert_eq!(task.state(), State::Claimed);
        assert_eq!(
            task.try_transition("submit_result (work, no reviewer)"),
            Ok(State::NeedsDecision)
        );
        assert_eq!(task.try_transition("decide_task done"), Ok(State::Done));
    }

    #[test]
    fn illegal_transition_returns_details_and_preserves_state() {
        let mut task = Task::queued(Kind::Pack);
        let error = task
            .try_transition("submit_result (work, no reviewer)")
            .unwrap_err();
        assert_eq!(error.kind(), Kind::Pack);
        assert_eq!(error.from(), State::Queued);
        assert_eq!(error.action(), "submit_result (work, no reviewer)");
        assert!(error.to_string().contains("illegal task transition"));
        assert_eq!(task.state(), State::Queued);
    }

    #[test]
    fn terminal_state_rejects_further_mutation() {
        let mut task = Task::queued(Kind::Pack);
        task.try_transition("claim_task").unwrap();
        task.try_transition("attach_delivery_diff (final page)")
            .unwrap();
        assert_eq!(task.state(), State::Done);
        assert!(task.try_transition("claim_task").is_err());
        assert_eq!(task.state(), State::Done);
    }
}
