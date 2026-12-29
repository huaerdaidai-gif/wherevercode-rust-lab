# wc-protocol

WhereverCode agent wire protocol crate: framed messages
(magic + version + type + length + payload + CRC32) with
stream-friendly decoding that reports bytes consumed and
distinguishes incomplete input from corruption.

No external dependencies. Run tests with `cargo test`.

Frame format is fixed: big-endian 8-byte header (`WC` + version +
type + u32 BE length) + payload + big-endian CRC32. Helpers:
`MIN_FRAME_LEN`/`MAX_FRAME_LEN`, `MessageType::to_byte`/`all`,
`Error::code`/`is_incomplete`, `Frame::payload_len`/`encoded_len`
and `Frame::decode_exact` (rejects trailing bytes; stream callers
use `Frame::decode`).
