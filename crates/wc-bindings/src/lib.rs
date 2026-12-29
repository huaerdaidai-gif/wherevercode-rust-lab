//! UniFFI FFI boundary for the Android and iOS shells.
//!
//! The public surface uses primitives, owned strings, and small enums so it
//! can be generated directly into Kotlin and Swift bindings. Handle methods
//! serialize lifecycle validation and use through one mutex-protected state.
//!
//! Task-state validation delegates to `wc-task-core`, which is the single
//! source of truth for the transition table; this crate only maps wire
//! values to and from the core types and never re-implements the rules.
//!
//! SPDX-License-Identifier: Apache-2.0

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

uniffi::setup_scaffolding!();

/// The next unallocated handle ID. Zero is a permanent exhausted sentinel.
static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

/// Task state values shared by both mobile shells.
///
/// Wire values are append-only and never renumbered. `Pending` through
/// `Cancelled` (0-4) are the original shell vocabulary and keep their
/// numbers; the `wc-task-core` states that had no shell counterpart were
/// appended as 5-10 so every core state round-trips losslessly.
/// `Cancelled` (4) is the one value both vocabularies share.
///
/// The legacy variants `Pending`, `Running`, `Succeeded`, and `Failed`
/// have no `wc-task-core` counterpart: converting them to a core state is
/// an error rather than a guessed mapping, so core-backed calls must use
/// the appended variants (or `Cancelled`).
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TaskState {
    Pending = 0,
    Running = 1,
    Succeeded = 2,
    Failed = 3,
    Cancelled = 4,
    /// `wc-task-core` `State::Queued`.
    Queued = 5,
    /// `wc-task-core` `State::Claimed`.
    Claimed = 6,
    /// `wc-task-core` `State::Reviewing`.
    Reviewing = 7,
    /// `wc-task-core` `State::Approved`.
    Approved = 8,
    /// `wc-task-core` `State::NeedsDecision`.
    NeedsDecision = 9,
    /// `wc-task-core` `State::Done`.
    Done = 10,
}

impl TaskState {
    /// Return the stable wire representation used at the FFI boundary.
    pub fn to_i32(self) -> i32 {
        self as i32
    }

    /// Parse a wire value into a validated task state.
    pub fn from_i32(v: i32) -> Result<Self, String> {
        Self::try_from_i32(v).map_err(|error| error.to_string())
    }

    /// Parse a wire value while preserving the structured error code.
    pub fn try_from_i32(v: i32) -> Result<Self, BindingError> {
        match v {
            0 => Ok(Self::Pending),
            1 => Ok(Self::Running),
            2 => Ok(Self::Succeeded),
            3 => Ok(Self::Failed),
            4 => Ok(Self::Cancelled),
            5 => Ok(Self::Queued),
            6 => Ok(Self::Claimed),
            7 => Ok(Self::Reviewing),
            8 => Ok(Self::Approved),
            9 => Ok(Self::NeedsDecision),
            10 => Ok(Self::Done),
            _ => Err(BindingError::InvalidTaskState),
        }
    }

    /// Convert to the `wc-task-core` state, the source of truth for task
    /// semantics. Legacy shell variants without a core counterpart return
    /// [`BindingError::InvalidTaskState`] instead of a guessed mapping.
    pub fn to_core(self) -> Result<wc_task_core::State, BindingError> {
        wc_task_core::State::try_from(self)
    }
}

impl From<wc_task_core::State> for TaskState {
    fn from(state: wc_task_core::State) -> Self {
        match state {
            wc_task_core::State::Queued => Self::Queued,
            wc_task_core::State::Claimed => Self::Claimed,
            wc_task_core::State::Reviewing => Self::Reviewing,
            wc_task_core::State::Approved => Self::Approved,
            wc_task_core::State::NeedsDecision => Self::NeedsDecision,
            wc_task_core::State::Done => Self::Done,
            wc_task_core::State::Cancelled => Self::Cancelled,
        }
    }
}

