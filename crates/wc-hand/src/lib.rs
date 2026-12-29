//! wc-hand: device-execution decision core (std only, no device IO).
//!
//! This crate owns the safety rules in front of any real executor:
//! command validation, the approval gate and the emergency-stop latch.
//! Shells supply an [`Executor`] for the actual tap/type/open calls;
//! every decision and outcome is written to a [`wc_audit::AuditLog`].
//!
//! Gate rules (owner criteria): actions inside our own app run
//! directly; dangerous actions in other apps need explicit user
//! confirmation; opening another app always needs confirmation;
//! password fields are never collected or filled.
//!
//! Audit uses the main-branch `wc-audit` API (`AuditEntry` with
//! `at`/`actor`/`action`, `verify() -> Result<(), u64>`). That
//! `append` is infallible and unvalidated, so this crate validates
//! every field before appending and treats a validation failure as
//! an audit failure (fail-closed). The engine also keeps a length +
//! head-hash anchor so deleting tail entries is detectable, which
//! the chain alone cannot see.

use std::collections::HashSet;
use std::fmt;
use std::time::{Duration, Instant};
use wc_audit::AuditLog;

/// Package id of our own app: its controls are directly tappable.
pub const OWN_PACKAGE: &str = "wherevercode.agent";
/// Normalized coordinates are 0..=MAX_COORD on both axes.
pub const MAX_COORD: u32 = 10_000;
/// Longest text one input command may carry, in bytes.
pub const MAX_TEXT_BYTES: usize = 4_096;
/// Longest timeout one command may request, in milliseconds.
pub const MAX_TIMEOUT_MS: u64 = 120_000;

/// What the hand is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Tap {
        x: u32,
        y: u32,
    },
    InputText {
        text: String,
    },
    OpenApp {
        package: String,
    },
    Screenshot,
    /// A labelled control activation, e.g. a button by its text.
    ActivateControl {
        label: String,
    },
}

/// How risky an action is in its target app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Normal,
    /// Irreversible or outward-facing: send, delete, pay, install,
    /// uninstall, grant permission, and similar.
    Dangerous,
}

/// Where the action lands.
///
/// Contract: neither `Command` nor `Target` carries a
/// caller-supplied `is_own_app` boolean. There is no self-reported
/// own-app flag for a caller to set, and none may be trusted if an
/// adapter ever adds one: own-app status is always derived here by
/// comparing a package id against [`OWN_PACKAGE`]
/// (`Target::is_own_app()` derives from `target.package`, and the
/// `OpenApp` gate compares `action.package` directly). A caller
/// claiming "this is our own app" therefore cannot bypass the
/// cross-app launch confirmation gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub package: String,
    /// True when the focused field is a password field.
    pub password_field: bool,
}

impl Target {
    pub fn own_app() -> Self {
        Target {
            package: OWN_PACKAGE.to_string(),
            password_field: false,
        }
    }

    /// Derived, never caller-claimed: true iff `target.package`
    /// is exactly [`OWN_PACKAGE`]. Note this describes the target,
    /// not the package an `OpenApp` action would launch; the gate
    /// judges `OpenApp` by `action.package` alone, so
    /// `is_own_app() == true` here does not authorize launching
    /// another app without confirmation.
    pub fn is_own_app(&self) -> bool {
        self.package == OWN_PACKAGE
    }
}

/// One validated-before-execution command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub id: String,
    pub actor: String,
    pub action: Action,
    pub target: Target,
    pub risk: Risk,
    pub timeout_ms: u64,
    /// The user explicitly confirmed this exact command.
    pub user_confirmed: bool,
}

/// Gate outcome. Anything other than `Allow` must not reach an executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    NeedsConfirmation,
    Denied(DenyReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    EmergencyStop,
    DuplicateCommand,
    PasswordField,
    InvalidCommand,
}

/// Why a command failed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandError {
    EmptyField(&'static str),
    CoordOutOfRange,
    TextTooLong,
    ControlCharInText,
    TimeoutOutOfRange,
    ExecutorFailed(String),
    AuditFailed(String),
    /// Executor returned after the command deadline. The late
    /// report is never surfaced as success.
    Timeout {
        timeout_ms: u64,
        elapsed_ms: u64,
    },
}

