# wc-fuzz

Std-only mutational fuzz harness for every byte parser in the
workspace: `wc-protocol` frames, the `wc-audit` `WCA1` log, the
`wc-storage` `WCS1` envelope, the `wc-runtime` `WCM1` mention
layout, the `wc-runtime` frame-stream resync reader, the
`wc-task-server` `WCT1` whole-ledger snapshot, the
`wc-runtime` signal frame (protocol frame + sequence prefix +
`WCM1` record), and the `wc-runtime` `WCH1` persistent-hand
record (via `PersistentHand::open` slot arbitration), and the
`wc-runtime` `WCG1` persistent-gateway record (via
`PersistentGateway::open` slot arbitration).

It keeps a corpus pool (encoder-produced seeds, hand-shaped
corrupt variants, plus any regression files), mutates pool
entries, checks each mutant against the target's round-trip /
accounting invariants, and retains mutants that reach a new
outcome class. A panic or broken invariant is a crash: the CLI
writes the exact input as a `<target>--crash-*.bin` artifact
that can be dropped into `corpus/` and replayed forever.

```sh
cargo run -p wc-fuzz -- --corpus crates/wc-fuzz/corpus --iterations 20000
cargo run -p wc-fuzz -- --target protocol-frame --seed 0x5eed --iterations 100000
```

Honest scope: not coverage-guided libFuzzer / cargo-fuzz (that
needs nightly plus a new dependency tree the audit gate
forbids); feedback is outcome-class novelty. Runs are
deterministic per seed, so CI replays the same mutants on
Linux, macOS and Windows. Real-device verification NOT_RUN.
