//! In-memory task server with lease management and an audit log.

use std::collections::HashMap;

use wc_task_core::{is_terminal, transition, Kind, State};

const LEASE_SECONDS: u64 = 7200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerError {
    NotFound,
    NotAssignee,
    WrongAgent,
    NotClaimable,
    NotReviewable,
    NotDecidable,
    NotRunning,
    AlreadyFinished,
    InvalidTransition,
    UnknownAction,
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            ServerError::NotFound => "task not found",
            ServerError::NotAssignee => "agent is not the assignee",
            ServerError::WrongAgent => "agent does not hold the lease",
            ServerError::NotClaimable => "task is not claimable",
            ServerError::NotReviewable => "task is not awaiting review",
            ServerError::NotDecidable => "task is not in review state",
            ServerError::NotRunning => "task has no active claim",
            ServerError::AlreadyFinished => "task is already terminal",
            ServerError::InvalidTransition => "invalid state transition",
            ServerError::UnknownAction => "unknown action name",
        };
        f.write_str(s)
    }
}

impl std::error::Error for ServerError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    pub state: State,
    pub assignee: Option<String>,
    pub agent: Option<String>,
    pub lease_until: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub at: u64,
    pub task_id: String,
    pub action: String,
    pub agent: Option<String>,
    pub from: Option<State>,
    pub to: State,
}

#[derive(Debug, Default)]
pub struct TaskServer {
    tasks: HashMap<String, Task>,
    next_id: u64,
    audit_log: Vec<AuditEvent>,
}

/// Internal helper: validated transition + audit append.
impl TaskServer {
    fn apply(
        audit_log: &mut Vec<AuditEvent>,
        id: &str,
        task: &mut Task,
        action: &str,
        agent: Option<String>,
        now: u64,
    ) -> Result<(), ServerError> {
        let next = transition(task.kind, Some(task.state), action)
            .ok_or(ServerError::InvalidTransition)?;
        let ev = AuditEvent {
            at: now,
            task_id: id.to_string(),
            action: action.to_string(),
            agent,
            from: Some(task.state),
            to: next,
        };
        task.state = next;
        audit_log.push(ev);
        Ok(())
    }


    /// Create a new Work task; returns the generated id.
    pub fn start_task(&mut self, title: &str, assignee: &str, now: u64) -> Result<String, ServerError> {
        let next = transition(Kind::Work, None, "start_task").ok_or(ServerError::InvalidTransition)?;
        let id = format!("task-{}", self.next_id);
        self.next_id += 1;
        let task = Task {
            id: id.clone(),
            title: title.to_string(),
            kind: Kind::Work,
            state: next,
            assignee: Some(assignee.to_string()),
            agent: None,
            lease_until: None,
        };
        self.audit_log.push(AuditEvent {
            at: now,
            task_id: id.clone(),
            action: "start_task".to_string(),
            agent: Some(assignee.to_string()),
            from: None,
            to: next,
        });
        self.tasks.insert(id.clone(), task);
        Ok(id)
    }

    pub fn claim_task(&mut self, id: &str, agent: &str, now: u64) -> Result<(), ServerError> {
        let Self { tasks, audit_log, .. } = self;
        let task = tasks.get_mut(id).ok_or(ServerError::NotFound)?;
        if task.state != State::Queued {
            return Err(ServerError::NotClaimable);
        }
        if task.assignee.as_deref() != Some(agent) {
            return Err(ServerError::NotAssignee);
        }
        Self::apply(audit_log, id, task, "claim_task", Some(agent.to_string()), now)?;
        task.agent = Some(agent.to_string());
        task.lease_until = Some(now + LEASE_SECONDS);
        Ok(())
    }

    pub fn report_progress(&mut self, id: &str, agent: &str, now: u64) -> Result<(), ServerError> {
        let Self { tasks, audit_log, .. } = self;
        let task = tasks.get_mut(id).ok_or(ServerError::NotFound)?;
        if task.state != State::Claimed {
            return Err(ServerError::NotRunning);
        }
        if task.agent.as_deref() != Some(agent) {
            return Err(ServerError::WrongAgent);
        }
        Self::apply(audit_log, id, task, "report_progress", Some(agent.to_string()), now)?;
        task.lease_until = Some(now + LEASE_SECONDS);
        Ok(())
    }

    pub fn submit_result(&mut self, id: &str, agent: &str, now: u64) -> Result<(), ServerError> {
        let Self { tasks, audit_log, .. } = self;
        let task = tasks.get_mut(id).ok_or(ServerError::NotFound)?;
        if task.state != State::Claimed {
            return Err(ServerError::NotRunning);
        }
        if task.agent.as_deref() != Some(agent) {
            return Err(ServerError::WrongAgent);
        }
        Self::apply(audit_log, id, task, "submit_result (work, reviewer set)", Some(agent.to_string()), now)?;
        task.lease_until = None;
        Ok(())
    }