impl fmt::Display for HandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandError::EmptyField(name) => write!(f, "command field {name} is empty"),
            HandError::CoordOutOfRange => write!(f, "coordinate outside 0..={MAX_COORD}"),
            HandError::TextTooLong => write!(f, "input text exceeds {MAX_TEXT_BYTES} bytes"),
            HandError::ControlCharInText => write!(f, "input text contains a control character"),
            HandError::TimeoutOutOfRange => {
                write!(f, "timeout outside 1..={MAX_TIMEOUT_MS} ms")
            }
            HandError::ExecutorFailed(msg) => write!(f, "executor failed: {msg}"),
            HandError::AuditFailed(msg) => write!(f, "audit append failed: {msg}"),
            HandError::Timeout {
                timeout_ms,
                elapsed_ms,
            } => write!(
                f,
                "execution timed out after {elapsed_ms} ms (limit {timeout_ms} ms)"
            ),
        }
    }
}

impl std::error::Error for HandError {}

/// Validate shape only; the gate decides permission separately.
pub fn validate(cmd: &Command) -> Result<(), HandError> {
    if cmd.id.trim().is_empty() {
        return Err(HandError::EmptyField("id"));
    }
    if cmd.actor.trim().is_empty() {
        return Err(HandError::EmptyField("actor"));
    }
    if cmd.target.package.trim().is_empty() {
        return Err(HandError::EmptyField("target.package"));
    }
    if cmd.timeout_ms == 0 || cmd.timeout_ms > MAX_TIMEOUT_MS {
        return Err(HandError::TimeoutOutOfRange);
    }
    match &cmd.action {
        Action::Tap { x, y } => {
            if *x > MAX_COORD || *y > MAX_COORD {
                return Err(HandError::CoordOutOfRange);
            }
        }
        Action::InputText { text } => {
            if text.is_empty() {
                return Err(HandError::EmptyField("action.text"));
            }
            if text.len() > MAX_TEXT_BYTES {
                return Err(HandError::TextTooLong);
            }
            if text.chars().any(|c| c.is_control()) {
                return Err(HandError::ControlCharInText);
            }
        }
        Action::OpenApp { package } => {
            if package.trim().is_empty() {
                return Err(HandError::EmptyField("action.package"));
            }
        }
        Action::ActivateControl { label } => {
            if label.trim().is_empty() {
                return Err(HandError::EmptyField("action.label"));
            }
        }
        Action::Screenshot => {}
    }
    Ok(())
}

/// Deterministic deadline check for one execution: finishing
/// exactly at the limit is in time, one millisecond over is a
/// timeout. `submit` measures the executor with `Instant` and
/// applies this check before any success is reported.
pub fn ensure_within_timeout(cmd: &Command, elapsed_ms: u64) -> Result<(), HandError> {
    if elapsed_ms > cmd.timeout_ms {
        return Err(HandError::Timeout {
            timeout_ms: cmd.timeout_ms,
            elapsed_ms,
        });
    }
    Ok(())
}

/// Sub-millisecond-precise deadline check used by `submit`:
/// any elapsed time past the limit, even a fraction of a
/// millisecond, is a timeout. The reported `elapsed_ms` is
/// rounded up so it never understates the overrun.
pub fn ensure_within_timeout_duration(cmd: &Command, elapsed: Duration) -> Result<(), HandError> {
    if elapsed > Duration::from_millis(cmd.timeout_ms) {
        let elapsed_ms = u64::try_from(elapsed.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX);
        return Err(HandError::Timeout {
            timeout_ms: cmd.timeout_ms,
            elapsed_ms,
        });
    }
    Ok(())
}

/// The approval gate. Pure and fail-closed: unknown or invalid input
/// never yields `Allow`.
pub fn decide(cmd: &Command, emergency_stopped: bool) -> Decision {
    if emergency_stopped {
        return Decision::Denied(DenyReason::EmergencyStop);
    }
    if validate(cmd).is_err() {
        return Decision::Denied(DenyReason::InvalidCommand);
    }
    // Password fields are never read or filled, confirmed or not.
    if cmd.target.password_field {
        return Decision::Denied(DenyReason::PasswordField);
    }
    // OpenApp is decided solely by the package actually being
    // launched (action.package == OWN_PACKAGE), never by
    // target.package and never by any caller-claimed is_own_app
    // flag (the input contract has no such field; see `Target`):
    // a caller marking the target as our own app cannot bypass
    // confirmation for launching another app, and a foreign target
    // does not block launching our own package. This confirmation
    // gate runs before the own-app fast path below, so the fast
    // path can never skip it. Cross-app launch is never implicit,
    // whatever the risk.
    if let Action::OpenApp { package } = &cmd.action {
        if package == OWN_PACKAGE || cmd.user_confirmed {
            return Decision::Allow;
        }
        return Decision::NeedsConfirmation;
    }
    // Non-OpenApp actions still judge the target app by
    // target.package.
    if cmd.target.is_own_app() {
        return Decision::Allow;
    }
    if cmd.risk == Risk::Dangerous && !cmd.user_confirmed {
        return Decision::NeedsConfirmation;
    }
    Decision::Allow
}

