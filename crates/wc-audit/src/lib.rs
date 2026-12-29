//! Append-only audit log hash chain: pure types and verification, no IO.
//!
//! Each [`AuditEntry`] carries a monotonically increasing `seq` (starting
//! at 0), a caller-supplied timestamp `at`, `actor` / `action` / `detail`
//! strings, the previous entry's `hash` as `prev_hash`, and its own `hash`.
//! [`AuditLog::append`] fills in `seq`, `prev_hash` and `hash`
//! automatically; [`AuditLog::verify`] re-checks the whole chain and
//! reports the first bad `seq`.
//!
//! Hash choice: FNV-1a 64-bit, implemented here with zero dependencies.
//! The canonical byte layout hashed for an entry is, in order:
//! `seq` (u64 LE), `at` (u64 LE), `prev_hash` (u64 LE), then each of
//! `actor`, `action`, `detail` as a u64 LE byte length followed by its
//! UTF-8 bytes. Length prefixes keep field boundaries unambiguous, so
//! `actor="ab", action="c"` and `actor="a", action="bc"` hash differently.
//!
//! FNV-1a is not cryptographic: the chain is tamper-evident against
//! accidental corruption and naive edits, but an attacker who can rewrite
//! entries can also recompute the chain. Use a keyed hash or signatures
//! on top if adversarial tamper resistance is required.
//!
//! This crate performs no IO and reads no clock: persistence and the
//! meaning of `at` (for example Unix milliseconds) are the caller's job.

/// FNV-1a 64-bit offset basis; also the starting value of every entry hash.
pub const FNV1A64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a 64-bit prime.
pub const FNV1A64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// `prev_hash` of the first entry (`seq == 0`).
pub const GENESIS_PREV_HASH: u64 = 0;

/// One audit record. Fields are private; use the read-only accessors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    seq: u64,
    at: u64,
    actor: String,
    action: String,
    detail: String,
    prev_hash: u64,
    hash: u64,
}

impl AuditEntry {
    /// Rebuild an entry from stored parts, e.g. after loading it from
    /// disk. Nothing is validated here; put the entries into an
    /// [`AuditLog`] with [`AuditLog::from_entries`] and call
    /// [`AuditLog::verify`] to check them.
    pub fn from_parts(
        seq: u64,
        at: u64,
        actor: impl Into<String>,
        action: impl Into<String>,
        detail: impl Into<String>,
        prev_hash: u64,
        hash: u64,
    ) -> Self {
        Self {
            seq,
            at,
            actor: actor.into(),
            action: action.into(),
            detail: detail.into(),
            prev_hash,
            hash,
        }
    }

    /// Position in the chain, starting at 0 and increasing by 1 per entry.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Caller-supplied timestamp (for example Unix milliseconds).
    pub fn at(&self) -> u64 {
        self.at
    }

    /// Who performed the action.
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// What was done.
    pub fn action(&self) -> &str {
        &self.action
    }

    /// Free-form detail for the action.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Hash of the previous entry, or [`GENESIS_PREV_HASH`] for `seq == 0`.
    pub fn prev_hash(&self) -> u64 {
        self.prev_hash
    }

    /// FNV-1a 64-bit hash of this entry, as described in the crate docs.
    pub fn hash(&self) -> u64 {
        self.hash
    }
}

/// An append-only chain of [`AuditEntry`] values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditLog {
    entries: Vec<AuditEntry>,
}

impl AuditLog {
    /// An empty log; [`AuditLog::verify`] on it succeeds.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Wrap previously stored entries without validating them. Call
    /// [`AuditLog::verify`] to check the chain.
    pub fn from_entries(entries: Vec<AuditEntry>) -> Self {
        Self { entries }
    }

    /// Number of entries in the chain.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the chain has no entries yet.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All entries in chain order, read-only.
    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    /// Hash of the last entry, or [`GENESIS_PREV_HASH`] when empty.
    /// This is the `prev_hash` the next appended entry will carry.
    pub fn head_hash(&self) -> u64 {
        self.entries.last().map_or(GENESIS_PREV_HASH, |e| e.hash)
    }