impl TryFrom<TaskState> for wc_task_core::State {
    type Error = BindingError;

    fn try_from(state: TaskState) -> Result<Self, BindingError> {
        match state {
            TaskState::Queued => Ok(Self::Queued),
            TaskState::Claimed => Ok(Self::Claimed),
            TaskState::Reviewing => Ok(Self::Reviewing),
            TaskState::Approved => Ok(Self::Approved),
            TaskState::NeedsDecision => Ok(Self::NeedsDecision),
            TaskState::Done => Ok(Self::Done),
            TaskState::Cancelled => Ok(Self::Cancelled),
            TaskState::Pending | TaskState::Running | TaskState::Succeeded | TaskState::Failed => {
                Err(BindingError::InvalidTaskState)
            }
        }
    }
}

/// Task kind values shared by both mobile shells, mirroring
/// `wc-task-core` `Kind` one-to-one. Wire values are append-only.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TaskKind {
    Work = 0,
    Review = 1,
    Pack = 2,
}

impl TaskKind {
    /// Return the stable wire representation used at the FFI boundary.
    pub fn to_i32(self) -> i32 {
        self as i32
    }

    /// Parse a wire value while preserving the structured error code.
    pub fn try_from_i32(v: i32) -> Result<Self, BindingError> {
        match v {
            0 => Ok(Self::Work),
            1 => Ok(Self::Review),
            2 => Ok(Self::Pack),
            _ => Err(BindingError::InvalidArgument),
        }
    }
}

impl From<wc_task_core::Kind> for TaskKind {
    fn from(kind: wc_task_core::Kind) -> Self {
        match kind {
            wc_task_core::Kind::Work => Self::Work,
            wc_task_core::Kind::Review => Self::Review,
            wc_task_core::Kind::Pack => Self::Pack,
        }
    }
}

impl From<TaskKind> for wc_task_core::Kind {
    fn from(kind: TaskKind) -> Self {
        match kind {
            TaskKind::Work => Self::Work,
            TaskKind::Review => Self::Review,
            TaskKind::Pack => Self::Pack,
        }
    }
}

/// Stable error categories exposed to both mobile clients.
///
/// Numeric values are part of the cross-language contract; append new values
/// rather than renumbering existing ones.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BindingErrorCode {
    Ok = 0,
    InvalidArgument = 1,
    InvalidTaskState = 2,
    InvalidHandle = 3,
    HandleClosed = 4,
    AlreadyClosed = 5,
    HandleIdExhausted = 6,
    InvalidTransition = 7,
}

impl BindingErrorCode {
    /// Convert a stable wire code back to an enum.
    pub fn from_i32(value: i32) -> Result<Self, BindingError> {
        match value {
            0 => Ok(Self::Ok),
            1 => Ok(Self::InvalidArgument),
            2 => Ok(Self::InvalidTaskState),
            3 => Ok(Self::InvalidHandle),
            4 => Ok(Self::HandleClosed),
            5 => Ok(Self::AlreadyClosed),
            6 => Ok(Self::HandleIdExhausted),
            7 => Ok(Self::InvalidTransition),
            _ => Err(BindingError::InvalidArgument),
        }
    }

    pub fn to_i32(self) -> i32 {
        self as i32
    }
}

/// Structured error enum exported as a UniFFI error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
pub enum BindingError {
    InvalidArgument,
    InvalidTaskState,
    InvalidHandle,
    HandleClosed,
    AlreadyClosed,
    HandleIdExhausted,
    /// The (kind, from, action) triple is not a legal `wc-task-core`
    /// transition row.
    InvalidTransition,
}

impl BindingError {
    /// Stable numeric mapping for languages that prefer integer errors.
    pub fn code(self) -> BindingErrorCode {
        match self {
            Self::InvalidArgument => BindingErrorCode::InvalidArgument,
            Self::InvalidTaskState => BindingErrorCode::InvalidTaskState,
            Self::InvalidHandle => BindingErrorCode::InvalidHandle,
            Self::HandleClosed => BindingErrorCode::HandleClosed,
            Self::AlreadyClosed => BindingErrorCode::AlreadyClosed,
            Self::HandleIdExhausted => BindingErrorCode::HandleIdExhausted,
            Self::InvalidTransition => BindingErrorCode::InvalidTransition,
        }
    }

