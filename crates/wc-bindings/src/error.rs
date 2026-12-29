//! Structured error types exported across the FFI boundary.
//!
//! SPDX-License-Identifier: Apache-2.0

use std::fmt;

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