    /// Append a record, assigning the next `seq`, chaining `prev_hash`
    /// to the current head, and computing `hash`. Returns the stored
    /// entry. `at` is not checked for monotonicity; only `seq` is
    /// guaranteed monotonic.
    pub fn append(
        &mut self,
        at: u64,
        actor: impl Into<String>,
        action: impl Into<String>,
        detail: impl Into<String>,
    ) -> &AuditEntry {
        let seq = self.entries.len() as u64;
        let prev_hash = self.head_hash();
        let actor = actor.into();
        let action = action.into();
        let detail = detail.into();
        let hash = compute_entry_hash(seq, at, &actor, &action, &detail, prev_hash);
        self.entries.push(AuditEntry {
            seq,
            at,
            actor,
            action,
            detail,
            prev_hash,
            hash,
        });
        self.entries.last().expect("entry just pushed")
    }

    /// Verify the whole chain: every `seq` equals its position, every
    /// `prev_hash` equals the previous entry's `hash` (or
    /// [`GENESIS_PREV_HASH`] for the first), and every `hash` recomputes
    /// from the entry's fields.
    ///
    /// On failure returns `Err(seq)` with the expected `seq` of the
    /// first bad entry, so a tampered `seq` field is reported at the
    /// position where the chain first breaks.
    pub fn verify(&self) -> Result<(), u64> {
        let mut prev_hash = GENESIS_PREV_HASH;
        for (index, entry) in self.entries.iter().enumerate() {
            let expected_seq = index as u64;
            if entry.seq != expected_seq || entry.prev_hash != prev_hash {
                return Err(expected_seq);
            }
            let recomputed = compute_entry_hash(
                entry.seq,
                entry.at,
                &entry.actor,
                &entry.action,
                &entry.detail,
                entry.prev_hash,
            );
            if entry.hash != recomputed {
                return Err(expected_seq);
            }
            prev_hash = entry.hash;
        }
        Ok(())
    }
}

/// Compute an entry hash from its parts, using the canonical layout
/// described in the crate docs. Exposed so stored entries can be checked
/// without building an [`AuditLog`].
pub fn compute_entry_hash(
    seq: u64,
    at: u64,
    actor: &str,
    action: &str,
    detail: &str,
    prev_hash: u64,
) -> u64 {
    let mut hash = FNV1A64_OFFSET_BASIS;
    hash = fnv1a64_update(hash, &seq.to_le_bytes());
    hash = fnv1a64_update(hash, &at.to_le_bytes());
    hash = fnv1a64_update(hash, &prev_hash.to_le_bytes());
    for field in [actor, action, detail] {
        hash = fnv1a64_update(hash, &(field.len() as u64).to_le_bytes());
        hash = fnv1a64_update(hash, field.as_bytes());
    }
    hash
}

fn fnv1a64_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

/// Why a checkpoint check failed: the chain itself is broken, or it does
/// not end where the caller recorded it should (truncation / extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointError {
    /// [`AuditLog::verify`] failed at this expected `seq`.
    BrokenChain(u64),
    /// Entry count differs from the recorded checkpoint.
    LengthMismatch { expected: usize, actual: usize },
    /// Head hash differs from the recorded checkpoint.
    HeadMismatch { expected: u64, actual: u64 },
}

impl AuditLog {
    /// Verify the chain and that it ends exactly at a recorded
    /// checkpoint (`expected_len`, `expected_head`). Plain
    /// [`AuditLog::verify`] cannot detect truncation: a prefix of a
    /// valid chain is itself valid. Recording `(len, head_hash)`
    /// out-of-band and checking it here detects dropped tail entries
    /// and appended forgeries alike.
    pub fn verify_checkpoint(
        &self,
        expected_len: usize,
        expected_head: u64,
    ) -> Result<(), CheckpointError> {
        self.verify().map_err(CheckpointError::BrokenChain)?;
        if self.len() != expected_len {
            return Err(CheckpointError::LengthMismatch {
                expected: expected_len,
                actual: self.len(),
            });
        }
        if self.head_hash() != expected_head {
            return Err(CheckpointError::HeadMismatch {
                expected: expected_head,
                actual: self.head_hash(),
            });
        }
        Ok(())
    }

