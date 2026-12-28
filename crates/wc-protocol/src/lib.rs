//! wc-protocol: terminal kernel wire protocol.
//!
//! Pure framing layer for the zero-quota worker protocol: length-prefixed
//! frame encode/decode with hard limits, a minimal version handshake
//! ([`Version`] + [`Hello`]/[`HelloAck`]), and a typed error enum
//! ([`ProtocolError`]). No IO, no dependencies — bytes in, bytes out.
//!
//! Frame format (little-endian):
//!
//! ```text
//! magic: u32 = 0x57435446 ("WCTF") | version: u16 | kind: u16
//! payload_len: u32 | payload: [u8]
//! ```

use std::fmt;

/// Protocol magic: "WCTF" (WhereverCode Terminal Frame).
pub const MAGIC: u32 = 0x5743_5446;
/// Current protocol version.
pub const VERSION: u16 = 1;
/// Oldest version this implementation can speak.
pub const MIN_VERSION: u16 = 1;
/// Maximum accepted payload size (1 MiB).
pub const MAX_PAYLOAD_LEN: usize = 1024 * 1024;
/// Fixed frame header size: magic + version + kind + payload_len.
pub const HEADER_LEN: usize = 12;

/// Frame kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameKind {
    /// Client hello with its version set.
    Hello,
    /// Server hello acknowledgement.
    HelloAck,
    /// Application data payload.
    Data,
    /// Terminal keepalive.
    Ping,
    /// Keepalive response.
    Pong,
    /// Graceful teardown.
    Goodbye,
}

impl FrameKind {
    pub fn to_u16(self) -> u16 {
        match self {
            FrameKind::Hello => 1,
            FrameKind::HelloAck => 2,
            FrameKind::Data => 3,
            FrameKind::Ping => 4,
            FrameKind::Pong => 5,
            FrameKind::Goodbye => 6,
        }
    }

    pub fn from_u16(v: u16) -> Option<Self> {
        match v {
            1 => Some(FrameKind::Hello),
            2 => Some(FrameKind::HelloAck),
            3 => Some(FrameKind::Data),
            4 => Some(FrameKind::Ping),
            5 => Some(FrameKind::Pong),
            6 => Some(FrameKind::Goodbye),
            _ => None,
        }
    }
}

/// Protocol-level failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// Not enough bytes to form a complete frame yet.
    Incomplete,
    /// Leading magic bytes did not match [`MAGIC`].
    BadMagic(u32),
    /// Payload length exceeds [`MAX_PAYLOAD_LEN`].
    PayloadTooLarge(usize),
    /// Header declares more bytes than the buffer contains.
    TruncatedFrame { declared: usize, have: usize },
    /// Unknown frame kind id.
    UnknownKind(u16),
    /// Peer offered a version below [`MIN_VERSION`] or above the local one.
    VersionMismatch { local: u16, peer: u16 },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::Incomplete => write!(f, "need more bytes for a frame"),
            ProtocolError::BadMagic(m) => write!(f, "bad magic: 0x{m:08x}"),
            ProtocolError::PayloadTooLarge(n) => {
                write!(f, "payload {n} exceeds {MAX_PAYLOAD_LEN}")
            }
            ProtocolError::TruncatedFrame { declared, have } => {
                write!(f, "truncated frame: declared {declared}, have {have}")
            }
            ProtocolError::UnknownKind(k) => write!(f, "unknown frame kind {k}"),
            ProtocolError::VersionMismatch { local, peer } => {
                write!(f, "version mismatch: local {local}, peer {peer}")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// A decoded protocol frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    version: u16,
    kind: FrameKind,
    payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: FrameKind, payload: impl Into<Vec<u8>>) -> Result<Self, ProtocolError> {
        let payload = payload.into();
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(payload.len()));
        }
        Ok(Self {
            version: VERSION,
            kind,
            payload,
        })
    }

    pub fn version(&self) -> u16 {
        self.version
    }
    pub fn kind(&self) -> FrameKind {
        self.kind
    }
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Encode into the wire format (header + payload).
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(HEADER_LEN + self.payload.len());
        buf.extend_from_slice(&MAGIC.to_le_bytes());
        buf.extend_from_slice(&self.version.to_le_bytes());
        buf.extend_from_slice(&self.kind.to_u16().to_le_bytes());
        buf.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(&self.payload);
        buf
    }

    /// Try to decode one frame from the front of `buf`.
    ///
    /// On success the consumed bytes are drained from `buf`.
    /// Returns [`ProtocolError::Incomplete`] (leaving `buf` untouched)
    /// when more bytes are needed.
    pub fn decode(buf: &mut Vec<u8>) -> Result<Self, ProtocolError> {
        if buf.len() < HEADER_LEN {
            return Err(ProtocolError::Incomplete);
        }
        let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if magic != MAGIC {
            return Err(ProtocolError::BadMagic(magic));
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        let kind_raw = u16::from_le_bytes([buf[6], buf[7]]);
        let declared =
            u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
        if declared > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(declared));
        }
        let total = HEADER_LEN + declared;
        if buf.len() < total {
            return Err(ProtocolError::TruncatedFrame {
                declared,
                have: buf.len() - HEADER_LEN,
            });
        }
        let kind = FrameKind::from_u16(kind_raw).ok_or(ProtocolError::UnknownKind(kind_raw))?;
        let payload = buf[HEADER_LEN..total].to_vec();
        buf.drain(..total);
        Ok(Self {
            version,
            kind,
            payload,
        })
    }
}

