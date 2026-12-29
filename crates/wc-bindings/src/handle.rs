//! Lifecycle-checked opaque handle exposed as a UniFFI object.
//!
//! SPDX-License-Identifier: Apache-2.0

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::error::BindingError;
use crate::task::{TaskKind, TaskState};

/// The next unallocated handle ID. Zero is a permanent exhausted sentinel.
static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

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

pub(crate) fn allocate_id_from(next_id: &AtomicU64) -> Result<u64, BindingError> {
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