    pub fn code_i32(self) -> i32 {
        self.code().to_i32()
    }
}

impl fmt::Display for BindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidArgument => "invalid argument",
            Self::InvalidTaskState => "invalid task state discriminant",
            Self::InvalidHandle => "invalid handle",
            Self::HandleClosed => "handle is closed",
            Self::AlreadyClosed => "handle was already closed",
            Self::HandleIdExhausted => "handle id space exhausted",
            Self::InvalidTransition => "illegal task state transition",
        };
        f.write_str(message)
    }
}

impl std::error::Error for BindingError {}

/// State of a [`CoreHandle`] at the FFI boundary.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum HandleState {
    Active = 0,
    Closed = 1,
}

#[derive(Debug)]
struct Lifecycle {
    handle_id: u64,
    closed: bool,
}

/// Opaque lifecycle-checked handle exposed as a UniFFI object.
///
/// All state observations and transitions use the same mutex. Therefore a
/// successful operation cannot validate an active handle and then race with
/// `close()` before it performs its operation.
#[derive(Debug, uniffi::Object)]
pub struct CoreHandle {
    lifecycle: Mutex<Lifecycle>,
}

fn allocate_id_from(next_id: &AtomicU64) -> Result<u64, BindingError> {
    loop {
        let current = next_id.load(Ordering::Acquire);
        if current == 0 {
            return Err(BindingError::HandleIdExhausted);
        }
        let next = if current == u64::MAX { 0 } else { current + 1 };
        match next_id.compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Ok(current),
            Err(_) => continue,
        }
    }
}

fn allocate_id() -> Result<u64, BindingError> {
    allocate_id_from(&NEXT_HANDLE_ID)
}

fn lock_lifecycle(
    handle: &CoreHandle,
) -> Result<std::sync::MutexGuard<'_, Lifecycle>, BindingError> {
    handle
        .lifecycle
        .lock()
        .map_err(|_| BindingError::InvalidHandle)
}

fn with_active<T>(handle: &CoreHandle, operation: impl FnOnce() -> T) -> Result<T, BindingError> {
    let lifecycle = lock_lifecycle(handle)?;
    if lifecycle.handle_id == 0 {
        return Err(BindingError::InvalidHandle);
    }
    if lifecycle.closed {
        return Err(BindingError::HandleClosed);
    }
    Ok(operation())
}

#[uniffi::export]
impl CoreHandle {
    /// Construct an active handle. ID exhaustion is returned to the FFI caller
    /// instead of panicking or wrapping to an already-issued ID.
    #[uniffi::constructor]
    pub fn new() -> Result<Self, BindingError> {
        allocate_id().map(|handle_id| Self {
            lifecycle: Mutex::new(Lifecycle {
                handle_id,
                closed: false,
            }),
        })
    }

    /// Return the non-zero opaque identifier used by shell-side diagnostics.
    pub fn handle_id(&self) -> Result<u64, BindingError> {
        let lifecycle = lock_lifecycle(self)?;
        if lifecycle.handle_id == 0 {
            return Err(BindingError::InvalidHandle);
        }
        Ok(lifecycle.handle_id)
    }

    pub fn state(&self) -> Result<HandleState, BindingError> {
        let lifecycle = lock_lifecycle(self)?;
        Ok(if lifecycle.closed {
            HandleState::Closed
        } else {
            HandleState::Active
        })
    }

    pub fn is_closed(&self) -> Result<bool, BindingError> {
        Ok(self.state()? == HandleState::Closed)
    }

