//! Conformance tests for the task-dispatch state machine.
//!
//! The expectations mirror `contracts/transitions.json`: every row is
//! listed below (as the (kind, from, action, expected) cases), and a
//! second pass walks every possible (kind, from, action) combination to
//! make sure nothing illegal is ever guessed.

use wc_task_core::{is_terminal, transition, Kind, State};

/// (kind, from, action, expected)
type Case = (Kind, Option<State>, &'static str, Option<State>);

fn all_states() -> Vec<State> {
    vec![
        State::Queued,
        State::Claimed,
        State::Reviewing,
        State::Approved,
        State::NeedsDecision,
        State::Done,
        State::Cancelled,
    ]
}

fn all_kinds() -> Vec<Kind> {
    vec![Kind::Work, Kind::Review, Kind::Pack]
}

/// Every action string of `contracts/transitions.json`.
fn all_actions() -> Vec<&'static str> {
    vec![
        "start_task",
        "claim_task",
        "claim_task (re-claim by holder)",
        "report_progress",
        "heartbeat",
        "release_task",
        "submit_result (work, pack agent exists and branch given)",
        "submit_result (work, reviewer set)",
        "submit_result (work, no reviewer)",
        "attach_delivery_diff (final page)",
        "submit_result verdict=approve",
        "submit_result verdict=changes_requested (round < max_rounds)",
        "submit_result verdict=changes_requested (round == max_rounds)",
        "decide_task done",
        "decide_task cancel",
        "update_task (content)",
        "update_task (reassign)",
        "withdraw_task",
        "reopen_task",
        "ui_delete_task (soft delete)",
        "system: lease sweep",
        "system: pack timeout (30 min unclaimed)",
    ]
}

/// Every transition row, expanded over the (kind, from) combinations the
/// table allows.
fn positive_cases() -> Vec<Case> {
    let mut cases = Vec::new();

    // start_task: from null, kind work -> queued
    cases.push((Kind::Work, None, "start_task", Some(State::Queued)));

    // claim_task: from queued, any kind -> claimed
    for kind in all_kinds() {
        cases.push((kind, Some(State::Queued), "claim_task", Some(State::Claimed)));
    }
    // claim_task (re-claim by holder): from claimed, any kind -> claimed
    for kind in all_kinds() {
        cases.push((
            kind,
            Some(State::Claimed),
            "claim_task (re-claim by holder)",
            Some(State::Claimed),
        ));
    }
    // report_progress: from claimed, any kind -> claimed
    for kind in all_kinds() {
        cases.push((kind, Some(State::Claimed), "report_progress", Some(State::Claimed)));
    }
    // heartbeat: from claimed, any kind -> claimed
    for kind in all_kinds() {
        cases.push((kind, Some(State::Claimed), "heartbeat", Some(State::Claimed)));
    }

    // release_task (work): from claimed -> needs_decision
    cases.push((
        Kind::Work,
        Some(State::Claimed),
        "release_task",
        Some(State::NeedsDecision),
    ));
    // release_task (pack): from claimed -> queued
    cases.push((Kind::Pack, Some(State::Claimed), "release_task", Some(State::Queued)));
    // release_task (review): from claimed -> cancelled
    cases.push((Kind::Review, Some(State::Claimed), "release_task", Some(State::Cancelled)));

    // submit_result (work, pack agent exists and branch given): from claimed -> reviewing
    cases.push((
        Kind::Work,
        Some(State::Claimed),
        "submit_result (work, pack agent exists and branch given)",
        Some(State::Reviewing),
    ));
    // submit_result (work, reviewer set): from claimed -> reviewing
    cases.push((
        Kind::Work,
        Some(State::Claimed),
        "submit_result (work, reviewer set)",
        Some(State::Reviewing),
    ));
    // submit_result (work, no reviewer): from claimed -> needs_decision
    cases.push((
        Kind::Work,
        Some(State::Claimed),
        "submit_result (work, no reviewer)",
        Some(State::NeedsDecision),
    ));

    // attach_delivery_diff (final page): pack from claimed -> done
    cases.push((
        Kind::Pack,
        Some(State::Claimed),
        "attach_delivery_diff (final page)",
        Some(State::Done),
    ));

    // submit_result verdict=approve: review from claimed -> done
    cases.push((
        Kind::Review,
        Some(State::Claimed),
        "submit_result verdict=approve",
        Some(State::Done),
    ));
    // submit_result verdict=changes_requested (round < max_rounds): review from claimed -> done
    cases.push((
        Kind::Review,
        Some(State::Claimed),
        "submit_result verdict=changes_requested (round < max_rounds)",
        Some(State::Done),
    ));
    // submit_result verdict=changes_requested (round == max_rounds): review from claimed -> done
    cases.push((
        Kind::Review,
        Some(State::Claimed),
        "submit_result verdict=changes_requested (round == max_rounds)",
        Some(State::Done),
    ));

    // decide_task done: work from needs_decision -> done
    cases.push((
        Kind::Work,
        Some(State::NeedsDecision),
        "decide_task done",
        Some(State::Done),
    ));
    // decide_task cancel: work from needs_decision -> cancelled
    cases.push((
        Kind::Work,
        Some(State::NeedsDecision),
        "decide_task cancel",
        Some(State::Cancelled),
    ));

    // update_task (content): work from queued|claimed -> same (state unchanged)
    cases.push((
        Kind::Work,
        Some(State::Queued),
        "update_task (content)",
        Some(State::Queued),
    ));
    cases.push((
        Kind::Work,
        Some(State::Claimed),
        "update_task (content)",
        Some(State::Claimed),
    ));
    // update_task (reassign): work from queued|claimed -> queued
    cases.push((
        Kind::Work,
        Some(State::Queued),
        "update_task (reassign)",
        Some(State::Queued),
    ));
    cases.push((
        Kind::Work,
        Some(State::Claimed),
        "update_task (reassign)",
        Some(State::Queued),
    ));

    // withdraw_task: work from queued|claimed|reviewing -> cancelled
    for state in [State::Queued, State::Claimed, State::Reviewing] {
        cases.push((Kind::Work, Some(state), "withdraw_task", Some(State::Cancelled)));
    }
    // reopen_task: work from approved|done|cancelled -> queued
    for state in [State::Approved, State::Done, State::Cancelled] {
        cases.push((Kind::Work, Some(state), "reopen_task", Some(State::Queued)));
    }
    // ui_delete_task (soft delete): work from approved|done|cancelled -> same
    for state in [State::Approved, State::Done, State::Cancelled] {
        cases.push((
            Kind::Work,
            Some(state),
            "ui_delete_task (soft delete)",
            Some(state),
        ));
    }

    // system: lease sweep: any kind from claimed -> queued
    for kind in all_kinds() {
        cases.push((kind, Some(State::Claimed), "system: lease sweep", Some(State::Queued)));
    }
    // system: pack timeout (30 min unclaimed): pack from queued -> cancelled
    cases.push((
        Kind::Pack,
        Some(State::Queued),
        "system: pack timeout (30 min unclaimed)",
        Some(State::Cancelled),
    ));

    cases
}