/// Shell-side device execution. Implementations do the real IO and
/// must honor `cmd.timeout_ms`; this crate never touches a device.
pub trait Executor {
    fn execute(&mut self, cmd: &Command) -> Result<String, HandError>;
}

/// Outcome of one submitted command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Executed(String),
    NeedsConfirmation,
    Denied(DenyReason),
}

/// Hand engine: gate + executor + audit, with an emergency-stop latch
/// that only an explicit `reset_stop` clears.
/// Longest audit text field this crate will append, in bytes.
pub const MAX_AUDIT_FIELD_BYTES: usize = 512;
/// Longest audit detail this crate will append, in bytes.
pub const MAX_AUDIT_DETAIL_BYTES: usize = 2_048;

#[derive(Debug, Default)]
pub struct HandEngine {
    stopped: bool,
    audit: AuditLog,
    /// Tail-deletion anchor: entry count and head hash after the
    /// last successful append (persist alongside the log).
    anchor_len: usize,
    anchor_head: u64,
    /// Set when execution happened but its audit record failed, or
    /// any audit append failed after a state change. Never silent.
    audit_degraded: bool,
    /// Ids that already executed, timed out (side effects may
    /// have happened), or were allowed but never reached a
    /// recorded plain-failure outcome: resubmitting one is
    /// denied instead of executing twice. NeedsConfirmation /
    /// Denied / plain executor-failed commands are not kept, so
    /// a confirmed or retried submission still runs. A timeout
    /// is never retryable under the same id.
    executed_ids: HashSet<String>,
}

