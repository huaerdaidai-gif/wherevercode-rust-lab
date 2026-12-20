# WhereverCode Rust Lab

Experimental sandbox for the WhereverCode Rust shared-core pilot.
This is not the product repository. The product lives in
`wherevercode-agent`; nothing here ships to users.

## Purpose

Validate, in isolation, whether a Rust shared core is worth adopting:
task state machine first, then Android/iOS bindings and an
async/lifecycle probe. If the pilot passes its gates, the proven
module moves into the main repository as `core-rust/`. If it fails,
this repository is archived and the main repository is untouched.

## Rules

- Public material only. No tokens, no private channel data, no
  device configuration, no real names.
- Contract source of truth: `contracts/task-dispatch/` in the main
  repository. Fixtures here record the contract hash; CI fails on
  drift.
- Old AFM test content is preserved under `archive/afm-test/` and
  the tag `archive/afm-test-20261128`.

## Layout

- `crates/wc-task-core/` — task state machine pilot crate
- `contracts/` — copied public contract + fixtures for conformance
- `.github/workflows/rust.yml` — cargo test + clippy

## License

Apache-2.0, same as the main repository.