/// Result of version negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Negotiation {
    /// Both sides settled on this version.
    Agreed(u16),
}

/// Client -> server hello.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    pub min_version: u16,
}

impl Hello {
    pub fn new() -> Self {
        Self {
            version: VERSION,
            min_version: MIN_VERSION,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = self.version.to_le_bytes().to_vec();
        b.extend_from_slice(&self.min_version.to_le_bytes());
        b
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 4 {
            return Err(ProtocolError::Incomplete);
        }
        Ok(Self {
            version: u16::from_le_bytes([payload[0], payload[1]]),
            min_version: u16::from_le_bytes([payload[2], payload[3]]),
        })
    }
}

impl Default for Hello {
    fn default() -> Self {
        Self::new()
    }
}

/// Server -> client hello acknowledgement; carries the agreed version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelloAck {
    pub version: u16,
}

impl HelloAck {
    pub fn encode(&self) -> Vec<u8> {
        self.version.to_le_bytes().to_vec()
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 2 {
            return Err(ProtocolError::Incomplete);
        }
        Ok(Self {
            version: u16::from_le_bytes([payload[0], payload[1]]),
        })
    }
}

/// Server-side version negotiation: accept a [`Hello`], pick the highest
/// common version in `[peer.min, peer.version] ∩ [MIN_VERSION, local]`.
pub fn negotiate(local_max: u16, hello: Hello) -> Result<HelloAck, ProtocolError> {
    if hello.min_version > local_max || hello.version < MIN_VERSION {
        return Err(ProtocolError::VersionMismatch {
            local: local_max,
            peer: hello.version,
        });
    }
    let agreed = hello.version.min(local_max);
    if agreed < hello.min_version {
        return Err(ProtocolError::VersionMismatch {
            local: local_max,
            peer: hello.version,
        });
    }
    Ok(HelloAck { version: agreed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_frame() -> Frame {
        Frame::new(FrameKind::Data, b"hello kernel".to_vec()).unwrap()
    }

    #[test]
    fn roundtrip_encode_decode() {
        let f = data_frame();
        let mut buf = f.encode();
        assert_eq!(buf.len(), HEADER_LEN + f.payload().len());
        let g = Frame::decode(&mut buf).unwrap();
        assert_eq!(f, g);
        assert!(buf.is_empty());
    }

    #[test]
    fn incomplete_when_short_header() {
        let mut buf = data_frame().encode();
        buf.truncate(HEADER_LEN - 1);
        assert_eq!(Frame::decode(&mut buf), Err(ProtocolError::Incomplete));
        assert_eq!(buf.len(), HEADER_LEN - 1);
    }

    #[test]
    fn incomplete_keeps_buffer_for_payload() {
        let mut buf = data_frame().encode();
        buf.truncate(HEADER_LEN + 2);
        match Frame::decode(&mut buf) {
            Err(ProtocolError::TruncatedFrame { declared, have }) => {
                assert_eq!(declared, b"hello kernel".len());
                assert_eq!(have, 2);
            }
            other => panic!("expected TruncatedFrame, got {other:?}"),
        }
    }

    #[test]
    fn bad_magic_rejected() {
        let mut buf = data_frame().encode();
        buf[0] = 0x00;
        assert!(matches!(Frame::decode(&mut buf), Err(ProtocolError::BadMagic(_))));
    }

    #[test]
    fn oversized_payload_rejected_on_encode_and_decode() {
        let big = vec![0u8; MAX_PAYLOAD_LEN + 1];
        assert_eq!(
            Frame::new(FrameKind::Data, big.clone()),
            Err(ProtocolError::PayloadTooLarge(big.len()))
        );
        let mut buf = data_frame().encode();
        buf[8..12].copy_from_slice(&(MAX_PAYLOAD_LEN as u32 + 1).to_le_bytes());
        assert_eq!(
            Frame::decode(&mut buf),
            Err(ProtocolError::PayloadTooLarge(MAX_PAYLOAD_LEN + 1))
        );
    }

    #[test]
    fn unknown_kind_rejected() {
        let mut buf = data_frame().encode();
        buf[6..8].copy_from_slice(&999u16.to_le_bytes());
        assert_eq!(
            Frame::decode(&mut buf),
            Err(ProtocolError::UnknownKind(999))
        );
    }

    #[test]
    fn two_frames_in_one_buffer_drain_sequentially() {
        let mut buf = data_frame().encode();
        buf.extend_from_slice(&Frame::new(FrameKind::Ping, Vec::new()).unwrap().encode());
        assert_eq!(Frame::decode(&mut buf).unwrap().kind(), FrameKind::Data);
        assert_eq!(Frame::decode(&mut buf).unwrap().kind(), FrameKind::Ping);
        assert_eq!(Frame::decode(&mut buf), Err(ProtocolError::Incomplete));
    }

    #[test]
    fn kind_ids_roundtrip() {
        for k in [
            FrameKind::Hello,
            FrameKind::HelloAck,
            FrameKind::Data,
            FrameKind::Ping,
            FrameKind::Pong,
            FrameKind::Goodbye,
        ] {
            assert_eq!(FrameKind::from_u16(k.to_u16()), Some(k));
        }
        assert_eq!(FrameKind::from_u16(0), None);
    }

    #[test]
    fn hello_roundtrip() {
        let h = Hello::new();
        assert_eq!(Hello::decode(&h.encode()).unwrap(), h);
    }

    #[test]
    fn helloack_roundtrip() {
        let a = HelloAck { version: 3 };
        assert_eq!(HelloAck::decode(&a.encode()).unwrap(), a);
    }

    #[test]
    fn negotiate_exact_match() {
        let ack = negotiate(VERSION, Hello::new()).unwrap();
        assert_eq!(ack.version, VERSION);
    }

    #[test]
    fn negotiate_picks_min_of_local_and_peer() {
        let ack = negotiate(
            2,
            Hello {
                version: 5,
                min_version: 2,
            },
        )
        .unwrap();
        assert_eq!(ack.version, 2);
    }

    #[test]
    fn negotiate_rejects_too_new_peer_min() {
        assert!(matches!(
            negotiate(
                VERSION,
                Hello {
                    version: 9,
                    min_version: 9
                }
            ),
            Err(ProtocolError::VersionMismatch { .. })
        ));
    }

    #[test]
    fn negotiate_rejects_peer_below_our_min() {
        assert!(matches!(
            negotiate(
                VERSION,
                Hello {
                    version: 1,
                    min_version: 0
                }
            ),
            Err(ProtocolError::VersionMismatch { .. })
        ));
    }

    #[test]
    fn errors_display() {
        assert!(ProtocolError::Incomplete.to_string().contains("more bytes"));
        assert!(ProtocolError::BadMagic(1).to_string().contains("magic"));
        assert!(ProtocolError::UnknownKind(42).to_string().contains("kind"));
    }
}
