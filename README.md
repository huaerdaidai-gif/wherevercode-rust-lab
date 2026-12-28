# WhereverCode Rust Lab

Sandbox for rewriting [WhereverCode](https://github.com/huaerdaidai-gif/wherevercode-agent) in Rust.
The product repo stays untouched until a module proves itself here.

## Principle

**Rust everywhere it can go; native shell only where the OS forces it.**

- One Rust core shared by Android, iOS, macOS, Windows and Linux
- UI shells (SwiftUI / Compose / desktop) stay thin, no business logic
- WebSeat DOM scripts stay JavaScript
- Open source, self-hosted, user in control; API keys only as opt-in fallback

## Blueprint

```
┌─────────────────────────────────────────────────┐
│ Shells (thin, OS-forced only)                   │
│  Android Compose · iOS SwiftUI · Desktop        │
│  UI, permissions, notifications, WebView,       │
│  accessibility, Keychain/Keystore, lifecycle    │
├─────────────────────────────────────────────────┤
│ Rust Core (single source of business rules)     │
│  task state machine · channel/message protocol  │
│  dispatch/lease · approval · completion         │
│  audit events · identity/permissions · crypto   │
├──────────────┬──────────────┬───────────────────┤
│ Rust Hand    │ Rust Server  │ Adapters          │
│ device exec  │ MCP platform │ MCP/ACP, WebSeat  │
│ screen leg   │ channels     │ third-party agents│
├──────────────┴──────────────┴───────────────────┤
│ Network: local · LAN · cross-device relay       │
│ (three layers stay separate)                    │
└─────────────────────────────────────────────────┘
```

## Roadmap

| Stage | Work | Gate | Status |
|---|---|---|---|
| 0 | Sandbox repo, license, CI | — | ✅ |
| 1 | `wc-task-core` task state machine | contract fixtures, illegal transitions rejected | ✅ PR #1 |
| 2 | UniFFI bindings Android/iOS + async/lifecycle probe | both ends same results, package size measured | next |
| 3 | Graduate core into main repo `core-rust/`, dual-run | differential tests vs old implementation | |
| 4 | Rust Hand execution core | real device, screen-off, recovery, emergency stop | |
| 5 | Rust Server, module by module | API/DB compatibility, lossless migration + rollback | |
| 6 | Desktop shells (macOS/Windows/Linux) | one-command install | |

Identity, permissions and crypto enter the core only after stages 1–2
prove the FFI shape. Any stage touching data, tokens, pairing, channel
history or agent identity needs lossless migration and rollback, or it
does not start.

## Crates

| Crate | What | Status |
|---|---|---|
| `wc-task-core` | Task state machine per `contracts/transitions.json` | ✅ 9 tests |
| `wc-audit` | Append-only audit log, checksum chain | skeleton + tests |
| `wc-hand` | Device-execution gate: own-app direct, other-app dangerous needs confirmation, password fields denied, emergency stop | skeleton + tests, real device NOT_RUN |

## Build

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

CI runs both on Linux, macOS and Windows.

## Rules

- Public material only. No tokens, private channel data, device config.
- Contract source of truth: main repo `contracts/task-dispatch/`;
  copies here record SHA-256 in `contracts/CONTRACT_HASHES.txt`.
- No third-party functional source reuse; libraries as dependencies only.
- CI green is not delivery: real-device verification, NOT_RUN listed.
- A module graduates only after tests, external review, owner approval.

Apache-2.0
