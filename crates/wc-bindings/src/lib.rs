//! UniFFI FFI boundary for the Android and iOS shells.
//!
//! The public surface uses primitives, owned strings, and small enums so it
//! can be generated directly into Kotlin and Swift bindings. Handle methods
//! serialize lifecycle validation and use through one mutex-protected state.
//!
//! SPDX-License-Identifier: Apache-2.0

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

uniffi::setup_scaffolding!();

/// The next unallocated handle ID. Zero is a permanent exhausted sentinel.
static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

/// Task state values shared by both mobile shells.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TaskState {
    Pending = 0,
    Running = 1,
    Succeeded = 2,
    Failed = 3,
    Cancelled = 4,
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
            _ => Err(BindingError::InvalidTaskState),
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

    /// Return a diagnostic string without requiring platform-specific types.
    pub fn health_check(&self) -> String {
        format!("wc-bindings v{}", env!("CARGO_PKG_VERSION"))
    }

    /// Lifecycle-checked health check for FFI callers.
    pub fn checked_health_check(&self) -> Result<String, BindingError> {
        with_active(self, || self.health_check())
    }

    /// Lifecycle-checked state echo with structured error mapping.
    pub fn echo_task_state_checked(&self, state: i32) -> Result<i32, BindingError> {
        with_active(self, || {
            TaskState::try_from_i32(state).map(TaskState::to_i32)
        })?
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
        assert_eq!(
            handle.checked_health_check(),
            Err(BindingError::HandleClosed)
        );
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
        let msg = handle.health_check();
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
        assert_eq!(test_counter.load(Ordering::Acquire), 0);
    }
}