/// Split a length-prefixed audit detail into (subject, detail).
/// Legacy `"{subject}: {detail}"` entries fall back to the first
/// `": "` separator.
fn parse_audit_detail(detail: &str) -> Option<(&str, &str)> {
    if let Some((len, rest)) = detail.split_once(':') {
        if let Ok(len) = len.parse::<usize>() {
            if rest.len() > len && rest.as_bytes().get(len) == Some(&b':') {
                return Some((&rest[..len], &rest[len + 1..]));
            }
        }
    }
    detail.split_once(": ")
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

    /// Restore from a persisted log plus its anchor. A log whose
    /// tail was deleted still verifies as a chain, but fails
    /// [`HandEngine::verify_audit`] against the anchor.
    /// Ids currently deduped (executed, timed out, or allowed
    /// without a recorded plain failure), sorted. Persisting
    /// these alongside the log is optional: [`HandEngine::restore`]
    /// rebuilds the same set from the audit entries.
    pub fn executed_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.executed_ids.iter().cloned().collect();
        ids.sort();
        ids
    }

    pub fn restore(audit: AuditLog, anchor_len: usize, anchor_head: u64, stopped: bool) -> Self {
        // Rebuild dedup state from the log so a restart cannot
        // re-execute a command: `hand_allowed` marks an id as
        // possibly-executed, `hand_executed` and a timeout
        // `hand_failed` keep it deduped forever, and only a
        // plain executor failure releases it for retry.
        let mut executed_ids: HashSet<String> = HashSet::new();
        for entry in audit.entries() {
            let Some((subject, detail)) = parse_audit_detail(entry.detail()) else {
                continue;
            };
            match entry.action() {
                "hand_allowed" | "hand_executed" => {
                    executed_ids.insert(subject.to_string());
                }
                "hand_failed" if !detail.starts_with("execution timed out after ") => {
                    executed_ids.remove(subject);
                }
                _ => {}
            }
        }
        HandEngine {
            stopped,
            audit,
            anchor_len,
            anchor_head,
            audit_degraded: false,
            executed_ids,
        }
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

    fn record(
        &mut self,
        at_ms: i64,
        actor: &str,
        kind: &str,
        subject: &str,
        detail: &str,
    ) -> Result<(), HandError> {
        // Main-branch wc-audit append is infallible/unvalidated, so
        // validate here: any rejection is an audit failure and
        // nothing is appended.
        fn check(name: &str, value: &str, max: usize) -> Result<(), HandError> {
            if value.trim().is_empty() {
                return Err(HandError::AuditFailed(format!("{name} is empty")));
            }
            if value.len() > max {
                return Err(HandError::AuditFailed(format!("{name} too long")));
            }
            if value.chars().any(|c| c.is_control()) {
                return Err(HandError::AuditFailed(format!(
                    "{name} contains a control character"
                )));
            }
            Ok(())
        }
        if at_ms < 0 {
            return Err(HandError::AuditFailed("at_ms is negative".to_string()));
        }
        check("actor", actor, MAX_AUDIT_FIELD_BYTES)?;
        check("kind", kind, MAX_AUDIT_FIELD_BYTES)?;
        check("subject", subject, MAX_AUDIT_FIELD_BYTES)?;
        check("detail", detail, MAX_AUDIT_DETAIL_BYTES)?;
        // Length-prefix the subject so restore can recover it
        // exactly even when ids or details contain ':'.
        let detail = format!("{}:{subject}:{detail}", subject.len());
        check("detail", &detail, MAX_AUDIT_DETAIL_BYTES)?;
        self.audit.append(at_ms as u64, actor, kind, detail);
        self.anchor_len = self.audit.len();
        self.anchor_head = self.audit.head_hash();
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
                        // A timeout (reported by the executor, or a
                        // plain failure that arrived past the
                        // deadline) may already have caused side
                        // effects: dedupe the id forever so a retry
                        // cannot repeat the operation.
                        let err = match ensure_within_timeout_duration(cmd, started.elapsed()) {
                            Err(timeout_err) => {
                                self.executed_ids.insert(cmd.id.clone());
                                timeout_err
                            }
                            Ok(()) => {
                                if matches!(err, HandError::Timeout { .. }) {
                                    self.executed_ids.insert(cmd.id.clone());
                                }
                                err
                            }
                        };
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

#[cfg(test)]
mod tests {
    use super::*;

    struct MockExecutor {
        calls: usize,
        fail: bool,
    }

    impl Executor for MockExecutor {
        fn execute(&mut self, _cmd: &Command) -> Result<String, HandError> {
            self.calls += 1;
            if self.fail {
                Err(HandError::ExecutorFailed("device offline".to_string()))
            } else {
                Ok("done".to_string())
            }
        }
    }

    fn cmd(target: Target, risk: Risk, confirmed: bool) -> Command {
        Command {
            id: "cmd-1".to_string(),
            actor: "muse4".to_string(),
            action: Action::Tap { x: 500, y: 500 },
            target,
            risk,
            timeout_ms: 5_000,
            user_confirmed: confirmed,
        }
    }

    fn other_app() -> Target {
        Target {
            package: "com.example.other".to_string(),
            password_field: false,
        }
    }

    #[test]
    fn own_app_dangerous_runs_directly() {
        let c = cmd(Target::own_app(), Risk::Dangerous, false);
        assert_eq!(decide(&c, false), Decision::Allow);
    }

    #[test]
    fn other_app_dangerous_needs_confirmation_until_confirmed() {
        let unconfirmed = cmd(other_app(), Risk::Dangerous, false);
        assert_eq!(decide(&unconfirmed, false), Decision::NeedsConfirmation);
        let confirmed = cmd(other_app(), Risk::Dangerous, true);
        assert_eq!(decide(&confirmed, false), Decision::Allow);
        let normal = cmd(other_app(), Risk::Normal, false);
        assert_eq!(decide(&normal, false), Decision::Allow);
    }

    #[test]
    fn password_field_always_denied() {
        let mut target = Target::own_app();
        target.password_field = true;
        let c = cmd(target, Risk::Normal, true);
        assert_eq!(
            decide(&c, false),
            Decision::Denied(DenyReason::PasswordField)
        );
    }

    #[test]
    fn emergency_stop_denies_everything_until_reset() {
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        engine.emergency_stop(1000, "feng").expect("stop");
        let c = cmd(Target::own_app(), Risk::Normal, true);
        assert_eq!(
            engine.submit(1001, &c, &mut exec),
            Ok(Outcome::Denied(DenyReason::EmergencyStop))
        );
        assert_eq!(exec.calls, 0);
        engine.reset_stop(1002, "feng").expect("reset");
        assert_eq!(
            engine.submit(1003, &c, &mut exec),
            Ok(Outcome::Executed("done".to_string()))
        );
        assert_eq!(exec.calls, 1);
        assert!(engine.verify_audit());
    }

    #[test]
    fn invalid_commands_denied_and_never_executed() {
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        let mut c = cmd(Target::own_app(), Risk::Normal, true);
        c.action = Action::Tap {
            x: MAX_COORD + 1,
            y: 0,
        };
        assert_eq!(
            engine.submit(1000, &c, &mut exec),
            Ok(Outcome::Denied(DenyReason::InvalidCommand))
        );
        c.action = Action::InputText {
            text: "bad\ntext".to_string(),
        };
        assert_eq!(validate(&c), Err(HandError::ControlCharInText));
        c.action = Action::Screenshot;
        c.timeout_ms = 0;
        assert_eq!(validate(&c), Err(HandError::TimeoutOutOfRange));
        assert_eq!(exec.calls, 0);
    }

    #[test]
    fn executor_failure_surfaces_and_is_audited() {
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: true,
        };
        let c = cmd(Target::own_app(), Risk::Normal, true);
        assert_eq!(
            engine.submit(1000, &c, &mut exec),
            Err(HandError::ExecutorFailed("device offline".to_string()))
        );
        assert_eq!(
            engine
                .audit()
                .entries()
                .iter()
                .filter(|e| e.action() == "hand_failed")
                .count(),
            1
        );
        assert!(engine.verify_audit());
    }

    #[test]
    fn reset_stop_audit_failure_keeps_stop_latched() {
        let mut engine = HandEngine::new();
        engine.emergency_stop(1000, "feng").expect("stop");
        // Empty actor fails audit validation: reset must be refused.
        assert!(matches!(
            engine.reset_stop(1001, " "),
            Err(HandError::AuditFailed(_))
        ));
        assert!(engine.is_stopped());
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        let c = cmd(Target::own_app(), Risk::Normal, true);
        assert_eq!(
            engine.submit(1002, &c, &mut exec),
            Ok(Outcome::Denied(DenyReason::EmergencyStop))
        );
        assert_eq!(exec.calls, 0);
    }

    #[test]
    fn open_other_app_needs_confirmation() {
        let mut c = cmd(other_app(), Risk::Normal, false);
        c.action = Action::OpenApp {
            package: "com.example.other".to_string(),
        };
        assert_eq!(decide(&c, false), Decision::NeedsConfirmation);
        c.user_confirmed = true;
        assert_eq!(decide(&c, false), Decision::Allow);
        // Opening our own app stays direct.
        let mut own = cmd(Target::own_app(), Risk::Normal, false);
        own.action = Action::OpenApp {
            package: OWN_PACKAGE.to_string(),
        };
        assert_eq!(decide(&own, false), Decision::Allow);
        // Unconfirmed cross-app launch never reaches the executor.
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        let mut unconfirmed = cmd(other_app(), Risk::Normal, false);
        unconfirmed.action = Action::OpenApp {
            package: "com.example.other".to_string(),
        };
        assert_eq!(
            engine.submit(1000, &unconfirmed, &mut exec),
            Ok(Outcome::NeedsConfirmation)
        );
        assert_eq!(exec.calls, 0);
    }

    #[test]
    fn open_other_app_from_own_target_cannot_bypass_confirmation() {
        // Regression: target claims to be our own app, but the
        // package actually launched is another app. The own-app
        // fast path must not skip the OpenApp confirmation gate.
        let mut c = cmd(Target::own_app(), Risk::Normal, false);
        c.action = Action::OpenApp {
            package: "com.example.other".to_string(),
        };
        assert_eq!(decide(&c, false), Decision::NeedsConfirmation);
        // Unconfirmed cross-app launch never reaches the executor.
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            engine.submit(1000, &c, &mut exec),
            Ok(Outcome::NeedsConfirmation)
        );
        assert_eq!(exec.calls, 0);
        // The same launch, explicitly confirmed, is allowed.
        c.user_confirmed = true;
        assert_eq!(decide(&c, false), Decision::Allow);
        assert_eq!(
            engine.submit(1001, &c, &mut exec),
            Ok(Outcome::Executed("done".to_string()))
        );
        assert_eq!(exec.calls, 1);
        // Launching our own package stays direct, unconfirmed.
        let mut own = cmd(Target::own_app(), Risk::Normal, false);
        own.action = Action::OpenApp {
            package: OWN_PACKAGE.to_string(),
        };
        assert_eq!(decide(&own, false), Decision::Allow);
        // Mismatched target must not decide OpenApp either way:
        // foreign target + launching our own package is direct,
        // unconfirmed, and reaches the executor.
        let mut mismatched = cmd(other_app(), Risk::Normal, false);
        mismatched.action = Action::OpenApp {
            package: OWN_PACKAGE.to_string(),
        };
        assert_eq!(decide(&mismatched, false), Decision::Allow);
        let mut engine2 = HandEngine::new();
        let mut exec2 = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            engine2.submit(1002, &mismatched, &mut exec2),
            Ok(Outcome::Executed("done".to_string()))
        );
        assert_eq!(exec2.calls, 1);
    }

    #[test]
    fn caller_claimed_is_own_app_true_cannot_bypass_open_app_gate() {
        // Contract regression: Command/Target carry no
        // caller-supplied is_own_app boolean; the closest a caller
        // can get to claiming "own app" is target.package ==
        // OWN_PACKAGE, i.e. target.is_own_app() == true. That claim
        // must not authorize launching another app unconfirmed.
        // (a) is_own_app() == true + OpenApp{other} + unconfirmed
        //     => NeedsConfirmation, executor never called.
        let target = Target::own_app();
        assert!(target.is_own_app());
        let mut claimed = cmd(target, Risk::Normal, false);
        claimed.action = Action::OpenApp {
            package: "com.example.other".to_string(),
        };
        assert_eq!(decide(&claimed, false), Decision::NeedsConfirmation);
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            engine.submit(1000, &claimed, &mut exec),
            Ok(Outcome::NeedsConfirmation)
        );
        assert_eq!(exec.calls, 0);
        // (b) OpenApp{OWN_PACKAGE} unconfirmed => Allow.
        let mut own = cmd(Target::own_app(), Risk::Normal, false);
        assert!(own.target.is_own_app());
        own.action = Action::OpenApp {
            package: OWN_PACKAGE.to_string(),
        };
        assert_eq!(decide(&own, false), Decision::Allow);
        // (c) OpenApp{other} with explicit confirmation => Allow.
        let mut confirmed = cmd(Target::own_app(), Risk::Normal, true);
        assert!(confirmed.target.is_own_app());
        confirmed.action = Action::OpenApp {
            package: "com.example.other".to_string(),
        };
        assert_eq!(decide(&confirmed, false), Decision::Allow);
    }

    #[test]
    fn open_own_app_from_foreign_target_dangerous_unconfirmed_allows() {
        // Regression (round4 rework): OpenApp is decided solely by
        // action.package. A foreign target.package must not push
        // launching our own package into the Dangerous risk gate:
        // target=other + action.package=OWN_PACKAGE +
        // Risk::Dangerous + unconfirmed => Allow, and the engine
        // executes it exactly once.
        let mut c = cmd(other_app(), Risk::Dangerous, false);
        assert!(!c.target.is_own_app());
        c.action = Action::OpenApp {
            package: OWN_PACKAGE.to_string(),
        };
        assert_eq!(decide(&c, false), Decision::Allow);
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            engine.submit(1000, &c, &mut exec),
            Ok(Outcome::Executed("done".to_string()))
        );
        assert_eq!(exec.calls, 1);
        // Reverse mismatch stays gated even at Dangerous risk:
        // target=own + action.package=other + unconfirmed =>
        // NeedsConfirmation and the executor is never called.
        let mut reverse = cmd(Target::own_app(), Risk::Dangerous, false);
        reverse.action = Action::OpenApp {
            package: "com.example.other".to_string(),
        };
        assert_eq!(decide(&reverse, false), Decision::NeedsConfirmation);
        let mut engine2 = HandEngine::new();
        let mut exec2 = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            engine2.submit(1001, &reverse, &mut exec2),
            Ok(Outcome::NeedsConfirmation)
        );
        assert_eq!(exec2.calls, 0);
    }

    #[test]
    fn tail_deletion_detected_by_anchor() {
        let mut engine = HandEngine::new();
        engine.emergency_stop(1000, "feng").expect("stop");
        engine.reset_stop(1001, "feng").expect("reset");
        assert!(engine.verify_audit());
        let (anchor_len, anchor_head) = engine.audit_anchor();
        let entries = engine.audit().entries().to_vec();
        // Intact restore verifies.
        let intact = HandEngine::restore(
            AuditLog::from_entries(entries.clone()),
            anchor_len,
            anchor_head,
            false,
        );
        assert!(intact.verify_audit());
        // Tail-truncated log still chains, but anchor catches it.
        let truncated = HandEngine::restore(
            AuditLog::from_entries(entries[..entries.len() - 1].to_vec()),
            anchor_len,
            anchor_head,
            false,
        );
        assert!(truncated.audit().verify().is_ok());
        assert!(!truncated.verify_audit());
    }

    struct BadReportExecutor;
    impl Executor for BadReportExecutor {
        fn execute(&mut self, _cmd: &Command) -> Result<String, HandError> {
            Ok("bad\nreport".to_string())
        }
    }

    #[test]
    fn executed_but_audit_failed_is_error_not_success() {
        let mut engine = HandEngine::new();
        let mut exec = BadReportExecutor;
        let c = cmd(Target::own_app(), Risk::Normal, true);
        assert!(matches!(
            engine.submit(1000, &c, &mut exec),
            Err(HandError::AuditFailed(_))
        ));
        assert!(engine.audit_degraded());
    }

    struct TimeoutExecutor;
    impl Executor for TimeoutExecutor {
        fn execute(&mut self, _cmd: &Command) -> Result<String, HandError> {
            Err(HandError::Timeout {
                timeout_ms: 5_000,
                elapsed_ms: 5_001,
            })
        }
    }

    fn restore_from(engine: &HandEngine) -> HandEngine {
        let (anchor_len, anchor_head) = engine.audit_anchor();
        HandEngine::restore(
            AuditLog::from_entries(engine.audit().entries().to_vec()),
            anchor_len,
            anchor_head,
            engine.is_stopped(),
        )
    }

    #[test]
    fn restore_recovers_executed_dedup() {
        let mut engine = HandEngine::new();
        let c = cmd(Target::own_app(), Risk::Normal, true);
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert!(matches!(
            engine.submit(1000, &c, &mut exec),
            Ok(Outcome::Executed(_))
        ));
        let mut restored = restore_from(&engine);
        assert_eq!(restored.executed_ids(), vec!["cmd-1".to_string()]);
        let mut exec2 = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            restored.submit(1001, &c, &mut exec2),
            Ok(Outcome::Denied(DenyReason::DuplicateCommand))
        );
        assert_eq!(exec2.calls, 0);
    }

    #[test]
    fn timeout_is_never_retryable_even_after_restore() {
        let mut engine = HandEngine::new();
        let c = cmd(Target::own_app(), Risk::Normal, true);
        assert!(matches!(
            engine.submit(1000, &c, &mut TimeoutExecutor),
            Err(HandError::Timeout { .. })
        ));
        // Same engine: retry denied, executor not called again.
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert_eq!(
            engine.submit(1001, &c, &mut exec),
            Ok(Outcome::Denied(DenyReason::DuplicateCommand))
        );
        assert_eq!(exec.calls, 0);
        // After restart/restore: still deduped.
        let mut restored = restore_from(&engine);
        assert_eq!(restored.executed_ids(), vec!["cmd-1".to_string()]);
        assert_eq!(
            restored.submit(1002, &c, &mut exec),
            Ok(Outcome::Denied(DenyReason::DuplicateCommand))
        );
        assert_eq!(exec.calls, 0);
    }

    #[test]
    fn plain_executor_failure_retryable_after_restore() {
        let mut engine = HandEngine::new();
        let c = cmd(Target::own_app(), Risk::Normal, true);
        let mut failing = MockExecutor {
            calls: 0,
            fail: true,
        };
        assert!(matches!(
            engine.submit(1000, &c, &mut failing),
            Err(HandError::ExecutorFailed(_))
        ));
        let mut restored = restore_from(&engine);
        assert!(restored.executed_ids().is_empty());
        let mut exec = MockExecutor {
            calls: 0,
            fail: false,
        };
        assert!(matches!(
            restored.submit(1001, &c, &mut exec),
            Ok(Outcome::Executed(_))
        ));
        assert_eq!(exec.calls, 1);
    }
}
