// Minimal iOS shell call sequence for the generated wc-bindings Swift
// bindings (module WhereverCodeBindings, from uniffi.toml).
//
// This file lives in rust-lab as the shell-side contract example. CI
// parse-checks it with `swiftc -parse` only; it is not type-checked
// against the generated module, not linked into an app target, and
// has never loaded the staticlib on a device or simulator: real
// shell compile/link and on-device loading are NOT_RUN. To use it in
// the iOS shell, link WhereverCodeBindings.xcframework plus the
// generated Swift sources into the app target (see the crate README).
//
// SPDX-License-Identifier: Apache-2.0
import WhereverCodeBindings

/// Construct, use, and close one handle. Every call throws the
/// generated `BindingError`; nothing here catches it, so a closed or
/// invalid handle fails the caller closed instead of silently
/// continuing.
func coreHandleSmoke() throws -> String {
    let handle = try CoreHandle()
    defer {
        // Explicit close invalidates the handle; a second close throws
        // BindingError.AlreadyClosed rather than being silently accepted.
        try? handle.close()
    }
    precondition(try handle.handleId() != 0, "handle id must be non-zero")
    precondition(try handle.state() == .active, "new handle must be active")
    let health = try handle.healthCheck()
    precondition(health.contains("wc-bindings"), "unexpected health: \(health)")
    let queued = try handle.queuedTask(kind: .work)
    precondition(queued.state == .queued, "fresh task must be queued")
    precondition(try handle.isTerminalTaskState(state: .done), "done must be terminal")
    return health
}
