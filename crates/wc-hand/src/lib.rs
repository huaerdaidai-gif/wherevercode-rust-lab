//! wc-hand: device-execution decision core (std only, no device IO).
//!
//! This crate owns the safety rules in front of any real executor:
//! command validation, the approval gate and the emergency-stop latch.
//! Shells supply an [`Executor`] for the actual tap/type/open calls;
//! every decision and outcome is written to a [`wc_audit::AuditLog`].
//!
//! Gate rules (owner criteria): actions inside our own app run
//! directly; dangerous actions in other apps need explicit user
//! confirmation; password fields are never collected or filled.

use std::fmt;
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
    Tap { x: u32, y: u32 },
    InputText { text: String },
    OpenApp { package: String },
    Screenshot,
    /// A labelled control activation, e.g. a button by its text.
    ActivateControl { label: String },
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
#[derive(Debug, Default)]
pub struct HandEngine {
    stopped: bool,
    audit: AuditLog,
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

    pub fn emergency_stop(&mut self, at_ms: i64, actor: &str) -> Result<(), HandError> {
        self.stopped = true;
        self.record(at_ms, actor, "emergency_stop", "hand", "latch set")
    }

    pub fn reset_stop(&mut self, at_ms: i64, actor: &str) -> Result<(), HandError> {
        self.stopped = false;
        self.record(at_ms, actor, "emergency_stop_reset", "hand", "latch cleared")
    }

    fn record(
        &mut self,
        at_ms: i64,
        actor: &str,
        kind: &str,
        subject: &str,
        detail: &str,
    ) -> Result<(), HandError> {
        self.audit
            .append(at_ms, actor, kind, subject, detail)
            .map(|_| ())
            .map_err(|e| HandError::AuditFailed(e.to_string()))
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
                self.record(at_ms, &cmd.actor, "hand_allowed", &cmd.id, "gate allow")?;
                match executor.execute(cmd) {
                    Ok(report) => {
                        self.record(at_ms, &cmd.actor, "hand_executed", &cmd.id, "ok")?;
                        Ok(Outcome::Executed(report))
                    }
                    Err(err) => {
                        // Executor errors surface, never swallowed; the
                        // failure itself is audited best-effort.
                        let _ = self.record(
                            at_ms,
                            &cmd.actor,
                            "hand_failed",
                            &cmd.id,
                            &err.to_string(),
                        );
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
        let mut exec = MockExecutor { calls: 0, fail: false };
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
        assert!(engine.audit().verify_chain());
    }

    #[test]
    fn invalid_commands_denied_and_never_executed() {
        let mut engine = HandEngine::new();
        let mut exec = MockExecutor { calls: 0, fail: false };
        let mut c = cmd(Target::own_app(), Risk::Normal, true);
        c.action = Action::Tap { x: MAX_COORD + 1, y: 0 };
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
        let mut exec = MockExecutor { calls: 0, fail: true };
        let c = cmd(Target::own_app(), Risk::Normal, true);
        assert_eq!(
            engine.submit(1000, &c, &mut exec),
            Err(HandError::ExecutorFailed("device offline".to_string()))
        );
        assert_eq!(engine.audit().by_kind("hand_failed").count(), 1);
        assert!(engine.audit().verify_chain());
    }
}
