# Fuzz / property / performance targets

Deterministic, CI-runnable coverage for the pure core crates.
No new dependencies and no nightly toolchain: the suites use a
fixed-seed PRNG and the benches a std-only harness, so every run —
local or CI, Linux/macOS/Windows — replays exactly the same inputs
and a failure reproduces from the seed named in the test source.

This is deliberately not `cargo-fuzz`/libFuzzer (nightly-only,
coverage-guided, non-deterministic runtime) and not
proptest/criterion (new dependency trees for zero-dependency
crates). If coverage-guided fuzzing is wanted later, the seeded
invariants are the properties to port; the seeded suites stay as
the always-on CI gate.

## Fuzz / property suites

Run with the normal test suite; they are part of `cargo test`:

```sh
cargo test --workspace
cargo test -p wc-channel --test fuzz_property
```

Each crate carries one suite, no duplicated coverage:

| Crate | File | Properties |
|---|---|---|
| `wc-protocol` | `tests/property.rs`, `tests/fuzz_stream.rs` | frame round-trip; mutated/truncated/garbage inputs never panic or silently change; concatenated streams decode frame by frame; header fields classified exactly; `decode_exact` accepts only the exact frame |
| `wc-channel` | `tests/property.rs`, `tests/fuzz_property.rs` | sequence tracker and dedup ledger match their models; arbitrary ids accepted exactly when they satisfy the id rule; mention target count/uniqueness and wake-only-for-named-target; member set matches a `HashSet` model under random join/leave; presence staleness matches the saturating-age model |
| `wc-task-core` | `tests/property.rs` | random action sequences match the transition table; creation is only `start_task` for work; terminal states leave only via reopen/soft-delete; state wire names round-trip and mutations are rejected |
| `wc-storage` | `tests/property.rs` | `MemoryStore` and `FileStore` match a model under random ops, file store survives reopen; fuzzed namespace/key names accepted identically by both stores |
| `wc-gateway`, `wc-audit` | `tests/property.rs` | per-crate seeded properties (see each file) |

## Performance benches

`wc-protocol`, `wc-channel`, `wc-task-core` and `wc-storage` each
have `benches/perf.rs` (`harness = false`): fixed workloads, fixed
input bytes, a checksum asserted so the measured work cannot be
optimised away or silently change. Timing is printed as ns/op and
never asserted, so shared CI runners cannot flake the build;
compare numbers only on the same machine.

```sh
cargo bench -p wc-protocol -p wc-channel -p wc-task-core -p wc-storage --benches
WC_PERF_SCALE=10 cargo bench -p wc-protocol --bench perf   # longer local runs
```

Workloads: protocol encode/decode/CRC32 at 64 B / 1 KiB / 64 KiB
plus the garbage-rejection path; channel mention
construct+match, dedup offer, sequence observe, mention
validation against 64 members; task-core transition lookup,
state parse round-trip, encapsulated lifecycle and the illegal
transition path; storage memory put/get/list and file
put (temp-file + fsync + rename) / get in a private temp
directory that is removed afterwards.

CI (`.github/workflows/rust.yml`) runs the benches on Linux,
macOS and Windows after fmt/test/clippy/doc, as a smoke gate that
the targets build, run and keep their checksums.