    /// Serialize the whole log: magic `WCA1`, entry count (u64 LE),
    /// then per entry `seq`/`at`/`prev_hash`/`hash` (u64 LE each) and
    /// `actor`/`action`/`detail` as u64 LE length + UTF-8 bytes.
    /// [`AuditLog::from_bytes`] is the strict inverse.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"WCA1");
        out.extend_from_slice(&(self.entries.len() as u64).to_le_bytes());
        for e in &self.entries {
            for v in [e.seq, e.at, e.prev_hash, e.hash] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for f in [&e.actor, &e.action, &e.detail] {
                out.extend_from_slice(&(f.len() as u64).to_le_bytes());
                out.extend_from_slice(f.as_bytes());
            }
        }
        out
    }

    /// Parse bytes produced by [`AuditLog::to_bytes`]. Strict: bad
    /// magic, truncation, trailing bytes, invalid UTF-8 and absurd
    /// lengths are all rejected. The parsed chain is NOT verified;
    /// call [`AuditLog::verify`] (or `verify_checkpoint`) after loading.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut cur = Cursor { bytes, pos: 0 };
        if cur.take(4)? != b"WCA1" {
            return Err(DecodeError::BadMagic);
        }
        let count = cur.u64()?;
        // Each entry needs at least 4*8 + 3*8 = 56 bytes; reject counts
        // that cannot fit before allocating.
        if count > (bytes.len() as u64) / 56 + 1 {
            return Err(DecodeError::Truncated);
        }
        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let seq = cur.u64()?;
            let at = cur.u64()?;
            let prev_hash = cur.u64()?;
            let hash = cur.u64()?;
            let actor = cur.string()?;
            let action = cur.string()?;
            let detail = cur.string()?;
            entries.push(AuditEntry::from_parts(
                seq, at, actor, action, detail, prev_hash, hash,
            ));
        }
        if cur.pos != bytes.len() {
            return Err(DecodeError::TrailingBytes);
        }
        Ok(Self { entries })
    }
}

