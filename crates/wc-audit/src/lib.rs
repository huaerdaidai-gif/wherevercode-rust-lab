//! wc-audit: append-only audit log with a checksum chain (std only).
//!
//! Every event gets a monotonic sequence number starting at 1 and a
//! checksum chained to the previous event, so silent edits, deletions
//! or reordering of recorded history are detectable via
//! [`AuditLog::verify_chain`]. The checksum is FNV-1a: tamper-evidence
//! for local bookkeeping, not a cryptographic signature.

use std::fmt;

/// Maximum length of any single text field, in bytes.
pub const MAX_FIELD_BYTES: usize = 512;
/// Maximum length of the free-form detail field, in bytes.
pub const MAX_DETAIL_BYTES: usize = 2048;

/// Why an append was rejected. Rejection is fail-closed: nothing is
/// recorded and the sequence does not advance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditError {
    /// A required field was empty or only whitespace.
    EmptyField(&'static str),
    /// A field exceeded its byte limit.
    FieldTooLong(&'static str),
    /// A field contained a control character.
    ControlChar(&'static str),
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuditError::EmptyField(name) => write!(f, "audit field {name} is empty"),
            AuditError::FieldTooLong(name) => write!(f, "audit field {name} is too long"),
            AuditError::ControlChar(name) => {
                write!(f, "audit field {name} contains a control character")
            }
        }
    }
}

impl std::error::Error for AuditError {}

fn validate(name: &'static str, value: &str, max_bytes: usize) -> Result<(), AuditError> {
    if value.trim().is_empty() {
        return Err(AuditError::EmptyField(name));
    }
    if value.len() > max_bytes {
        return Err(AuditError::FieldTooLong(name));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(AuditError::ControlChar(name));
    }
    Ok(())
}

/// One recorded audit event. Fields are read-only outside this crate;
/// history is only ever appended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    seq: u64,
    at_ms: i64,
    actor: String,
    kind: String,
    subject: String,
    detail: String,
    checksum: u64,
}

impl AuditEvent {
    pub fn seq(&self) -> u64 {
        self.seq
    }
    pub fn at_ms(&self) -> i64 {
        self.at_ms
    }
    pub fn actor(&self) -> &str {
        &self.actor
    }
    pub fn kind(&self) -> &str {
        &self.kind
    }
    pub fn subject(&self) -> &str {
        &self.subject
    }
    pub fn detail(&self) -> &str {
        &self.detail
    }
    pub fn checksum(&self) -> u64 {
        self.checksum
    }
}

fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn checksum(prev: u64, seq: u64, at_ms: i64, actor: &str, kind: &str, subject: &str, detail: &str) -> u64 {
    let mut hash = fnv1a(0xcbf2_9ce4_8422_2325, &prev.to_le_bytes());
    hash = fnv1a(hash, &seq.to_le_bytes());
    hash = fnv1a(hash, &at_ms.to_le_bytes());
    for field in [actor, kind, subject, detail] {
        hash = fnv1a(hash, field.as_bytes());
        hash = fnv1a(hash, &[0xff]);
    }
    hash
}

/// Append-only audit log. There is deliberately no update or delete.
#[derive(Debug, Default)]
pub struct AuditLog {
    events: Vec<AuditEvent>,
}

impl AuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn events(&self) -> &[AuditEvent] {
        &self.events
    }

    /// Append one event. `at_ms` is caller-supplied wall-clock
    /// milliseconds so tests and shells control the clock source.
    /// Returns the assigned sequence number.
    pub fn append(
        &mut self,
        at_ms: i64,
        actor: &str,
        kind: &str,
        subject: &str,
        detail: &str,
    ) -> Result<u64, AuditError> {
        validate("actor", actor, MAX_FIELD_BYTES)?;
        validate("kind", kind, MAX_FIELD_BYTES)?;
        validate("subject", subject, MAX_FIELD_BYTES)?;
        validate("detail", detail, MAX_DETAIL_BYTES)?;
        let seq = self.events.len() as u64 + 1;
        let prev = self.events.last().map_or(0, |e| e.checksum);
        let sum = checksum(prev, seq, at_ms, actor, kind, subject, detail);
        self.events.push(AuditEvent {
            seq,
            at_ms,
            actor: actor.to_string(),
            kind: kind.to_string(),
            subject: subject.to_string(),
            detail: detail.to_string(),
            checksum: sum,
        });
        Ok(seq)
    }

    /// Recompute the whole chain. `false` means recorded history was
    /// edited, reordered or truncated after the fact.
    pub fn verify_chain(&self) -> bool {
        let mut prev = 0u64;
        for (index, event) in self.events.iter().enumerate() {
            let expected_seq = index as u64 + 1;
            if event.seq != expected_seq {
                return false;
            }
            let sum = checksum(
                prev,
                event.seq,
                event.at_ms,
                &event.actor,
                &event.kind,
                &event.subject,
                &event.detail,
            );
            if sum != event.checksum {
                return false;
            }
            prev = event.checksum;
        }
        true
    }

    pub fn by_subject<'a>(&'a self, subject: &'a str) -> impl Iterator<Item = &'a AuditEvent> {
        self.events.iter().filter(move |e| e.subject == subject)
    }

    pub fn by_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a AuditEvent> {
        self.events.iter().filter(move |e| e.kind == kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_with_two() -> AuditLog {
        let mut log = AuditLog::new();
        assert_eq!(log.append(1000, "muse4", "claimed", "task-1", "round 1"), Ok(1));
        assert_eq!(log.append(2000, "muse4", "submitted", "task-1", "branch x"), Ok(2));
        log
    }

    #[test]
    fn append_assigns_monotonic_seq_and_chain_verifies() {
        let log = log_with_two();
        assert_eq!(log.len(), 2);
        assert!(!log.is_empty());
        assert!(log.verify_chain());
        assert_eq!(log.events()[0].actor(), "muse4");
        assert_eq!(log.events()[1].at_ms(), 2000);
    }

    #[test]
    fn invalid_fields_rejected_without_advancing_seq() {
        let mut log = AuditLog::new();
        assert_eq!(
            log.append(0, " ", "claimed", "task-1", "d"),
            Err(AuditError::EmptyField("actor"))
        );
        assert_eq!(
            log.append(0, "a", "claimed", "task-1", "bad\ndetail"),
            Err(AuditError::ControlChar("detail"))
        );
        let long = "x".repeat(MAX_FIELD_BYTES + 1);
        assert_eq!(
            log.append(0, "a", &long, "task-1", "d"),
            Err(AuditError::FieldTooLong("kind"))
        );
        assert!(log.is_empty());
        assert_eq!(log.append(0, "a", "claimed", "task-1", "d"), Ok(1));
    }

    #[test]
    fn tampered_history_fails_verification() {
        let mut log = log_with_two();
        log.events[0].detail = "rewritten".to_string();
        assert!(!log.verify_chain());
    }

    #[test]
    fn queries_filter_by_subject_and_kind() {
        let mut log = log_with_two();
        log.append(3000, "chatgpt", "verdict", "task-2", "approve")
            .expect("append");
        assert_eq!(log.by_subject("task-1").count(), 2);
        assert_eq!(log.by_kind("verdict").count(), 1);
        assert_eq!(log.by_subject("missing").count(), 0);
    }
}
