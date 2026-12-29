# wc-bindings — FFI shell preparation

UniFFI boundary between the Rust core and the Android (Kotlin) / iOS
(Swift) shells. This crate is preparation only: it lives in the rust-lab
sandbox and is not yet linked into either app shell.

## Exported surface

- `CoreHandle` (UniFFI object): `new()`, `handle_id()`, `state()`,
  `is_closed()`, `close()`, `health_check()`, `echo_task_state_checked(i32)`,
  `validate_task_transition(kind, from, action)`,
  `is_terminal_task_state(state)`.
  Lifecycle is mutex-serialized; a second `close()` returns
  `BindingError::AlreadyClosed`, use after close returns `HandleClosed`.
- `TaskState`, `TaskKind`, `HandleState`, `BindingErrorCode` enums with
  stable `i32` wire values (append-only; never renumber — generated
  bindings bake the numbers in).
- `BindingError` structured UniFFI error with `code()` / `code_i32()`.

### Core-backed task validation

`validate_task_transition` and `is_terminal_task_state` delegate to
`wc-task-core`, the single source of truth for the transition table;
this crate only maps wire values to and from the core types.
`validate_task_transition(kind, from, action)` takes `from = None` for
task creation (the `start_task` row) and returns the resulting state,
or `BindingError::InvalidTransition` (code 7, appended) for an illegal
(kind, from, action) triple. It validates only — it does not mutate
any task.

`TaskState` wire values: the original shell vocabulary keeps 0-4
(`Pending`, `Running`, `Succeeded`, `Failed`, `Cancelled`); the
`wc-task-core` states without a shell counterpart were appended as
5-10 (`Queued`, `Claimed`, `Reviewing`, `Approved`, `NeedsDecision`,
`Done`), with `Cancelled` (4) shared by both vocabularies. The legacy
variants have no core counterpart, so core-backed calls reject them
with `BindingError::InvalidTaskState` instead of guessing a mapping.
`TaskKind` mirrors the core kinds one-to-one (`Work` 0, `Review` 1,
`Pack` 2).

## Crate types

`crate-type = ["cdylib", "staticlib", "rlib"]`:

| Type | Consumer |
| --- | --- |
| `cdylib` | Android `.so`, loaded by the generated Kotlin/JNA bindings |
| `staticlib` | iOS `.a`, linked into an XCFramework for the Swift bindings |
| `rlib` | Host `cargo test` / clippy and Rust consumers |

## Generating Kotlin / Swift bindings

Proc-macro scaffolding (`uniffi::setup_scaffolding!()`) embeds the
component metadata in the built library; generation reads it back in
library mode. Package/module names come from `uniffi.toml`
(Kotlin `com.wherevercode.bindings`, Swift module `WhereverCodeBindings`).

From the workspace root:

```sh
bash crates/wc-bindings/scripts/generate-bindings.sh
# -> target/bindings/kotlin, target/bindings/swift
```

Or step by step:

```sh
cargo build -p wc-bindings
cargo run -p wc-bindings --features bindgen --bin uniffi-bindgen -- \
  target/debug/libwc_bindings.so kotlin target/bindings/kotlin \
  crates/wc-bindings/uniffi.toml
```

The `bindgen` feature is off by default so shell builds do not compile
the bindgen dependency tree into the shipped library.

## Shell integration (not yet done)

- Android: cross-compile the `cdylib` per ABI (`aarch64-linux-android`,
  etc.), place the `.so` files under `jniLibs/<abi>/`, add the generated
  Kotlin sources plus the JNA dependency, then call `CoreHandle()`.
- iOS: cross-compile the `staticlib` for device + simulator targets,
  package with `xcodebuild -create-xcframework` together with the
  generated Swift sources and the FFI header/module map, then link the
  XCFramework into the app target.

## Verification status

- Host smoke tests: `tests/shell_smoke.rs` exercises the public surface
  in shell call order and `tests/core_surface.rs` covers the
  core-backed transition validation; run with
  `cargo test -p wc-bindings`.
- Binding generation from a host-built library: verified by
  `scripts/generate-bindings.sh` (Kotlin + Swift output non-empty) for
  the original surface; regenerating bindings for the core-backed
  exports above is **NOT_RUN**.
- On-device Android/iOS shell integration: **NOT_RUN** — no shell build
  links this crate yet, and no cross-compiled artifact has been loaded
  on a device or simulator.
