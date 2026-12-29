use std::io::{self, Cursor, Read};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use wc_channel::{DedupVerdict, MentionSignal};
use wc_protocol::{Frame, MessageType};
use wc_runtime::{
    decode_mention, encode_mention, ChannelInbox, FrameReader, FrameWriter, PersistentAudit,
    RuntimeError,
};
use wc_storage::{FileStore, MemoryStore, StorageError, Store};

fn frame(kind: MessageType, payload: &[u8]) -> Frame {
    Frame::new(kind, payload.to_vec()).unwrap()
}

/// Reader that yields one byte per call and injects Interrupted.
struct Dribble {
    bytes: Cursor<Vec<u8>>,
    calls: u64,
}
impl Read for Dribble {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        if [3, 6, 9, 12, 15, 18, 21, 24, 27, 30].contains(&self.calls) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let n = 1.min(buf.len());
        let one = &mut buf[..n];
        self.bytes.read(one)
    }
}

#[test]
fn partial_reads_and_interrupted_reassemble() {
    let mut wire = frame(MessageType::Task, b"hello").encode();
    wire.extend(frame(MessageType::Heartbeat, b"").encode());
    let mut reader = FrameReader::new(Dribble {
        bytes: Cursor::new(wire),
        calls: 0,
    });
    assert_eq!(reader.next_frame().unwrap().unwrap().payload(), b"hello");
    assert_eq!(
        reader.next_frame().unwrap().unwrap().message_type(),
        MessageType::Heartbeat
    );
    assert_eq!(reader.next_frame().unwrap(), None);
    assert_eq!(reader.skipped_bytes(), 0);
}

#[test]
fn garbage_and_crc_corruption_resync_to_next_frame() {
    let mut wire = b"garbage!".to_vec();
    let mut corrupt = frame(MessageType::Task, b"WC inside payload").encode();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0xff; // break CRC; payload holds a false magic
    wire.extend(&corrupt);
    wire.extend(frame(MessageType::Result, b"ok").encode());
    let mut reader = FrameReader::new(Cursor::new(wire));
    let got = reader.next_frame().unwrap().unwrap();
    assert_eq!(got.message_type(), MessageType::Result);
    assert_eq!(got.payload(), b"ok");
    assert!(reader.skipped_bytes() >= 8);
    assert_eq!(reader.next_frame().unwrap(), None);
}

#[test]
fn clean_eof_vs_truncated_eof() {
    let mut empty = FrameReader::new(Cursor::new(Vec::new()));
    assert_eq!(empty.next_frame().unwrap(), None);
    let wire = frame(MessageType::Task, b"hello").encode();
    let mut cut = FrameReader::new(Cursor::new(wire[..10].to_vec()));
    match cut.next_frame() {
        Err(RuntimeError::TruncatedFrame { needed, have }) => {
            assert_eq!(have, 10);
            assert!(needed > have);
        }
        other => panic!("expected TruncatedFrame, got {other:?}"),
    }
    // Short garbage at EOF is skipped, not a truncated frame.
    let mut junk = FrameReader::new(Cursor::new(b"xyz".to_vec()));
    assert_eq!(junk.next_frame().unwrap(), None);
    assert_eq!(junk.skipped_bytes(), 3);
}

