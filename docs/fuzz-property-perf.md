# Fuzz / property / performance targets

Deterministic, CI-runnable coverage for the four pure core crates
`wc-protocol`, `wc-channel`, `wc-task-core` and `wc-storage`.
No new dependencies and no nightly toolchain: the suites use a
fixed-seed PRNG and the benches a std-only harness, so every run —
local or CI, Linux/macOS/Windows — replays exactly the same inputs
and a failure reproduces from the seed named in the test source.

This is deliberately not `cargo-fuzz`/libFuzzer (nightly-only,
coverage-guided, non-deterministic runtime) and not
proptest/criterion (new dependency trees for four zero-dependency
crates). If coverage-guided fuzzing is wanted later, the
`fuzz_property.rs` invariants are the properties to port; the
seeded suites stay as the always-on CI gate.

## Fuzz / property suites

Run with the normal test suite; they are part of `cargo test`:

```sh
cargo test --workspace
cargo test -p wc-protocol -p wc-channel -p wc-task-core -p wc-storage --test fuzz_property
```

| Crate | File | Properties |
|---|---|---|
| `wc-protocol` | `tests/fuzz_property.rs` (extends `tests/property.rs`) | concatenated frame streams decode in order and consume exactly; magic-prefixed mutated/truncated inputs never panic and any success re-encodes byte-exactly; every message-type byte 0..=255 classified exactly; CRC32 check value and single-byte-flip detection |
| `wc-channel` | `tests/fuzz_property.rs` (extends `tests/property.rs`) | arbitrary ids accepted exactly when they satisfy the id rule; mention target count/uniqueness and wake-only-for-named-target; member set matches a `HashSet` model under random join/leave; presence staleness matches the saturating-age model |
| `wc-task-core` | `tests/fuzz_property.rs` (first property suite) | arbitrary/mutated action strings never panic; `Task` agrees with the pure `transition` table and is unchanged on rejection; random walks stay in the state set and wire names round-trip; state parsing accepts exactly the canonical names |
| `wc-storage` | `tests/fuzz_property.rs` (first property suite) | `MemoryStore` matches a `HashMap` model under random put/get/delete/list; `FileStore` agrees with `MemoryStore` on the same op sequence and after reopen; arbitrary namespace/key names rejected identically by both stores and store nothing |

## Performance benches

Each crate has `benches/perf.rs` (`harness = false`): fixed
workloads, fixed input bytes, a checksum asserted so the measured
work cannot be optimised away or silently change. Timing is
printed as ns/op and never asserted, so shared CI runners cannot
flake the build; compare numbers only on the same machine.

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
