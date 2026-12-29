//! Deterministic fuzz/property targets for wc-storage.
//!
//! First property suite for this crate: random put/get/delete/list
//! sequences checked against a `HashMap` model, `FileStore` replayed
//! with the same operation sequence as `MemoryStore` for parity, and
//! arbitrary namespace/key fuzzing (empty, control chars, path
//! separators, dot segments, over-long) that must be rejected
//! identically by both stores without touching stored data. Fixed
//! seeds replay the same corpus in CI; no external fuzz/property
//! dependency and no nightly toolchain.

use std::collections::HashMap;
use std::path::PathBuf;

use wc_storage::{FileStore, MemoryStore, Store};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
    fn name(&mut self) -> String {
        match self.below(8) {
            0 => String::new(),
            1 => format!("a/b{}", self.below(4)),
            2 => format!("a\\b{}", self.below(4)),
            3 => ".".repeat(1 + self.below(2)),
            4 => format!("bad\u{1}name{}", self.below(4)),
            5 => "x".repeat(126 + self.below(64)),
            _ => format!("key-{}", self.below(12)),
        }
    }
}

/// Mirror of the documented name rule (non-empty, <= 125 bytes, no
/// control chars, no path separators, not "." or "..").
fn name_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 125
        && !name.chars().any(|c| c.is_control())
        && !name.contains('/')
        && !name.contains('\\')
        && name != "."
        && name != ".."
}

fn temp_base(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("wc-storage-fuzz-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    base
}

#[test]
fn memory_store_matches_hashmap_model_under_random_ops() {
    let mut rng = Rng(0x5701_0001_2026_1229);
    let store = MemoryStore::new();
    let mut model: HashMap<(String, String), Vec<u8>> = HashMap::new();
    for _ in 0..2048 {
        let namespace = format!("ns-{}", rng.below(3));
        let key = format!("key-{}", rng.below(12));
        match rng.below(4) {
            0 => {
                let value_len = rng.below(513);
                let value = rng.bytes(value_len);
                store.put(&namespace, &key, value.clone()).unwrap();
                model.insert((namespace, key), value);
            }
            1 => {
                assert_eq!(
                    store.get(&namespace, &key).unwrap(),
                    model.get(&(namespace, key)).cloned()
                );
            }
            2 => {
                store.delete(&namespace, &key).unwrap();
                model.remove(&(namespace, key));
            }
            _ => {
                let mut expected: Vec<String> = model
                    .keys()
                    .filter(|(ns, _)| ns == &namespace)
                    .map(|(_, key)| key.clone())
                    .collect();
                expected.sort();
                assert_eq!(store.list_keys(&namespace).unwrap(), expected);
            }
        }
    }
}

#[test]
fn file_and_memory_stores_agree_on_the_same_op_sequence() {
    let base = temp_base("parity");
    let file = FileStore::new(&base).unwrap();
    let memory = MemoryStore::new();
    let mut rng = Rng(0x5701_0002_2026_1229);
    for _ in 0..256 {
        let namespace = format!("ns-{}", rng.below(3));
        let key = format!("key-{}", rng.below(12));
        match rng.below(4) {
            0 => {
                let value_len = rng.below(1025);
                let value = rng.bytes(value_len);
                file.put(&namespace, &key, value.clone()).unwrap();
                memory.put(&namespace, &key, value).unwrap();
            }
            1 => assert_eq!(
                file.get(&namespace, &key).unwrap(),
                memory.get(&namespace, &key).unwrap()
            ),
            2 => {
                file.delete(&namespace, &key).unwrap();
                memory.delete(&namespace, &key).unwrap();
            }
            _ => assert_eq!(
                file.list_keys(&namespace).unwrap(),
                memory.list_keys(&namespace).unwrap()
            ),
        }
    }
    // Reopening the same directory sees the same data (durability).
    let reopened = FileStore::new(&base).unwrap();
    for ns in 0..3 {
        let namespace = format!("ns-{ns}");
        assert_eq!(
            reopened.list_keys(&namespace).unwrap(),
            memory.list_keys(&namespace).unwrap()
        );
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn arbitrary_names_are_rejected_identically_and_store_nothing() {
    let base = temp_base("names");
    let file = FileStore::new(&base).unwrap();
    let memory = MemoryStore::new();
    memory.put("ns-0", "key-0", vec![1, 2, 3]).unwrap();
    file.put("ns-0", "key-0", vec![1, 2, 3]).unwrap();
    let mut rng = Rng(0x5701_0003_2026_1229);
    for _ in 0..1024 {
        let namespace = rng.name();
        let key = rng.name();
        let valid = name_is_valid(&namespace) && name_is_valid(&key);
        assert_eq!(
            memory.put(&namespace, &key, vec![9]).is_ok(),
            valid,
            "memory put {namespace:?}/{key:?}"
        );
        assert_eq!(
            file.put(&namespace, &key, vec![9]).is_ok(),
            valid,
            "file put {namespace:?}/{key:?}"
        );
        assert_eq!(memory.get(&namespace, &key).is_ok(), valid);
        assert_eq!(file.get(&namespace, &key).is_ok(), valid);
        assert_eq!(memory.delete(&namespace, &key).is_ok(), valid);
        assert_eq!(file.delete(&namespace, &key).is_ok(), valid);
        if valid {
            // Clean up so later iterations see the same baseline.
            memory.delete(&namespace, &key).unwrap();
            file.delete(&namespace, &key).unwrap();
        }
    }
    // The baseline entry survived every rejected operation.
    assert_eq!(memory.get("ns-0", "key-0").unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(file.get("ns-0", "key-0").unwrap(), Some(vec![1, 2, 3]));
    let _ = std::fs::remove_dir_all(&base);
}
