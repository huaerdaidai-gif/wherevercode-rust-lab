use std::fmt;
use std::io;

use wc_audit::DecodeError;
use wc_channel::SignalError;
use wc_storage::StorageError;

/// Failures of the real-IO runtime layer.
#[derive(Debug)]
pub enum RuntimeError {
    /// Underlying stream IO failed. Buffered partial frame bytes are
    /// kept, so the caller may retry `next_frame`.
    Io(io::Error),
    /// A protocol error that resync could not recover from within
    /// the buffered bytes (currently only surfaced for a truncated
    /// frame at EOF via [`RuntimeError::TruncatedFrame`]).
    Protocol(wc_protocol::Error),
    /// The durable store failed.
    Storage(StorageError),
    /// Stored audit bytes did not parse.
    AuditDecode(DecodeError),
    /// Stored audit bytes parsed but the hash chain broke at `seq`.
    AuditVerify { seq: u64 },
    /// Both audit slots are present but neither parses and
    /// verifies. Nothing was overwritten.
    CorruptAudit { primary: String, backup: String },
    /// Stored inbox bytes did not parse. Nothing was overwritten.
    CorruptInbox(&'static str),
    /// The dedup ledger already holds the maximum number of keys
    /// the stored record may contain; a new key was refused before
    /// persisting, so memory and disk are unchanged. Existing keys
    /// still report `Duplicate`.
    InboxFull { limit: usize },
    /// A decoded mention failed channel validation.
    Signal(SignalError),
    /// EOF arrived in the middle of a frame.
    TruncatedFrame { needed: usize, have: usize },
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io error: {e}"),
            Self::Protocol(e) => write!(f, "protocol error: {e}"),
            Self::Storage(e) => write!(f, "storage error: {e}"),
            Self::AuditDecode(e) => write!(f, "audit decode error: {e}"),
            Self::AuditVerify { seq } => write!(f, "audit chain broken at seq {seq}"),
            Self::CorruptAudit { primary, backup } => {
                write!(
                    f,
                    "audit corrupt in both slots (primary: {primary}; backup: {backup})"
                )
            }
            Self::CorruptInbox(why) => write!(f, "corrupt inbox: {why}"),
            Self::InboxFull { limit } => {
                write!(f, "inbox dedup ledger full: {limit} keys")
            }
            Self::Signal(e) => write!(f, "signal error: {e}"),
            Self::TruncatedFrame { needed, have } => {
                write!(
                    f,
                    "truncated frame at EOF: need {needed} bytes, have {have}"
                )
            }
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Protocol(e) => Some(e),
            Self::Storage(e) => Some(e),
            Self::AuditDecode(e) => Some(e),
            Self::Signal(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for RuntimeError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<StorageError> for RuntimeError {
    fn from(e: StorageError) -> Self {
        Self::Storage(e)
    }
}

impl From<SignalError> for RuntimeError {
    fn from(e: SignalError) -> Self {
        Self::Signal(e)
    }
}
