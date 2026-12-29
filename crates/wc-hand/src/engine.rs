//! [`HandEngine`]: gate + executor + audit, emergency-stop latch.

use std::collections::HashSet;
use std::time::Instant;

use wc_audit::AuditLog;

use crate::error::HandError;
use crate::executor::{Executor, Outcome};
use crate::gate::decide;
use crate::timeout::ensure_within_timeout_duration;
use crate::types::{Command, Decision, DenyReason};

/// Hand engine: gate + executor + audit, with an emergency-stop latch
/// that only an explicit `reset_stop` clears.
#[derive(Debug, Default)]
pub struct HandEngine {
    pub(crate) stopped: bool,
    pub(crate) audit: AuditLog,
    /// Tail-deletion anchor: entry count and head hash after the
    /// last successful append (persist alongside the log).
    pub(crate) anchor_len: usize,
    pub(crate) anchor_head: u64,
    /// Set when execution happened but its audit record failed, or
    /// any audit append failed after a state change. Never silent.
    pub(crate) audit_degraded: bool,
    /// Ids that already executed (successfully, late, with an
    /// executor-reported timeout, or executed but whose audit
    /// record failed): resubmitting one is denied instead of
    /// executing twice. NeedsConfirmation / Denied / plain
    /// executor-failed commands are not recorded, so a confirmed
    /// or retried submission still runs. Rebuilt from the audit
    /// log on [`HandEngine::restore`].
    pub(crate) executed_ids: HashSet<String>,
    /// Set when a restored audit log fails its integrity check
    /// (chain or anchor): submit/reset fail closed until the
    /// operator restores a trustworthy log.
    pub(crate) audit_untrusted: bool,
}

impl HandEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub fn audit(&self) -> &AuditLog {
        &self.audit
    }

    pub fn audit_degraded(&self) -> bool {
        self.audit_degraded
    }

    /// Anchor to persist with the log: (entry count, head hash).
    pub fn audit_anchor(&self) -> (usize, u64) {
        (self.anchor_len, self.anchor_head)
    }

    /// Full audit check: chain integrity plus tail anchor.
    pub fn verify_audit(&self) -> bool {
        self.audit.len() == self.anchor_len
            && self.audit.head_hash() == self.anchor_head
            && self.audit.verify().is_ok()
    }

    pub fn emergency_stop(&mut self, at_ms: i64, actor: &str) -> Result<(), HandError> {
        // Latch first: the stop holds even if auditing it fails.
        self.stopped = true;
        let result = self.record(at_ms, actor, "emergency_stop", "hand", "latch set");
        if result.is_err() {
            self.audit_degraded = true;
        }
        result
    }

    pub fn reset_stop(&mut self, at_ms: i64, actor: &str) -> Result<(), HandError> {
        if self.audit_untrusted {
            return Err(HandError::AuditFailed(
                "restored audit log failed integrity check".to_string(),
            ));
        }
        // Fail-closed: audit first; an audit failure keeps the
        // emergency stop latched, never releases it unrecorded.
        self.record(
            at_ms,
            actor,
            "emergency_stop_reset",
            "hand",
            "latch cleared",
        )?;
        self.stopped = false;
        Ok(())
    }

    /// Run one command through validation, the gate and (only on
    /// `Allow`) the executor. Every branch is audited; an audit
    /// failure aborts before execution so nothing runs unrecorded.
    pub fn submit<E: Executor>(
        &mut self,
        at_ms: i64,
        cmd: &Command,
        executor: &mut E,
    ) -> Result<Outcome, HandError> {
        if self.audit_untrusted {
            return Err(HandError::AuditFailed(
                "restored audit log failed integrity check".to_string(),
            ));
        }
        let decision = decide(cmd, self.stopped);
        match decision {
            Decision::Denied(reason) => {
                self.record(
                    at_ms,
                    &cmd.actor,
                    "hand_denied",
                    &cmd.id,
                    &format!("{reason:?}"),
                )?;
                Ok(Outcome::Denied(reason))
            }
            Decision::NeedsConfirmation => {
                self.record(
                    at_ms,
                    &cmd.actor,
                    "hand_needs_confirmation",
                    &cmd.id,
                    "dangerous action in other app",
                )?;
                Ok(Outcome::NeedsConfirmation)
            }
            Decision::Allow => {
                if self.executed_ids.contains(&cmd.id) {
                    self.record(
                        at_ms,
                        &cmd.actor,
                        "hand_denied",
                        &cmd.id,
                        "DuplicateCommand",
                    )?;
                    return Ok(Outcome::Denied(DenyReason::DuplicateCommand));
                }
                self.record(at_ms, &cmd.actor, "hand_allowed", &cmd.id, "gate allow")?;
                let started = Instant::now();
                match executor.execute(cmd) {
                    Ok(report) => {
                        // It ran: never execute this id again, even
                        // if the report is late or unrecordable.
                        self.executed_ids.insert(cmd.id.clone());
                        if let Err(err) = ensure_within_timeout_duration(cmd, started.elapsed()) {
                            if self
                                .record(at_ms, &cmd.actor, "hand_failed", &cmd.id, &err.to_string())
                                .is_err()
                            {
                                self.audit_degraded = true;
                            }
                            return Err(err);
                        }
                        // Executed but unrecorded is not success:
                        // surface the audit failure and mark state.
                        if let Err(err) =
                            self.record(at_ms, &cmd.actor, "hand_executed", &cmd.id, &report)
                        {
                            self.audit_degraded = true;
                            return Err(err);
                        }
                        Ok(Outcome::Executed(report))
                    }
                    Err(err) => {
                        // A timeout does not prove the side effect
                        // never happened: dedupe it fail-closed.
                        // Plain executor failures stay retryable.
                        if matches!(err, HandError::Timeout { .. }) {
                            self.executed_ids.insert(cmd.id.clone());
                        }
                        // Executor errors surface, never swallowed; the
                        // failure itself is audited best-effort.
                        if self
                            .record(at_ms, &cmd.actor, "hand_failed", &cmd.id, &err.to_string())
                            .is_err()
                        {
                            self.audit_degraded = true;
                        }
                        Err(err)
                    }
                }
            }
        }
    }
}
