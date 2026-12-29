//! Deterministic fuzz/property targets for wc-protocol.
//!
//! Complement to `property.rs`: multi-frame streams, magic-prefixed
//! mutated inputs, exhaustive message-type bytes and CRC32 invariants.
//! A fixed-seed PRNG (no external fuzz/property dependency, no nightly
//! libFuzzer) makes every CI run replay exactly the same corpus; a
//! failure names its seed in the test source and reproduces anywhere.

use wc_protocol::{crc32, Frame, MessageType, HEADER_LEN, MAGIC, VERSION};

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
}

#[test]
fn concatenated_frame_stream_decodes_in_order_without_loss() {
    let mut rng = Rng(0xA11C_E001_2026_1229);
    let types = MessageType::all();
    for _ in 0..64 {
        let count = 1 + rng.below(16);
        let mut frames = Vec::new();
        let mut stream = Vec::new();
        for _ in 0..count {
            let payload_len = rng.below(257);
            let frame = Frame::new(types[rng.below(types.len())], rng.bytes(payload_len)).unwrap();
            stream.extend_from_slice(&frame.encode());
            frames.push(frame);
        }
        let mut offset = 0;
        for expected in &frames {
            let (decoded, consumed) = Frame::decode(&stream[offset..]).unwrap();
            assert_eq!(&decoded, expected);
            assert!(consumed > 0, "decode must always make progress");
            offset += consumed;
        }
        assert_eq!(offset, stream.len(), "stream must be consumed exactly");
    }
}

#[test]
fn magic_prefixed_mutations_never_panic_and_success_reencodes_exactly() {
    let mut rng = Rng(0xA11C_E002_2026_1229);
    for _ in 0..2048 {
        // Start from a plausible header so mutations reach the version,
        // type, length and CRC checks instead of dying on bad magic.
        let payload_len = rng.below(64);
        let mut buf = Vec::new();
        buf.extend_from_slice(&MAGIC);
        buf.push(VERSION);
        buf.push(1 + rng.below(6) as u8);
        buf.extend_from_slice(&(payload_len as u32).to_be_bytes());
        buf.extend_from_slice(&rng.bytes(payload_len + 4));
        for _ in 0..1 + rng.below(4) {
            let pos = rng.below(buf.len());
            buf[pos] ^= 1 << rng.below(8);
        }
        if rng.below(4) == 0 {
            buf.truncate(rng.below(buf.len() + 1));
        }
        if let Ok((frame, consumed)) = Frame::decode(&buf) {
            assert!(consumed <= buf.len());
            assert_eq!(frame.encode(), buf[..consumed]);
            assert_eq!(Frame::decode_exact(&buf[..consumed]).unwrap(), frame);
        }
        // decode_exact must reject any trailing byte on a valid frame.
        let valid = Frame::new(MessageType::Hello, rng.bytes(8)).unwrap();
        let mut exact = valid.encode();
        exact.push(rng.next() as u8);
        assert!(Frame::decode_exact(&exact).is_err());
    }
}

#[test]
fn every_message_type_byte_is_classified_exactly() {
    for byte in 0..=u8::MAX {
        match MessageType::from_byte(byte) {
            Ok(message_type) => {
                assert!((1..=6).contains(&byte), "byte {byte} accepted");
                assert_eq!(message_type.to_byte(), byte);
            }
            Err(_) => assert!(!(1..=6).contains(&byte), "byte {byte} rejected"),
        }
    }
}

#[test]
fn crc32_matches_check_value_and_detects_single_byte_changes() {
    // Standard CRC-32 (IEEE) check value.
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(b""), 0);
    let mut rng = Rng(0xA11C_E003_2026_1229);
    for _ in 0..256 {
        let len = 1 + rng.below(512);
        let data = rng.bytes(len);
        assert_eq!(crc32(&data), crc32(&data), "crc32 must be deterministic");
        let pos = rng.below(len);
        let mut changed = data.clone();
        changed[pos] ^= 1 << rng.below(8);
        assert_ne!(crc32(&data), crc32(&changed), "flip at {pos} undetected");
    }
    // Header constant sanity used by the stream property above.
    assert_eq!(HEADER_LEN, 8);
}
