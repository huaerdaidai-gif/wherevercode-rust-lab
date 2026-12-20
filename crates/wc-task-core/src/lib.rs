//! Task-dispatch state machine.
//!
//! The authoritative table is `contracts/transitions.json`. This module
//! re-declares that table (states, transition rows) as a compile-time
//! Rust table so the crate needs no dependencies and no filesystem access.
//! Illegal transitions are rejected: `transition` only answers for rows
//! that match on action, kind and source state.

/// Dispatch kind of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Work,
    Review,
    Pack,
}

/// Lifecycle state of a task.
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
    /// JSON id of the state (as used by `contracts/transitions.json`).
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

    /// Parse a state id.
    // The name is mandated by the task API; it intentionally shadows
    // `std::str::FromStr::from_str`.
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

/// Terminal states: `approved`, `done`, `cancelled`.
pub fn is_terminal(state: State) -> bool {
    matches!(state, State::Approved | State::Done | State::Cancelled)
}

/// Which source states a row accepts.
#[derive(Clone, Copy)]
enum FromSpec {
    /// `from: null` -> task creation; only legal with `from == None`.
    Creation,
    /// `from: "a|b"` -> legal from each listed state.
    States(&'static [State]),
}

/// Kind filter of a row.
#[derive(Clone, Copy)]
enum KindSpec {
    /// `kind: "any"` -> applies to every kind.
    Any,
    /// otherwise only the listed kind applies.
    Only(Kind),
}

impl KindSpec {
    fn accepts(&self, kind: Kind) -> bool {
        match *self {
            KindSpec::Any => true,
            KindSpec::Only(k) => k == kind,
        }
    }
}

/// Destination of a row.
#[derive(Clone, Copy)]
enum ToSpec {
    /// `to: "same"` -> the resulting state is the source state.
    Same,
    /// otherwise the resulting state is the listed one.
    Target(State),
}

struct Row {
    action: &'static str,
    from: FromSpec,
    kind: KindSpec,
    to: ToSpec,
}

fn from_allows(from: FromSpec, from_state: Option<State>) -> bool {
    match from {
        FromSpec::Creation => from_state.is_none(),
        FromSpec::States(states) => match from_state {
            Some(s) => states.contains(&s),
            None => false,
        },
    }
}

fn find_row(action: &str, kind: Kind, from_state: Option<State>) -> Option<&'static Row> {
    ROWS.iter()
        .find(|r| r.action == action && r.kind.accepts(kind) && from_allows(r.from, from_state))
}

/// Look up the transition row matching `action`, `kind` and `from`.
/// Returns the resulting state, or `None` when no row matches.
pub fn transition(kind: Kind, from: Option<State>, action: &str) -> Option<State> {
    let row = find_row(action, kind, from)?;
    match row.to {
        ToSpec::Same => from,
        ToSpec::Target(to) => Some(to),
    }
}

static ROWS: &[Row] = &[
    // start_task — creation, kind work -> queued
    Row {
        action: "start_task",
        from: FromSpec::Creation,
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Queued),
    },
    // claim_task — queued -> claimed (any kind)
    Row {
        action: "claim_task",
        from: FromSpec::States(&[State::Queued]),
        kind: KindSpec::Any,
        to: ToSpec::Target(State::Claimed),
    },
    // claim_task (re-claim by holder) — claimed -> claimed (any kind)
    Row {
        action: "claim_task (re-claim by holder)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Any,
        to: ToSpec::Target(State::Claimed),
    },
    // report_progress — claimed -> claimed (any kind)
    Row {
        action: "report_progress",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Any,
        to: ToSpec::Target(State::Claimed),
    },
    // heartbeat — claimed -> claimed (any kind)
    Row {
        action: "heartbeat",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Any,
        to: ToSpec::Target(State::Claimed),
    },
    // release_task (work) — claimed -> needs_decision
    Row {
        action: "release_task",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::NeedsDecision),
    },
    // release_task (pack) — claimed -> queued
    Row {
        action: "release_task",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Pack),
        to: ToSpec::Target(State::Queued),
    },
    // release_task (review) — claimed -> cancelled
    Row {
        action: "release_task",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Review),
        to: ToSpec::Target(State::Cancelled),
    },
    // submit_result (work, pack agent exists and branch given) — claimed -> reviewing
    Row {
        action: "submit_result (work, pack agent exists and branch given)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Reviewing),
    },
    // submit_result (work, reviewer set) — claimed -> reviewing
    Row {
        action: "submit_result (work, reviewer set)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Reviewing),
    },
    // submit_result (work, no reviewer) — claimed -> needs_decision
    Row {
        action: "submit_result (work, no reviewer)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::NeedsDecision),
    },
    // attach_delivery_diff (final page) — pack claimed -> done
    Row {
        action: "attach_delivery_diff (final page)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Pack),
        to: ToSpec::Target(State::Done),
    },
    // submit_result verdict=approve — review claimed -> done
    Row {
        action: "submit_result verdict=approve",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Review),
        to: ToSpec::Target(State::Done),
    },
    // submit_result verdict=changes_requested (round < max_rounds) — review claimed -> done
    Row {
        action: "submit_result verdict=changes_requested (round < max_rounds)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Review),
        to: ToSpec::Target(State::Done),
    },
    // submit_result verdict=changes_requested (round == max_rounds) — review claimed -> done
    Row {
        action: "submit_result verdict=changes_requested (round == max_rounds)",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Only(Kind::Review),
        to: ToSpec::Target(State::Done),
    },
    // decide_task done — needs_decision -> done
    Row {
        action: "decide_task done",
        from: FromSpec::States(&[State::NeedsDecision]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Done),
    },
    // decide_task cancel — needs_decision -> cancelled
    Row {
        action: "decide_task cancel",
        from: FromSpec::States(&[State::NeedsDecision]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Cancelled),
    },
    // update_task (content) — queued|claimed -> same (state unchanged)
    Row {
        action: "update_task (content)",
        from: FromSpec::States(&[State::Queued, State::Claimed]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Same,
    },
    // update_task (reassign) — queued|claimed -> queued
    Row {
        action: "update_task (reassign)",
        from: FromSpec::States(&[State::Queued, State::Claimed]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Queued),
    },
    // withdraw_task — queued|claimed|reviewing -> cancelled
    Row {
        action: "withdraw_task",
        from: FromSpec::States(&[State::Queued, State::Claimed, State::Reviewing]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Cancelled),
    },
    // reopen_task — approved|done|cancelled -> queued
    Row {
        action: "reopen_task",
        from: FromSpec::States(&[State::Approved, State::Done, State::Cancelled]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Target(State::Queued),
    },
    // ui_delete_task (soft delete) — approved|done|cancelled -> same (not a state)
    Row {
        action: "ui_delete_task (soft delete)",
        from: FromSpec::States(&[State::Approved, State::Done, State::Cancelled]),
        kind: KindSpec::Only(Kind::Work),
        to: ToSpec::Same,
    },
    // system: lease sweep — claimed -> queued (any kind)
    Row {
        action: "system: lease sweep",
        from: FromSpec::States(&[State::Claimed]),
        kind: KindSpec::Any,
        to: ToSpec::Target(State::Queued),
    },
    // system: pack timeout (30 min unclaimed) — queued -> cancelled (pack only)
    Row {
        action: "system: pack timeout (30 min unclaimed)",
        from: FromSpec::States(&[State::Queued]),
        kind: KindSpec::Only(Kind::Pack),
        to: ToSpec::Target(State::Cancelled),
    },
];
