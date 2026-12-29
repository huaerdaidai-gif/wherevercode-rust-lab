//! Deterministic fuzz/property targets for wc-task-core.
//!
//! First property suite for this crate: arbitrary action strings
//! (mutations of contract actions plus garbage) never panic, the
//! encapsulated `Task` always agrees with the pure `transition`
//! table and is unchanged on rejection, random walks stay inside
//! the state set, and state-name parsing accepts exactly the
//! canonical names. Fixed seeds replay the same corpus in CI; no
//! external fuzz/property dependency and no nightly toolchain.

use wc_task_core::{is_terminal, transition, Kind, State, Task};

const KINDS: [Kind; 3] = [Kind::Work, Kind::Review, Kind::Pack];
const STATES: [State; 7] = [
    State::Queued,
    State::Claimed,
    State::Reviewing,
    State::Approved,
    State::NeedsDecision,
    State::Done,
    State::Cancelled,
];
/// Contract action names, copied from the transition table rows so
/// mutations stay close to the strings the table actually matches.
const ACTIONS: [&str; 22] = [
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
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
    /// A contract action, a one-edit mutation of one, or garbage.
    fn action(&mut self) -> String {
        let base = ACTIONS[self.below(ACTIONS.len())];
        match self.below(4) {
            0 => base.to_owned(),
            1 => {
                let mut bytes = base.as_bytes().to_vec();
                let pos = self.below(bytes.len());
                bytes[pos] ^= 1 << self.below(5);
                String::from_utf8_lossy(&bytes).into_owned()
            }
            2 => base[..self.below(base.len() + 1)].to_owned(),
            _ => (0..self.below(24))
                .map(|_| char::from(32 + (self.next() % 95) as u8))
                .collect(),
        }
    }
}

#[test]
fn arbitrary_actions_never_panic_and_task_agrees_with_table() {
    let mut rng = Rng(0x7A51_0001_2026_1229);
    for _ in 0..4096 {
        let kind = KINDS[rng.below(KINDS.len())];
        let from = if rng.below(8) == 0 {
            None
        } else {
            Some(STATES[rng.below(STATES.len())])
        };
        let action = rng.action();
        // Pure table: deterministic, result always a known state.
        let first = transition(kind, from, &action);
        assert_eq!(first, transition(kind, from, &action));
        if let Some(next) = first {
            assert!(STATES.contains(&next));
        }
        // Creation is the only None-source row and only for work.
        if from.is_none() {
            assert_eq!(
                first.is_some(),
                kind == Kind::Work && action == "start_task"
            );
        }
        // Encapsulated task (materialised queued, walked to `from`
        // only via the table is not always reachable, so agreement
        // is checked from queued plus every random-walk step below).
        let mut task = Task::queued(kind);
        let before = task.clone();
        match task.try_transition(&action) {
            Ok(next) => {
                assert_eq!(Some(next), transition(kind, Some(State::Queued), &action));
                assert_eq!(task.state(), next);
                assert_eq!(task.kind(), kind, "kind never changes");
            }
            Err(error) => {
                assert_eq!(transition(kind, Some(State::Queued), &action), None);
                assert_eq!(task, before, "rejection leaves the task unchanged");
                assert_eq!(error.kind(), kind);
                assert_eq!(error.from(), State::Queued);
                assert_eq!(error.action(), action);
            }
        }
    }
}

#[test]
fn random_walks_stay_in_state_set_and_terminal_is_exact() {
    let mut rng = Rng(0x7A51_0002_2026_1229);
    for kind in KINDS {
        for _ in 0..128 {
            let mut task = Task::queued(kind);
            for _ in 0..64 {
                let action = ACTIONS[rng.below(ACTIONS.len())];
                let before = task.state();
                match task.try_transition(action) {
                    Ok(next) => {
                        assert_eq!(Some(next), transition(kind, Some(before), action));
                        assert!(STATES.contains(&next));
                    }
                    Err(_) => assert_eq!(task.state(), before),
                }
                // Wire name always round-trips, whatever the walk did.
                assert_eq!(State::parse(task.state().as_str()).unwrap(), task.state());
            }
        }
    }
    for state in STATES {
        assert_eq!(
            is_terminal(state),
            matches!(state, State::Approved | State::Done | State::Cancelled),
            "{state:?}"
        );
    }
}

#[test]
fn state_parse_accepts_exactly_the_canonical_names() {
    let canonical: Vec<&str> = STATES.iter().map(State::as_str).collect();
    let mut rng = Rng(0x7A51_0003_2026_1229);
    for _ in 0..4096 {
        let candidate = match rng.below(3) {
            0 => canonical[rng.below(canonical.len())].to_owned(),
            1 => {
                let base = canonical[rng.below(canonical.len())];
                let mut bytes = base.as_bytes().to_vec();
                let pos = rng.below(bytes.len());
                bytes[pos] = bytes[pos].wrapping_add(1 + rng.below(26) as u8);
                String::from_utf8_lossy(&bytes).into_owned()
            }
            _ => (0..rng.below(16))
                .map(|_| char::from(b'a' + (rng.next() % 26) as u8))
                .collect(),
        };
        match State::parse(&candidate) {
            Ok(state) => {
                assert!(canonical.contains(&candidate.as_str()));
                assert_eq!(state.as_str(), candidate);
            }
            Err(error) => {
                assert!(!canonical.contains(&candidate.as_str()));
                assert_eq!(error.input, candidate, "error echoes input verbatim");
            }
        }
        assert_eq!(
            State::from_str(&candidate).is_some(),
            canonical.contains(&candidate.as_str())
        );
    }
}