    /// Explicitly invalidate the handle. A second close is reported rather
    /// than silently accepted, making double-dispose bugs visible to callers.
    pub fn close(&self) -> Result<(), BindingError> {
        let mut lifecycle = lock_lifecycle(self)?;
        if lifecycle.handle_id == 0 {
            return Err(BindingError::InvalidHandle);
        }
        if lifecycle.closed {
            return Err(BindingError::AlreadyClosed);
        }
        lifecycle.closed = true;
        Ok(())
    }

    /// Return a diagnostic string only while the handle is active.
    pub fn health_check(&self) -> Result<String, BindingError> {
        with_active(self, || {
            format!("wc-bindings v{}", env!("CARGO_PKG_VERSION"))
        })
    }

    /// Lifecycle-checked state echo with structured error mapping.
    pub fn echo_task_state_checked(&self, state: i32) -> Result<i32, BindingError> {
        with_active(self, || {
            TaskState::try_from_i32(state).map(TaskState::to_i32)
        })?
    }

    /// Validate one task state transition against the `wc-task-core`
    /// transition table and return the resulting state.
    ///
    /// `from` is `None` for task creation (the `start_task` row) and a
    /// core-backed [`TaskState`] otherwise; legacy shell variants without
    /// a core counterpart return [`BindingError::InvalidTaskState`]. An
    /// illegal (kind, from, action) triple returns
    /// [`BindingError::InvalidTransition`]. This only validates: it does
    /// not mutate any task, so callers apply the returned state through
    /// their own storage path.
    pub fn validate_task_transition(
        &self,
        kind: TaskKind,
        from: Option<TaskState>,
        action: String,
    ) -> Result<TaskState, BindingError> {
        with_active(self, || {
            let from = from.map(TaskState::to_core).transpose()?;
            wc_task_core::transition(kind.into(), from, &action)
                .map(TaskState::from)
                .ok_or(BindingError::InvalidTransition)
        })?
    }

    /// Report whether a core-backed task state is terminal, per
    /// `wc-task-core`. Legacy shell variants without a core counterpart
    /// return [`BindingError::InvalidTaskState`].
    pub fn is_terminal_task_state(&self, state: TaskState) -> Result<bool, BindingError> {
        with_active(self, || state.to_core().map(wc_task_core::is_terminal))?
    }
}

impl CoreHandle {
    pub fn validate(&self) -> Result<(), BindingError> {
        let lifecycle = lock_lifecycle(self)?;
        if lifecycle.handle_id == 0 {
            return Err(BindingError::InvalidHandle);
        }
        if lifecycle.closed {
            return Err(BindingError::HandleClosed);
        }
        Ok(())
    }