#[test]
fn every_transition_row_has_a_passing_case() {
    let cases = positive_cases();
    // 24 rows, expanded over their (kind, from) combinations.
    assert_eq!(cases.len(), 42);
    for (kind, from, action, expected) in &cases {
        assert_eq!(
            transition(*kind, *from, action),
            *expected,
            "unexpected result for action {:?} kind {:?} from {:?}",
            action,
            kind,
            from
        );
    }
}

#[test]
fn every_action_of_the_table_is_covered() {
    let cases = positive_cases();
    for action in all_actions() {
        assert!(
            cases.iter().any(|c| c.2 == action),
            "no test case for action {action}"
        );
    }
}

/// Expected result of a (kind, from, action) call, taken from the
/// positive cases; `None` when no row allows the combination.
fn expected_for(cases: &[Case], kind: Kind, from: Option<State>, action: &str) -> Option<State> {
    match cases.iter().find(|c| c.0 == kind && c.1 == from && c.2 == action) {
        Some(c) => c.3,
        None => None,
    }
}

#[test]
fn every_possible_call_is_resolved_by_the_table() {
    let cases = positive_cases();
    let mut froms: Vec<Option<State>> = vec![None];
    froms.extend(all_states().into_iter().map(Some));
    for kind in all_kinds() {
        for from in froms.iter().copied() {
            for action in all_actions() {
                let got = transition(kind, from, action);
                let expected = expected_for(&cases, kind, from, action);
                assert_eq!(
                    got, expected,
                    "action {:?} kind {:?} from {:?}",
                    action, kind, from
                );
            }
        }
    }
}