/// Why [`AuditLog::from_bytes`] rejected its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    BadMagic,
    Truncated,
    TrailingBytes,
    InvalidUtf8,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], DecodeError> {
        let end = self.pos.checked_add(n).ok_or(DecodeError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(DecodeError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }
    fn u64(&mut self) -> Result<u64, DecodeError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().expect("8 bytes")))
    }
    fn string(&mut self) -> Result<String, DecodeError> {
        let len = self.u64()?;
        let len = usize::try_from(len).map_err(|_| DecodeError::Truncated)?;
        let b = self.take(len)?;
        String::from_utf8(b.to_vec()).map_err(|_| DecodeError::InvalidUtf8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_log() -> AuditLog {
        let mut log = AuditLog::new();
        log.append(1_700_000_000_000, "alice", "login", "from 10.0.0.1");
        log.append(1_700_000_001_000, "alice", "arm", "raw control");
        log.append(1_700_000_002_000, "bob", "logout", "");
        log
    }

    #[test]
    fn empty_chain_verifies() {
        let log = AuditLog::new();
        assert!(log.is_empty());
        assert_eq!(log.len(), 0);
        assert_eq!(log.head_hash(), GENESIS_PREV_HASH);
        assert_eq!(log.verify(), Ok(()));
    }

    #[test]
    fn append_chains_prev_hash_and_hash() {
        let log = sample_log();
        assert_eq!(log.len(), 3);
        let entries = log.entries();
        assert_eq!(entries[0].prev_hash(), GENESIS_PREV_HASH);
        assert_eq!(entries[1].prev_hash(), entries[0].hash());
        assert_eq!(entries[2].prev_hash(), entries[1].hash());
        assert_eq!(log.head_hash(), entries[2].hash());
        for entry in entries {
            assert_eq!(
                entry.hash(),
                compute_entry_hash(
                    entry.seq(),
                    entry.at(),
                    entry.actor(),
                    entry.action(),
                    entry.detail(),
                    entry.prev_hash(),
                )
            );
        }
        assert_eq!(entries[0].actor(), "alice");
        assert_eq!(entries[1].action(), "arm");
        assert_eq!(entries[2].detail(), "");
        assert_eq!(log.verify(), Ok(()));
    }

    #[test]
    fn seq_is_monotonic_from_zero() {
        let mut log = AuditLog::new();
        for expected in 0..5u64 {
            let entry = log.append(expected, "a", "act", "d");
            assert_eq!(entry.seq(), expected);
        }
        let seqs: Vec<u64> = log.entries().iter().map(|e| e.seq()).collect();
        assert_eq!(seqs, vec![0, 1, 2, 3, 4]);
        assert_eq!(log.verify(), Ok(()));
    }

    #[test]
    fn tampered_detail_is_detected_at_its_seq() {
        let mut log = sample_log();
        log.entries[1].detail = "rewritten".to_string();
        assert_eq!(log.verify(), Err(1));
    }

    #[test]
    fn tampered_actor_and_at_are_detected() {
        let mut log = sample_log();
        log.entries[0].actor = "mallory".to_string();
        assert_eq!(log.verify(), Err(0));

        let mut log = sample_log();
        log.entries[2].at += 1;
        assert_eq!(log.verify(), Err(2));
    }

    #[test]
    fn tampered_prev_hash_and_hash_are_detected() {
        let mut log = sample_log();
        log.entries[2].prev_hash ^= 1;
        assert_eq!(log.verify(), Err(2));

        let mut log = sample_log();
        log.entries[1].hash ^= 1;
        assert_eq!(log.verify(), Err(1));
    }

    #[test]
    fn tampered_seq_is_reported_at_expected_position() {
        let mut log = sample_log();
        log.entries[1].seq = 99;
        assert_eq!(log.verify(), Err(1));
    }

    #[test]
    fn verify_reports_first_bad_seq() {
        let mut log = sample_log();
        log.entries[2].detail = "late edit".to_string();
        log.entries[1].detail = "early edit".to_string();
        assert_eq!(log.verify(), Err(1));
    }

    #[test]
    fn field_boundaries_are_unambiguous() {
        let a = compute_entry_hash(0, 1, "ab", "c", "", GENESIS_PREV_HASH);
        let b = compute_entry_hash(0, 1, "a", "bc", "", GENESIS_PREV_HASH);
        assert_ne!(a, b);
    }

    #[test]
    fn restored_entries_verify_and_catch_edits() {
        let log = sample_log();
        let restored = AuditLog::from_entries(log.entries().to_vec());
        assert_eq!(restored.verify(), Ok(()));

        let mut parts: Vec<AuditEntry> = log.entries().to_vec();
        parts[1] = AuditEntry::from_parts(
            parts[1].seq(),
            parts[1].at(),
            parts[1].actor(),
            "disarm",
            parts[1].detail(),
            parts[1].prev_hash(),
            parts[1].hash(),
        );
        assert_eq!(AuditLog::from_entries(parts).verify(), Err(1));
    }

    #[test]
    fn checkpoint_detects_truncation_and_extension() {
        let log = sample_log();
        let (len, head) = (log.len(), log.head_hash());
        assert_eq!(log.verify_checkpoint(len, head), Ok(()));
        // Truncated prefix verifies alone but fails the checkpoint.
        let truncated = AuditLog::from_entries(log.entries()[..2].to_vec());
        assert_eq!(truncated.verify(), Ok(()));
        assert_eq!(
            truncated.verify_checkpoint(len, head),
            Err(CheckpointError::LengthMismatch {
                expected: 3,
                actual: 2
            })
        );
        // Extended chain also fails.
        let mut extended = log.clone();
        extended.append(1_700_000_003_000, "mallory", "login", "");
        assert!(matches!(
            extended.verify_checkpoint(len, head),
            Err(CheckpointError::LengthMismatch { .. })
        ));
        // Same length, wrong head.
        assert!(matches!(
            log.verify_checkpoint(len, head ^ 1),
            Err(CheckpointError::HeadMismatch { .. })
        ));
        // Broken chain reported before checkpoint mismatch.
        let mut broken = log.clone();
        broken.entries[1].detail = "edit".to_string();
        assert_eq!(
            broken.verify_checkpoint(99, 0),
            Err(CheckpointError::BrokenChain(1))
        );
    }

    #[test]
    fn reorder_duplicate_insert_delete_are_detected() {
        let log = sample_log();
        let e = log.entries();
        // Reorder 1<->2.
        assert_eq!(
            AuditLog::from_entries(vec![e[0].clone(), e[2].clone(), e[1].clone()]).verify(),
            Err(1)
        );
        // Duplicate entry 1.
        assert_eq!(
            AuditLog::from_entries(vec![e[0].clone(), e[1].clone(), e[1].clone()]).verify(),
            Err(2)
        );
        // Delete middle entry.
        assert_eq!(
            AuditLog::from_entries(vec![e[0].clone(), e[2].clone()]).verify(),
            Err(1)
        );
        // Insert forged entry with correct seq but wrong prev_hash.
        let forged = AuditEntry::from_parts(1, 5, "mallory", "arm", "", 12345, 67890);
        assert_eq!(
            AuditLog::from_entries(vec![e[0].clone(), forged, e[1].clone(), e[2].clone()]).verify(),
            Err(1)
        );
    }

    #[test]
    fn bytes_round_trip_preserves_chain() {
        for log in [AuditLog::new(), sample_log()] {
            let bytes = log.to_bytes();
            let back = AuditLog::from_bytes(&bytes).expect("round trip");
            assert_eq!(back, log);
            assert_eq!(back.verify(), Ok(()));
        }
        // Unicode and empty fields survive.
        let mut log = AuditLog::new();
        log.append(1, "机主", "武装", "详情✓");
        log.append(2, "", "", "");
        let back = AuditLog::from_bytes(&log.to_bytes()).expect("round trip");
        assert_eq!(back, log);
        assert_eq!(back.verify(), Ok(()));
    }

    #[test]
    fn from_bytes_rejects_garbage() {
        let bytes = sample_log().to_bytes();
        assert_eq!(AuditLog::from_bytes(&[]), Err(DecodeError::Truncated));
        assert_eq!(AuditLog::from_bytes(b"XXXX"), Err(DecodeError::BadMagic));
        // Every strict prefix is rejected.
        for cut in 0..bytes.len() {
            assert!(AuditLog::from_bytes(&bytes[..cut]).is_err(), "cut {cut}");
        }
        // Trailing byte rejected.
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(
            AuditLog::from_bytes(&extra),
            Err(DecodeError::TrailingBytes)
        );
        // Corrupted count rejected, not huge allocation.
        let mut bad_count = bytes.clone();
        bad_count[4..12].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(
            AuditLog::from_bytes(&bad_count),
            Err(DecodeError::Truncated)
        );
    }

    #[test]
    fn from_bytes_rejects_invalid_utf8() {
        // Corrupt each string field of the first entry in turn with a
        // byte that can never appear in valid UTF-8; decoding must
        // fail closed with InvalidUtf8, not lossy-replace or panic.
        let bytes = sample_log().to_bytes();
        let fields: [&[u8]; 3] = [b"alice", b"login", b"from 10.0.0.1"];
        for needle in fields {
            let mut bad = bytes.clone();
            let pos = bad
                .windows(needle.len())
                .position(|w| w == needle)
                .expect("field present");
            bad[pos] = 0xFF;
            assert_eq!(
                AuditLog::from_bytes(&bad),
                Err(DecodeError::InvalidUtf8),
                "field {needle:?}"
            );
        }
        // A lone continuation byte inside a field is also rejected.
        let mut bad = bytes;
        let pos = bad.windows(5).position(|w| w == b"alice").expect("actor");
        bad[pos + 1] = 0x80;
        assert_eq!(AuditLog::from_bytes(&bad), Err(DecodeError::InvalidUtf8));
    }

    #[test]
    fn decoded_tamper_still_caught_by_verify() {
        let mut bytes = sample_log().to_bytes();
        // Flip a byte inside first entry's actor text ("alice").
        let pos = bytes.windows(5).position(|w| w == b"alice").expect("actor");
        bytes[pos] ^= 1;
        let log = AuditLog::from_bytes(&bytes).expect("still decodes");
        assert_eq!(log.verify(), Err(0));
    }
}