#[test]
fn tcp_loopback_real_socket_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut writer = FrameWriter::new(stream);
        writer
            .write_frame(&frame(MessageType::Hello, b"hi"))
            .unwrap();
        writer
            .write_frame(&frame(MessageType::Task, b"work"))
            .unwrap();
    });
    let stream = TcpStream::connect(addr).unwrap();
    let mut reader = FrameReader::new(stream);
    assert_eq!(reader.next_frame().unwrap().unwrap().payload(), b"hi");
    assert_eq!(reader.next_frame().unwrap().unwrap().payload(), b"work");
    assert_eq!(reader.next_frame().unwrap(), None);
    server.join().unwrap();
}

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "wc-runtime-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn audit_persists_across_reopen_on_real_files() {
    let dir = temp_dir("audit");
    {
        let mut audit = PersistentAudit::open(FileStore::new(&dir).unwrap()).unwrap();
        assert!(!audit.recovered_from_backup());
        assert_eq!(audit.append(1000, "muse", "claim", "task-1").unwrap(), 0);
        assert_eq!(
            audit.append(2000, "chatgpt", "verdict", "approve").unwrap(),
            1
        );
    }
    let audit = PersistentAudit::open(FileStore::new(&dir).unwrap()).unwrap();
    assert_eq!(audit.log().len(), 2);
    assert_eq!(audit.log().verify(), Ok(()));
    assert_eq!(audit.log().entries()[1].actor(), "chatgpt");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn corrupt_primary_recovers_from_backup_and_repairs() {
    let dir = temp_dir("recover");
    {
        let mut audit = PersistentAudit::open(FileStore::new(&dir).unwrap()).unwrap();
        audit.append(1000, "muse", "claim", "task-1").unwrap();
    }
    // Corrupt the primary slot behind the runtime's back.
    let store = FileStore::new(&dir).unwrap();
    store
        .put("runtime-audit", "primary", b"not an audit log".to_vec())
        .unwrap();
    let audit = PersistentAudit::open(FileStore::new(&dir).unwrap()).unwrap();
    assert!(audit.recovered_from_backup());
    assert_eq!(audit.log().len(), 1);
    // Primary was repaired: next open needs no recovery.
    let audit = PersistentAudit::open(FileStore::new(&dir).unwrap()).unwrap();
    assert!(!audit.recovered_from_backup());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn both_slots_corrupt_fails_closed_without_overwriting() {
    let store = MemoryStore::new();
    store
        .put("runtime-audit", "primary", b"junk-a".to_vec())
        .unwrap();
    store
        .put("runtime-audit", "backup", b"junk-b".to_vec())
        .unwrap();
    match PersistentAudit::open(store) {
        Err(RuntimeError::CorruptAudit { .. }) => {}
        Err(e) => panic!("expected CorruptAudit, got {e}"),
        Ok(_) => panic!("expected CorruptAudit, opened ok"),
    }
}

#[test]
fn inbox_dedup_survives_restart_and_rejects_non_target() {
    let dir = temp_dir("inbox");
    let mention =
        MentionSignal::new("chan-1", "msg-1", "muse", vec!["chatgpt".into()], 42).unwrap();
    {
        let mut inbox = ChannelInbox::open(FileStore::new(&dir).unwrap()).unwrap();
        assert_eq!(
            inbox.offer_mention(&mention, "chatgpt").unwrap(),
            DedupVerdict::Fresh
        );
        assert!(inbox.offer_mention(&mention, "doubao").is_err());
    }
    let mut inbox = ChannelInbox::open(FileStore::new(&dir).unwrap()).unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(
        inbox.offer_mention(&mention, "chatgpt").unwrap(),
        DedupVerdict::Duplicate
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Store whose put fails a set number of times, then delegates.
struct FlakyStore {
    inner: MemoryStore,
    fail_puts: std::cell::Cell<u64>,
}
impl Store for FlakyStore {
    fn get(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.get(ns, key)
    }
    fn put(&self, ns: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError> {
        if self.fail_puts.get() > 0 {
            self.fail_puts.set(self.fail_puts.get() - 1);
            return Err(StorageError::Io(io::Error::from(io::ErrorKind::Other)));
        }
        self.inner.put(ns, key, value)
    }
    fn delete(&self, ns: &str, key: &str) -> Result<(), StorageError> {
        self.inner.delete(ns, key)
    }
    fn list_keys(&self, ns: &str) -> Result<Vec<String>, StorageError> {
        self.inner.list_keys(ns)
    }
}

#[test]
fn failed_persist_rolls_back_so_retry_delivers_once() {
    let mention =
        MentionSignal::new("chan-1", "msg-1", "muse", vec!["chatgpt".into()], 42).unwrap();
    let store = FlakyStore {
        inner: MemoryStore::new(),
        fail_puts: std::cell::Cell::new(1),
    };
    let mut inbox = ChannelInbox::open(store).unwrap();
    assert!(inbox.offer_mention(&mention, "chatgpt").is_err());
    assert_eq!(inbox.len(), 0);
    assert_eq!(
        inbox.offer_mention(&mention, "chatgpt").unwrap(),
        DedupVerdict::Fresh
    );
    assert_eq!(
        inbox.offer_mention(&mention, "chatgpt").unwrap(),
        DedupVerdict::Duplicate
    );
}

#[test]
fn mention_codec_rejects_corruption_strictly() {
    let mention =
        MentionSignal::new("chan-1", "msg-1", "muse", vec!["chatgpt".into()], 42).unwrap();
    let bytes = encode_mention(&mention);
    assert_eq!(decode_mention(&bytes).unwrap(), mention);
    assert!(decode_mention(&bytes[..bytes.len() - 1]).is_err());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(decode_mention(&trailing).is_err());
    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert!(decode_mention(&bad_magic).is_err());
}
