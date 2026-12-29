//! The harness itself is tested like product code: seeds replay
//! clean, runs are deterministic, the mutator actually reaches
//! more than the seed outcome classes, and a corpus regression
//! input replays through the same path the CLI uses.

use wc_fuzz::{decode_hex, fuzz, run_once, seeds, FuzzConfig, Target};

fn short_config() -> FuzzConfig {
    FuzzConfig {
        seed: 0x5eed_2026_1230,
        iterations: 2_000,
        max_len: 1024,
    }
}

#[test]
fn every_seed_replays_clean() {
    for target in Target::all() {
        assert!(!seeds(target).is_empty(), "{} has no seeds", target.name());
        for seed in seeds(target) {
            run_once(target, &seed)
                .unwrap_or_else(|e| panic!("{} seed {seed:02x?}: {e}", target.name()));
        }
    }
}

#[test]
fn target_names_round_trip() {
    for target in Target::all() {
        assert_eq!(Target::from_name(target.name()), Some(target));
    }
    assert_eq!(Target::from_name("nope"), None);
}

#[test]
fn runs_are_deterministic_for_a_seed() {
    for target in Target::all() {
        let first = fuzz(target, short_config(), &[]).expect("clean run");
        let second = fuzz(target, short_config(), &[]).expect("clean run");
        assert_eq!(first, second, "{} run diverged", target.name());
        assert_eq!(first.iterations, 2_000);
    }
}

#[test]
fn mutation_reaches_beyond_the_seed_classes() {
    // Feedback is only worth having if mutants find outcome
    // classes the hand-written seeds did not: across all targets
    // the fuzzed class count must exceed the seed-only count.
    let mut seed_classes = 0usize;
    let mut fuzz_classes = 0usize;
    for target in Target::all() {
        let seed_only = fuzz(
            target,
            FuzzConfig {
                iterations: 0,
                ..short_config()
            },
            &[],
        )
        .expect("seed replay");
        seed_classes += seed_only.distinct_classes;
        fuzz_classes += fuzz(target, short_config(), &[])
            .expect("clean run")
            .distinct_classes;
    }
    assert!(
        fuzz_classes > seed_classes,
        "mutants found no new classes: seeds={seed_classes} fuzzed={fuzz_classes}"
    );
}

#[test]
fn extra_corpus_replays_and_joins_the_pool() {
    let regression = seeds(Target::ProtocolFrame)[3].clone();
    let report = fuzz(Target::ProtocolFrame, short_config(), &[regression])
        .expect("regression corpus replays clean");
    assert!(report.pool_len >= seeds(Target::ProtocolFrame).len());
}

#[test]
fn hex_corpus_decoding_is_strict() {
    assert_eq!(
        decode_hex("57 43\n01").expect("hex"),
        vec![0x57, 0x43, 0x01]
    );
    assert_eq!(decode_hex("").expect("empty"), Vec::<u8>::new());
    assert!(decode_hex("abc").is_err(), "odd digits must fail");
    assert!(decode_hex("zz").is_err(), "non-hex must fail");
}

#[test]
fn committed_corpus_files_replay() {
    // The corpus directory shipped in the repo must stay valid:
    // every file names a real target and replays without a crash.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let mut replayed = 0usize;
    for entry in std::fs::read_dir(&dir).expect("corpus dir exists") {
        let path = entry.expect("corpus entry").path();
        let name = path.file_name().expect("file name").to_string_lossy();
        let (target_name, _) = name.split_once("--").expect("corpus naming");
        let target = Target::from_name(target_name).expect("known target");
        let input = if name.ends_with(".hex") {
            decode_hex(&std::fs::read_to_string(&path).expect("read hex")).expect("valid hex")
        } else {
            std::fs::read(&path).expect("read bin")
        };
        run_once(target, &input)
            .unwrap_or_else(|e| panic!("corpus {name} broke an invariant: {e}"));
        replayed += 1;
    }
    assert!(replayed >= Target::all().len(), "corpus lost a target");
}