    pub fn echo_task_state(&self, state: i32) -> Result<i32, String> {
        self.echo_task_state_checked(state)
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_wire_values_round_trip() {
        for value in 0..=4 {
            let state = TaskState::try_from_i32(value).expect("valid discriminant");
            assert_eq!(state.to_i32(), value);
        }
    }

    #[test]
    fn invalid_state_maps_to_stable_error_code() {
        let error = TaskState::try_from_i32(42).expect_err("invalid discriminant");
        assert_eq!(error, BindingError::InvalidTaskState);
        assert_eq!(error.code_i32(), 2);
        assert_eq!(
            BindingErrorCode::from_i32(2),
            Ok(BindingErrorCode::InvalidTaskState)
        );
    }

    #[test]
    fn new_handle_is_active_and_non_zero() {
        let handle = CoreHandle::new().expect("id available");
        assert_ne!(handle.handle_id().expect("valid handle"), 0);
        assert_eq!(handle.state(), Ok(HandleState::Active));
        assert_eq!(handle.is_closed(), Ok(false));
        assert!(handle.validate().is_ok());
    }

    #[test]
    fn close_is_one_way_and_rejects_reuse() {
        let handle = CoreHandle::new().expect("id available");
        assert_eq!(handle.close(), Ok(()));
        assert_eq!(handle.state(), Ok(HandleState::Closed));
        assert_eq!(handle.close(), Err(BindingError::AlreadyClosed));
        assert_eq!(handle.validate(), Err(BindingError::HandleClosed));
        assert_eq!(handle.health_check(), Err(BindingError::HandleClosed));
        assert_eq!(
            handle.echo_task_state_checked(0),
            Err(BindingError::HandleClosed)
        );
    }

    #[test]
    fn valid_checked_call_preserves_wire_value() {
        let handle = CoreHandle::new().expect("id available");
        assert_eq!(handle.echo_task_state_checked(3), Ok(3));
        assert_eq!(handle.echo_task_state(4), Ok(4));
    }

    #[test]
    fn legacy_string_errors_remain_available() {
        assert!(TaskState::from_i32(-1)
            .expect_err("invalid discriminant")
            .contains("invalid task state"));
        assert!(CoreHandle::new()
            .expect("id available")
            .echo_task_state(99)
            .expect_err("invalid discriminant")
            .contains("invalid task state"));
    }

    #[test]
    fn health_check_contains_name_and_version() {
        let handle = CoreHandle::new().expect("id available");
        let msg = handle.health_check().expect("active handle");
        assert!(msg.contains("wc-bindings"));
        assert!(msg.contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn id_allocator_enters_permanent_exhaustion_without_reuse() {
        let test_counter = AtomicU64::new(u64::MAX);
        let last = allocate_id_from(&test_counter).expect("maximum id is still allocatable");
        assert_eq!(last, u64::MAX);
        assert!(matches!(
            allocate_id_from(&test_counter),
            Err(BindingError::HandleIdExhausted)
        ));
        assert!(matches!(
            allocate_id_from(&test_counter),
            Err(BindingError::HandleIdExhausted)
        ));
        assert_eq!(test_counter.load(Ordering::Acquire), 0);
    }

    #[test]
    fn core_states_round_trip_with_appended_wire_values() {
        // Legacy values 0-4 are frozen; core states appended at 5-10,
        // with Cancelled shared at 4.
        let cases = [
            (wc_task_core::State::Queued, TaskState::Queued, 5),
            (wc_task_core::State::Claimed, TaskState::Claimed, 6),
            (wc_task_core::State::Reviewing, TaskState::Reviewing, 7),
            (wc_task_core::State::Approved, TaskState::Approved, 8),
            (
                wc_task_core::State::NeedsDecision,
                TaskState::NeedsDecision,
                9,
            ),
            (wc_task_core::State::Done, TaskState::Done, 10),
            (wc_task_core::State::Cancelled, TaskState::Cancelled, 4),
        ];
        for (core, shell, wire) in cases {
            assert_eq!(TaskState::from(core), shell);
            assert_eq!(shell.to_i32(), wire);
            assert_eq!(TaskState::try_from_i32(wire), Ok(shell));
            assert_eq!(shell.to_core(), Ok(core));
            assert_eq!(wc_task_core::State::try_from(shell), Ok(core));
        }
        assert_eq!(
            TaskState::try_from_i32(11),
            Err(BindingError::InvalidTaskState)
        );
    }

    #[test]
    fn legacy_states_have_no_core_counterpart() {
        for legacy in [
            TaskState::Pending,
            TaskState::Running,
            TaskState::Succeeded,
            TaskState::Failed,
        ] {
            assert_eq!(legacy.to_core(), Err(BindingError::InvalidTaskState));
        }
        // Legacy wire values themselves are unchanged.
        assert_eq!(TaskState::Pending.to_i32(), 0);
        assert_eq!(TaskState::Running.to_i32(), 1);
        assert_eq!(TaskState::Succeeded.to_i32(), 2);
        assert_eq!(TaskState::Failed.to_i32(), 3);
    }

    #[test]
    fn task_kinds_round_trip_with_stable_wire_values() {
        let cases = [
            (wc_task_core::Kind::Work, TaskKind::Work, 0),
            (wc_task_core::Kind::Review, TaskKind::Review, 1),
            (wc_task_core::Kind::Pack, TaskKind::Pack, 2),
        ];
        for (core, shell, wire) in cases {
            assert_eq!(TaskKind::from(core), shell);
            assert_eq!(wc_task_core::Kind::from(shell), core);
            assert_eq!(shell.to_i32(), wire);
            assert_eq!(TaskKind::try_from_i32(wire), Ok(shell));
        }
        assert_eq!(
            TaskKind::try_from_i32(3),
            Err(BindingError::InvalidArgument)
        );
    }

    #[test]
    fn legal_transitions_delegate_to_core() {
        let handle = CoreHandle::new().expect("id available");
        // Creation row: only work tasks start into Queued.
        assert_eq!(
            handle.validate_task_transition(TaskKind::Work, None, "start_task".into()),
            Ok(TaskState::Queued)
        );
        assert_eq!(
            handle.validate_task_transition(
                TaskKind::Work,
                Some(TaskState::Queued),
                "claim_task".into()
            ),
            Ok(TaskState::Claimed)
        );
        assert_eq!(
            handle.validate_task_transition(
                TaskKind::Work,
                Some(TaskState::Claimed),
                "submit_result (work, no reviewer)".into()
            ),
            Ok(TaskState::NeedsDecision)
        );
        assert_eq!(
            handle.validate_task_transition(
                TaskKind::Work,
                Some(TaskState::NeedsDecision),
                "decide_task done".into()
            ),
            Ok(TaskState::Done)
        );
        // Kind-specific rows keep their core meaning across the boundary.
        assert_eq!(
            handle.validate_task_transition(
                TaskKind::Review,
                Some(TaskState::Claimed),
                "release_task".into()
            ),
            Ok(TaskState::Cancelled)
        );
    }

    #[test]
    fn illegal_transitions_return_structured_error() {
        let handle = CoreHandle::new().expect("id available");
        for (kind, from, action) in [
            (TaskKind::Review, None, "start_task"),
            (TaskKind::Work, Some(TaskState::Queued), "decide_task done"),
            (TaskKind::Work, Some(TaskState::Done), "claim_task"),
            (TaskKind::Pack, Some(TaskState::Queued), "no_such_action"),
        ] {
            let error = handle
                .validate_task_transition(kind, from, action.into())
                .expect_err("illegal transition");
            assert_eq!(error, BindingError::InvalidTransition);
            assert_eq!(error.code_i32(), 7);
        }
        assert_eq!(
            BindingErrorCode::from_i32(7),
            Ok(BindingErrorCode::InvalidTransition)
        );
        assert_eq!(
            BindingErrorCode::from_i32(8),
            Err(BindingError::InvalidArgument)
        );
        // Legacy shell states are rejected before the core table is read.
        assert_eq!(
            handle.validate_task_transition(
                TaskKind::Work,
                Some(TaskState::Pending),
                "claim_task".into()
            ),
            Err(BindingError::InvalidTaskState)
        );
    }

    #[test]
    fn terminal_check_delegates_to_core() {
        let handle = CoreHandle::new().expect("id available");
        for state in [TaskState::Approved, TaskState::Done, TaskState::Cancelled] {
            assert_eq!(handle.is_terminal_task_state(state), Ok(true));
        }
        for state in [
            TaskState::Queued,
            TaskState::Claimed,
            TaskState::Reviewing,
            TaskState::NeedsDecision,
        ] {
            assert_eq!(handle.is_terminal_task_state(state), Ok(false));
        }
        assert_eq!(
            handle.is_terminal_task_state(TaskState::Failed),
            Err(BindingError::InvalidTaskState)
        );
    }

    #[test]
    fn core_calls_reject_closed_handle() {
        let handle = CoreHandle::new().expect("id available");
        assert_eq!(handle.close(), Ok(()));
        assert_eq!(
            handle.validate_task_transition(
                TaskKind::Work,
                Some(TaskState::Queued),
                "claim_task".into()
            ),
            Err(BindingError::HandleClosed)
        );
        assert_eq!(
            handle.is_terminal_task_state(TaskState::Done),
            Err(BindingError::HandleClosed)
        );
    }
}
