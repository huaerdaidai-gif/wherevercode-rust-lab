#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Fewer bytes than a complete frame needs; caller should read more.
    Incomplete {
        needed: usize,
        have: usize,
    },
    BadMagic([u8; 2]),
    UnsupportedVersion(u8),
    UnknownMessageType(u8),
    PayloadTooLarge(usize),
    CrcMismatch {
        expected: u32,
        actual: u32,
    },
}

impl Error {
    /// Stable numeric code for logs/metrics: 1..=6 in declaration order.
    pub fn code(&self) -> u8 {
        match self {
            Self::Incomplete { .. } => 1,
            Self::BadMagic(_) => 2,
            Self::UnsupportedVersion(_) => 3,
            Self::UnknownMessageType(_) => 4,
            Self::PayloadTooLarge(_) => 5,
            Self::CrcMismatch { .. } => 6,
        }
    }

    /// True when more bytes could complete the frame (streaming read),
    /// false for corruption that no amount of extra data can fix.
    pub fn is_incomplete(&self) -> bool {
        matches!(self, Self::Incomplete { .. })
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incomplete { needed, have } => {
                write!(f, "incomplete frame: need {needed} bytes, have {have}")
            }
            Self::BadMagic(m) => write!(f, "bad magic: {m:02x?}"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported version: {v}"),
            Self::UnknownMessageType(t) => write!(f, "unknown message type: {t}"),
            Self::PayloadTooLarge(n) => write!(f, "payload too large: {n} bytes"),
            Self::CrcMismatch { expected, actual } => {
                write!(
                    f,
                    "crc mismatch: expected {expected:#010x}, got {actual:#010x}"
                )
            }
        }
    }
}

impl std::error::Error for Error {}
