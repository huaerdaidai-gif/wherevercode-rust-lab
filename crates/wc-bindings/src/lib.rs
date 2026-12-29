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

uniffi::setup_scaffolding!();

mod error;
mod handle;
mod task;

pub use error::{BindingError, BindingErrorCode};
pub use handle::{CoreHandle, HandleState};
pub use task::{TaskKind, TaskState};

#[cfg(test)]
mod tests;
