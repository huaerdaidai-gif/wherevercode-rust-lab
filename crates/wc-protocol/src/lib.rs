//! wc-protocol: WhereverCode agent wire protocol.
//!
//! Frame layout (all integers big-endian):
//! ```text
//! offset  size  field
//! 0       2     magic "WC"
//! 2       1     version (currently 1)
//! 3       1     message type
//! 4       4     payload length (u32)
//! 8       N     payload
//! 8+N     4     CRC32 (IEEE) of bytes [0, 8+N)
//! ```

pub const MAGIC: [u8; 2] = *b"WC";
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 8;
pub const CRC_LEN: usize = 4;
/// Reject payloads larger than 16 MiB before allocating.
pub const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
/// Smallest legal frame: header + empty payload + CRC.
pub const MIN_FRAME_LEN: usize = HEADER_LEN + CRC_LEN;
/// Largest legal frame: header + `MAX_PAYLOAD` + CRC.
pub const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_PAYLOAD + CRC_LEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MessageType {
    Hello = 1,
    Task = 2,
    Progress = 3,
    Result = 4,
    Heartbeat = 5,
    Error = 6,
}

impl MessageType {
    /// Wire byte for this type (inverse of `from_byte`).
    pub fn to_byte(self) -> u8 {
        self as u8
    }

    /// Every known message type, in wire-byte order.
    pub fn all() -> [MessageType; 6] {
        [
            Self::Hello,
            Self::Task,
            Self::Progress,
            Self::Result,
            Self::Heartbeat,
            Self::Error,
        ]
    }

    pub fn from_byte(b: u8) -> Result<Self, Error> {
        Ok(match b {
            1 => Self::Hello,
            2 => Self::Task,
            3 => Self::Progress,
            4 => Self::Result,
            5 => Self::Heartbeat,
            6 => Self::Error,
            other => return Err(Error::UnknownMessageType(other)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// A protocol frame. Fields are private so the only construction paths
/// (`Frame::new` and `Frame::decode`) both enforce `MAX_PAYLOAD`; there is
/// no public way to build a frame whose payload exceeds the limit.
pub struct Frame {
    message_type: MessageType,
    payload: Vec<u8>,
}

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

impl Frame {
    pub fn new(message_type: MessageType, payload: Vec<u8>) -> Result<Self, Error> {
        if payload.len() > MAX_PAYLOAD {
            return Err(Error::PayloadTooLarge(payload.len()));
        }
        Ok(Self {
            message_type,
            payload,
        })
    }

    pub fn message_type(&self) -> MessageType {
        self.message_type
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    pub fn payload_len(&self) -> usize {
        self.payload.len()
    }

    /// Total encoded size: header + payload + CRC.
    pub fn encoded_len(&self) -> usize {
        HEADER_LEN + self.payload.len() + CRC_LEN
    }

    pub fn encode(&self) -> Vec<u8> {
        // Invariant from the private fields: payload.len() <= MAX_PAYLOAD.
        debug_assert!(self.payload.len() <= MAX_PAYLOAD);
        let mut out = Vec::with_capacity(HEADER_LEN + self.payload.len() + CRC_LEN);
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(self.message_type as u8);
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.payload);
        let crc = crc32(&out);
        out.extend_from_slice(&crc.to_be_bytes());
        out
    }

    /// Decode one frame from the front of `buf`.
    /// Returns the frame and bytes consumed, so stream callers can
    /// keep any trailing bytes for the next frame.
    pub fn decode(buf: &[u8]) -> Result<(Self, usize), Error> {
        if buf.len() < HEADER_LEN {
            return Err(Error::Incomplete {
                needed: HEADER_LEN,
                have: buf.len(),
            });
        }
        let magic = [buf[0], buf[1]];
        if magic != MAGIC {
            return Err(Error::BadMagic(magic));
        }
        if buf[2] != VERSION {
            return Err(Error::UnsupportedVersion(buf[2]));
        }
        let message_type = MessageType::from_byte(buf[3])?;
        let len = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        if len > MAX_PAYLOAD {
            return Err(Error::PayloadTooLarge(len));
        }
        let total = HEADER_LEN + len + CRC_LEN;
        if buf.len() < total {
            return Err(Error::Incomplete {
                needed: total,
                have: buf.len(),
            });
        }
        let expected = u32::from_be_bytes([
            buf[HEADER_LEN + len],
            buf[HEADER_LEN + len + 1],
            buf[HEADER_LEN + len + 2],
            buf[HEADER_LEN + len + 3],
        ]);
        let actual = crc32(&buf[..HEADER_LEN + len]);
        if actual != expected {
            return Err(Error::CrcMismatch { expected, actual });
        }
        Ok((
            Self {
                message_type,
                payload: buf[HEADER_LEN..HEADER_LEN + len].to_vec(),
            },
            total,
        ))
    }
}

impl Frame {
    /// Decode a buffer that must contain exactly one frame and nothing
    /// else. Trailing bytes are rejected as `BadMagic` on the surplus
    /// (reported via `Incomplete` with needed < have is avoided: callers
    /// wanting stream behaviour use `decode`).
    ///
    /// Validation order is fixed: length, magic, version, type,
    /// payload limit, completeness, CRC, then exactness.
    pub fn decode_exact(buf: &[u8]) -> Result<Self, Error> {
        let (frame, consumed) = Self::decode(buf)?;
        if consumed != buf.len() {
            return Err(Error::BadMagic([
                buf[consumed],
                buf.get(consumed + 1).copied().unwrap_or(0),
            ]));
        }
        Ok(frame)
    }
}

/// CRC32 IEEE (polynomial 0xEDB88320), table-free bitwise implementation.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