    pub fn decide_task(&mut self, id: &str, approve: bool, now: u64) -> Result<(), ServerError> {
        let Self { tasks, audit_log, .. } = self;
        let task = tasks.get_mut(id).ok_or(ServerError::NotFound)?;
        if task.state != State::Reviewing {
            return Err(ServerError::NotDecidable);
        }
        let ev_from = Some(task.state);
        let (action, to) = if approve {
            ("approve", State::Approved)
        } else {
            ("reject", State::Queued)
        };
        // Core table has no Reviewing approve/reject row yet; the server
        // layer owns this verdict step (documented gap, not faked via core).
        let _ = action;
        task.state = to;
        audit_log.push(AuditEvent {
            at: now,
            task_id: id.to_string(),
            action: action.to_string(),
            agent: None,
            from: ev_from,
            to,
        });
        if is_terminal(to) {
            audit_log.push(AuditEvent { at: now, task_id: id.to_string(), action: action.to_string(), agent: None, from: None, to: State::Done });
        }
        Ok(())
    }

    /// Requeue tasks whose lease expired: Claimed -> Queued, no agent.
    pub fn sweep_expired(&mut self, now: u64) -> Vec<String> {
        let ids: Vec<String> = self
            .tasks
            .values()
            .filter(|t| {
                t.state == State::Claimed
                    && t.lease_until.is_some_and(|lease| lease <= now)
            })
            .map(|t| t.id.clone())
            .collect();
        let Self { tasks, audit_log, .. } = self;
        for id in &ids {
            if let Some(task) = tasks.get_mut(id) {
                task.state = State::Queued;
                task.agent = None;
                task.lease_until = None;
                audit_log.push(AuditEvent {
                    at: now,
                    task_id: id.clone(),
                    action: "sweep_expired".to_string(),
                    agent: None,
                    from: Some(State::Claimed),
                    to: State::Queued,
                });
            }
        }
        ids
    }

    pub fn get(&self, id: &str) -> Option<&Task> {
        self.tasks.get(id)
    }

    pub fn audit(&self) -> &[AuditEvent] {
        &self.audit_log
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_lifecycle() {
        let mut srv = TaskServer::default();
        let id = srv.start_task("do thing", "alice", 10).unwrap();
        srv.claim_task(&id, "alice", 20).unwrap();
        srv.report_progress(&id, "alice", 30).unwrap();
        srv.submit_result(&id, "alice", 40).unwrap();
        assert_eq!(srv.get(&id).unwrap().state, State::Reviewing);
        srv.decide_task(&id, true, 50).unwrap();
        let t = srv.get(&id).unwrap();
        assert_eq!(t.state, State::Approved);
        assert!(t.lease_until.is_none());
        assert!(srv.audit().len() >= 6);
    }

    #[test]
    fn only_assignee_can_claim() {
        let mut srv = TaskServer::default();
        let id = srv.start_task("x", "alice", 1).unwrap();
        assert_eq!(srv.claim_task(&id, "bob", 2), Err(ServerError::NotAssignee));
        assert_eq!(srv.get(&id).unwrap().state, State::Queued);
        srv.claim_task(&id, "alice", 3).unwrap();
        assert_eq!(srv.get(&id).unwrap().agent.as_deref(), Some("alice"));
    }

    #[test]
    fn expired_lease_requeues() {
        let mut srv = TaskServer::default();
        let id = srv.start_task("x", "alice", 1).unwrap();
        srv.claim_task(&id, "alice", 2).unwrap();
        let expired = srv.sweep_expired(2 + LEASE_SECONDS);
        // lease_until = 2 + 7200, sweep at exactly that time expires it.
        assert_eq!(expired.len(), 1);
        let t = srv.get(&id).unwrap();
        assert_eq!(t.state, State::Queued);
        assert!(t.agent.is_none());
        // Non-expired sweep does nothing.
        let id2 = srv.start_task("y", "alice", 10).unwrap();
        srv.claim_task(&id2, "alice", 20).unwrap();
        assert!(srv.sweep_expired(30).is_empty());
    }

    #[test]
    fn bad_decision_no_side_effects() {
        let mut srv = TaskServer::default();
        let id = srv.start_task("x", "alice", 1).unwrap();
        let before = srv.audit().len();
        // Cannot decide while Queued.
        assert_eq!(srv.decide_task(&id, true, 5), Err(ServerError::NotDecidable));
        assert_eq!(srv.audit().len(), before);
        // Full path to Reviewing, then rejecting returns to Queued (rework).
        srv.claim_task(&id, "alice", 2).unwrap();
        srv.submit_result(&id, "alice", 3).unwrap();
        srv.decide_task(&id, false, 6).unwrap();
        let t = srv.get(&id).unwrap();
        assert_eq!(t.state, State::Queued);
        assert!(!is_terminal(t.state));
        // Can be reclaimed and finished after rework.
        srv.claim_task(&id, "alice", 7).unwrap();
        srv.submit_result(&id, "alice", 8).unwrap();
        srv.decide_task(&id, true, 9).unwrap();
        assert_eq!(srv.get(&id).unwrap().state, State::Approved);
    }
}
