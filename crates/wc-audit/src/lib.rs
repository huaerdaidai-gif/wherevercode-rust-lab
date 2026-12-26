//! Append-only audit log backed by an FNV-1a 64-bit hash chain.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub seq: u64,
    pub at: u64,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub prev_hash: u64,
    pub hash: u64,
}

impl fmt::Display for AuditEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{} @{} {}::{} ({}): prev={:016x} hash={:016x}",
            self.seq, self.at, self.actor, self.action, self.detail, self.prev_hash, self.hash
        )
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a_append(state: u64, bytes: &[u8]) -> u64 {
    let mut h = state;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

fn fnv1a_str(state: u64, s: &str) -> u64 {
    fnv1a_append(state, s.as_bytes())
}

fn compute_hash(
    seq: u64,
    at: u64,
    actor: &str,
    action: &str,
    detail: &str,
    prev_hash: u64,
) -> u64 {
    let h = fnv1a_append(FNV_OFFSET, &seq.to_ne_bytes());
    let h = fnv1a_append(h, &at.to_ne_bytes());
    let h = fnv1a_append(h, &prev_hash.to_ne_bytes());
    let h = fnv1a_str(h, actor);
    let h = fnv1a_str(h, action);
    fnv1a_str(h, detail)
}

const GENESIS_HASH: u64 = 0;

#[derive(Debug, Default)]
pub struct AuditLog {
    entries: Vec<AuditEntry>,
    last_hash: u64,
}

impl AuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a new entry; returns its sequence number.
    pub fn append(&mut self, at: u64, actor: &str, action: &str, detail: &str) -> u64 {
        let seq = self
            .entries
            .last()
            .map_or(0, |last| last.seq.wrapping_add(1));
        let prev_hash = self.last_hash;
        let hash = compute_hash(seq, at, actor, action, detail, prev_hash);
        self.entries.push(AuditEntry {
            seq,
            at,
            actor: actor.to_owned(),
            action: action.to_owned(),
            detail: detail.to_owned(),
            prev_hash,
            hash,
        });
        self.last_hash = hash;
        seq
    }

    /// Verify the whole chain; returns the first bad seq on failure.
    pub fn verify(&self) -> Result<(), u64> {
        let mut prev = GENESIS_HASH;
        for e in &self.entries {
            let expect_prev = if e.seq == 0 {
                GENESIS_HASH
            } else {
                prev
            };
            if e.prev_hash != expect_prev
                || e.hash != compute_hash(e.seq, e.at, &e.actor, &e.action, &e.detail, e.prev_hash)
            {
                return Err(e.seq);
            }
            prev = e.hash;
        }
        Ok(())
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_links_chain() {
        let mut log = AuditLog::new();
        assert!(log.is_empty());
        let s0 = log.append(1, "alice", "login", "ok");
        let s1 = log.append(2, "bob", "write", "doc.txt");
        assert_eq!(s0, 0);
        assert_eq!(s1, 1);
        assert_eq!(log.len(), 2);
        let e = log.entries();
        assert_eq!(e[0].prev_hash, GENESIS_HASH);
        assert_eq!(e[1].prev_hash, e[0].hash);
        assert!(log.verify().is_ok());
    }

    #[test]
    fn verify_empty_ok() {
        let log = AuditLog::new();
        assert!(log.verify().is_ok());
    }

    #[test]
    fn tampering_detected() {
        let mut log = AuditLog::new();
        log.append(1, "alice", "read", "a");
        log.append(2, "bob", "write", "b");
        log.append(3, "carol", "delete", "c");
        let bad = &mut log.entries[1];
        bad.detail = "tampered".to_owned();
        assert_eq!(log.verify(), Err(1));
    }

    #[test]
    fn broken_link_detected() {
        let mut log = AuditLog::new();
        log.append(1, "alice", "read", "a");
        log.append(2, "bob", "write", "b");
        log.entries[1].prev_hash = 0xdead_beef;
        assert_eq!(log.verify(), Err(1));
    }

    #[test]
    fn remove_tail_still_valid() {
        let mut log = AuditLog::new();
        log.append(1, "alice", "read", "a");
        log.append(2, "bob", "write", "b");
        log.entries.pop();
        assert!(log.verify().is_ok());
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn display_formats_entry() {
        let mut log = AuditLog::new();
        log.append(7, "alice", "login", "ok");
        let s = log.entries()[0].to_string();
        assert!(s.contains("alice") && s.contains("login"));
    }
}
