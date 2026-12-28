//! Thin, dependency-free FFI boundary for the Android and iOS shells.
//!
//! The public surface deliberately uses primitives, owned strings, and small
//! enums so it can be exposed through UniFFI without leaking Rust internals.
//! The handle is an explicit lifecycle boundary: callers must not use it after
//! [`CoreHandle::close`] succeeds.
//!
//! SPDX-License-Identifier: Apache-2.0

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

/// Task state values shared by both mobile shells.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingErrorCode {
    Ok = 0,
    InvalidArgument = 1,
    InvalidTaskState = 2,
    InvalidHandle = 3,
    HandleClosed = 4,
    AlreadyClosed = 5,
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
            _ => Err(BindingError::InvalidArgument),
        }
    }

    pub fn to_i32(self) -> i32 {
        self as i32
    }
}

/// Structured error enum suitable for a UniFFI `error` declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingError {
    InvalidArgument,
    InvalidTaskState,
    InvalidHandle,
    HandleClosed,
    AlreadyClosed,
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
        };
        f.write_str(message)
    }
}

impl std::error::Error for BindingError {}

/// State of a [`CoreHandle`] at the FFI boundary.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleState {
    Active = 0,
    Closed = 1,
}

/// Opaque lifecycle-checked handle intended to be exposed as a UniFFI object.
///
/// `handle_id` is non-zero and stable for the lifetime of this object. The
/// atomic closed bit makes explicit shutdown safe when the two shell runtimes
/// race a final callback with teardown.
#[derive(Debug)]
pub struct CoreHandle {
    handle_id: u64,
    closed: AtomicBool,
}

impl Default for CoreHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreHandle {
    /// Construct a new active handle.
    pub fn new() -> Self {
        let handle_id = NEXT_HANDLE_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                Some(id.checked_add(1).unwrap_or(1))
            })
            .unwrap_or(1);
        Self {
            handle_id: if handle_id == 0 { 1 } else { handle_id },
            closed: AtomicBool::new(false),
        }
    }

    /// Return the non-zero opaque identifier used by shell-side diagnostics.
    pub fn handle_id(&self) -> u64 {
        self.handle_id
    }

    pub fn state(&self) -> HandleState {
        if self.closed.load(Ordering::Acquire) {
            HandleState::Closed
        } else {
            HandleState::Active
        }
    }

    pub fn is_closed(&self) -> bool {
        self.state() == HandleState::Closed
    }

    /// Explicitly invalidate the handle. A second close is reported rather
    /// than silently accepted, making double-dispose bugs visible to callers.
    pub fn close(&self) -> Result<(), BindingError> {
        self.closed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| BindingError::AlreadyClosed)
    }

    /// Validate that the object is usable before dispatching an FFI call.
    pub fn validate(&self) -> Result<(), BindingError> {
        if self.handle_id == 0 {
            return Err(BindingError::InvalidHandle);
        }
        if self.closed.load(Ordering::Acquire) {
            return Err(BindingError::HandleClosed);
        }
        Ok(())
    }

    /// Return a diagnostic string without requiring platform-specific types.
    pub fn health_check(&self) -> String {
        format!("wc-bindings v{}", env!("CARGO_PKG_VERSION"))
    }

    /// Lifecycle-checked health check for FFI callers.
    pub fn checked_health_check(&self) -> Result<String, BindingError> {
        self.validate()?;
        Ok(self.health_check())
    }

    /// Backwards-compatible string-error API retained for the initial shell.
    pub fn echo_task_state(&self, state: i32) -> Result<i32, String> {
        self.echo_task_state_checked(state)
            .map_err(|error| error.to_string())
    }

    /// Lifecycle-checked state echo with structured error mapping.
    pub fn echo_task_state_checked(&self, state: i32) -> Result<i32, BindingError> {
        self.validate()?;
        TaskState::try_from_i32(state).map(TaskState::to_i32)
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
        let handle = CoreHandle::new();
        assert_ne!(handle.handle_id(), 0);
        assert_eq!(handle.state(), HandleState::Active);
        assert!(!handle.is_closed());
        assert!(handle.validate().is_ok());
    }

    #[test]
    fn close_is_one_way_and_rejects_reuse() {
        let handle = CoreHandle::new();
        assert_eq!(handle.close(), Ok(()));
        assert_eq!(handle.state(), HandleState::Closed);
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
        let handle = CoreHandle::new();
        assert_eq!(handle.echo_task_state_checked(3), Ok(3));
        assert_eq!(handle.echo_task_state(4), Ok(4));
    }

    #[test]
    fn legacy_string_errors_remain_available() {
        assert!(TaskState::from_i32(-1)
            .expect_err("invalid discriminant")
            .contains("invalid task state"));
        assert!(CoreHandle::new()
            .echo_task_state(99)
            .expect_err("invalid discriminant")
            .contains("invalid task state"));
    }

    #[test]
    fn health_check_contains_name_and_version() {
        let handle = CoreHandle::new();
        let msg = handle.health_check();
        assert!(msg.contains("wc-bindings"));
        assert!(msg.contains(env!("CARGO_PKG_VERSION")));
    }
}
