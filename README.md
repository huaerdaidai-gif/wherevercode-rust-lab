# WhereverCode Rust Lab

Experimental sandbox for the WhereverCode Rust refactor. Not the product;
the product lives in
[wherevercode-agent](https://github.com/huaerdaidai-gif/wherevercode-agent).

## Direction (decided 2026-12-20)

**Rust everywhere it can go; native shell only where the OS forces it.**
Core, Hand, server, protocols and audit are one Rust codebase shared by
Android, iOS, macOS, Windows and Linux. UI shells (SwiftUI / Compose /
desktop) stay thin and hold no business logic. WebSeat DOM scripts stay
JavaScript.

## Status

- Stage 0 done: repo renamed from `wherevercode-afm-test`, old experiment
  archived under `archive/afm-test/`, Apache-2.0, CI on Linux/macOS/Windows.
- Stage 1 done: `wc-task-core` task state machine, implemented by
  DeepSeek V4.1 Flash 1214 Free (OpenCode) in 8m21s, 9 tests passing,
  merged in PR #1. Flint 1.1 (Kilo) same-task attempt archived on branch
  `flint/stage1-state-machine` (11 tests pass; route too unreliable).
- Stage 2 next: Android/iOS bindings (UniFFI) plus async/lifecycle probe.

## Rules

- Public material only. No tokens, private channel data, or device config.
- Contract source of truth stays in the main repo
  `contracts/task-dispatch/`; copies here record SHA-256 in
  `contracts/CONTRACT_HASHES.txt`.
- A module graduates to the main repo only after tests, external review,
  and owner approval. Failed experiments stay here and get archived.

## License

Apache-2.0.
