# WhereverCode Rust Lab

Sandbox for rewriting [WhereverCode](https://github.com/huaerdaidai-gif/wherevercode-agent) in Rust.

One Rust core for Android, iOS, macOS, Windows and Linux. Native shells
only where the OS requires them; no business logic in the shell.

## Crates

| Crate | What | Status |
|---|---|---|
| `wc-task-core` | Task state machine | ✅ 9 tests, merged |

## Build

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

CI runs both on Linux, macOS and Windows.

## Next

UniFFI bindings for Android/iOS, async/lifecycle probe.

Contracts come from the main repo (`contracts/task-dispatch/`);
hashes in `contracts/CONTRACT_HASHES.txt`. Public material only.

Apache-2.0