#[test]
fn unknown_actions_are_rejected() {
    assert_eq!(transition(Kind::Work, None, "does_not_exist"), None);
    assert_eq!(transition(Kind::Work, None, ""), None);
    assert_eq!(transition(Kind::Work, None, "claim_task "), None);
    assert_eq!(transition(Kind::Work, None, "start_task "), None);
    assert_eq!(transition(Kind::Work, None, "start_task (work)"), None);
}

#[test]
fn creation_requires_from_none() {
    // start_task has from: null, so it only applies at creation.
    assert_eq!(transition(Kind::Work, None, "start_task"), Some(State::Queued));
    // A creation row applied with a non-None source is illegal.
    assert_eq!(transition(Kind::Work, Some(State::Queued), "start_task"), None);
    assert_eq!(transition(Kind::Work, Some(State::Claimed), "start_task"), None);
}

#[test]
fn non_creation_rows_require_a_source_state() {
    assert_eq!(transition(Kind::Work, None, "claim_task"), None);
    assert_eq!(transition(Kind::Work, None, "decide_task done"), None);
    assert_eq!(transition(Kind::Work, None, "reopen_task"), None);
}

#[test]
fn wrong_kind_is_rejected() {
    // attach_delivery_diff is pack only.
    assert_eq!(
        transition(Kind::Work, Some(State::Claimed), "attach_delivery_diff (final page)"),
        None
    );
    assert_eq!(
        transition(Kind::Review, Some(State::Claimed), "attach_delivery_diff (final page)"),
        None
    );
    // submit_result (work, no reviewer) is work only.
    assert_eq!(
        transition(
            Kind::Review,
            Some(State::Claimed),
            "submit_result (work, no reviewer)"
        ),
        None
    );
    // release_task is split per kind.
    assert_eq!(transition(Kind::Work, Some(State::Claimed), "release_task"), Some(State::NeedsDecision));
    assert_eq!(transition(Kind::Pack, Some(State::Claimed), "release_task"), Some(State::Queued));
    assert_eq!(transition(Kind::Review, Some(State::Claimed), "release_task"), Some(State::Cancelled));
    // start_task is work only.
    assert_eq!(transition(Kind::Review, None, "start_task"), None);
}

#[test]
fn wrong_from_state_is_rejected() {
    assert_eq!(transition(Kind::Work, Some(State::Queued), "decide_task done"), None);
    assert_eq!(transition(Kind::Work, Some(State::Claimed), "decide_task done"), None);
    assert_eq!(transition(Kind::Work, Some(State::Queued), "reopen_task"), None);
    assert_eq!(transition(Kind::Work, Some(State::Done), "claim_task"), None);
    assert_eq!(transition(Kind::Work, Some(State::NeedsDecision), "claim_task"), None);
}

#[test]
fn transitions_out_of_terminal_states_are_rejected() {
    for state in [State::Approved, State::Done, State::Cancelled] {
        // claim_task is only legal from queued.
        assert_eq!(transition(Kind::Work, Some(state), "claim_task"), None);
        assert_eq!(transition(Kind::Work, Some(state), "decide_task done"), None);
        assert_eq!(transition(Kind::Work, Some(state), "withdraw_task"), None);
        assert_eq!(transition(Kind::Work, Some(state), "update_task (content)"), None);
        // reopen_task and ui_delete_task are the only rows that accept
        // terminal source states.
        assert_eq!(transition(Kind::Work, Some(state), "reopen_task"), Some(State::Queued));
        assert_eq!(
            transition(Kind::Work, Some(state), "ui_delete_task (soft delete)"),
            Some(state)
        );
    }
}

#[test]
fn is_terminal_matches_the_json_terminal_states() {
    assert!(is_terminal(State::Approved));
    assert!(is_terminal(State::Done));
    assert!(is_terminal(State::Cancelled));
    assert!(!is_terminal(State::Queued));
    assert!(!is_terminal(State::Claimed));
    assert!(!is_terminal(State::Reviewing));
    assert!(!is_terminal(State::NeedsDecision));
}

#[test]
fn state_as_str_and_from_str_round_trip() {
    for state in all_states() {
        assert_eq!(state.as_str(), match state {
            State::Queued => "queued",
            State::Claimed => "claimed",
            State::Reviewing => "reviewing",
            State::Approved => "approved",
            State::NeedsDecision => "needs_decision",
            State::Done => "done",
            State::Cancelled => "cancelled",
        });
        assert_eq!(State::from_str(state.as_str()), Some(state));
    }
    assert_eq!(State::from_str("nope"), None);
    assert_eq!(State::from_str(""), None);
}
