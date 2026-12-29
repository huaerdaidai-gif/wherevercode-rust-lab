use std::io::{self, Cursor, Read};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use wc_channel::{DedupVerdict, MentionSignal};
use wc_protocol::{Frame, MessageType, MAGIC, VERSION};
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
fn pseudo_header_before_valid_frame_recovers_at_eof() {
    // A pseudo-header with valid magic/version/type declaring far
    // more payload than ever arrives, followed by a complete valid
    // frame and EOF: the valid frame must be recovered, not
    // swallowed as a truncated frame.
    let mut wire = Vec::new();
    wire.extend_from_slice(&MAGIC);
    wire.push(VERSION);
    wire.push(MessageType::Task.to_byte());
    wire.extend_from_slice(&4096u32.to_be_bytes());
    wire.extend(frame(MessageType::Result, b"ok").encode());
    wire.extend(frame(MessageType::Heartbeat, b"").encode());
    let mut reader = FrameReader::new(Cursor::new(wire));
    let got = reader.next_frame().unwrap().unwrap();
    assert_eq!(got.message_type(), MessageType::Result);
    assert_eq!(got.payload(), b"ok");
    assert_eq!(reader.skipped_bytes(), 8);
    assert_eq!(
        reader.next_frame().unwrap().unwrap().message_type(),
        MessageType::Heartbeat
    );
    assert_eq!(reader.next_frame().unwrap(), None);

    // Same pseudo-header with no later valid frame stays a
    // truncated frame at EOF.
    let mut wire = Vec::new();
    wire.extend_from_slice(&MAGIC);
    wire.push(VERSION);
    wire.push(MessageType::Task.to_byte());
    wire.extend_from_slice(&4096u32.to_be_bytes());
    wire.extend_from_slice(b"short");
    let mut reader = FrameReader::new(Cursor::new(wire));
    match reader.next_frame() {
        Err(RuntimeError::TruncatedFrame { needed, have }) => {
            assert_eq!(have, 13);
            assert!(needed > have);
        }
        other => panic!("expected TruncatedFrame, got {other:?}"),
    }
}

#[test]
fn fragmented_frame_with_embedded_frame_payload_is_not_resynced() {
    // A genuine frame arriving byte by byte whose payload is itself
    // a complete valid frame: while the stream is open the reader
    // must wait for the outer frame, not resync into its payload.
    let inner = frame(MessageType::Result, b"inner").encode();
    let wire = frame(MessageType::Task, &inner).encode();
    let mut reader = FrameReader::new(Dribble {
        bytes: Cursor::new(wire),
        calls: 0,
    });
    let got = reader.next_frame().unwrap().unwrap();
    assert_eq!(got.message_type(), MessageType::Task);
    assert_eq!(got.payload(), inner.as_slice());
    assert_eq!(reader.skipped_bytes(), 0);
    assert_eq!(reader.next_frame().unwrap(), None);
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
fn single_valid_slot_repairs_missing_slot_both_directions() {
    // Primary valid, backup missing: open repairs backup so the
    // log is redundant again, not single-copy.
    let mut audit = PersistentAudit::open(MemoryStore::new()).unwrap();
    audit.append(1000, "muse", "claim", "task-1").unwrap();
    let store = audit.into_store();
    store.delete("runtime-audit", "backup").unwrap();
    assert!(store.get("runtime-audit", "backup").unwrap().is_none());
    let audit = PersistentAudit::open(store).unwrap();
    assert!(!audit.recovered_from_backup());
    assert_eq!(audit.log().len(), 1);
    let store = audit.into_store();
    assert_eq!(
        store.get("runtime-audit", "backup").unwrap(),
        store.get("runtime-audit", "primary").unwrap()
    );

    // Backup valid, primary missing: open repairs primary.
    store.delete("runtime-audit", "primary").unwrap();
    let audit = PersistentAudit::open(store).unwrap();
    assert!(audit.recovered_from_backup());
    assert_eq!(audit.log().len(), 1);
    let store = audit.into_store();
    assert_eq!(
        store.get("runtime-audit", "primary").unwrap(),
        store.get("runtime-audit", "backup").unwrap()
    );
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

/// Store that fails puts to one named key while armed.
struct FailKeyStore {
    inner: MemoryStore,
    fail_key: std::rc::Rc<std::cell::Cell<bool>>,
}
impl Store for FailKeyStore {
    fn get(&self, ns: &str, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.get(ns, key)
    }
    fn put(&self, ns: &str, key: &str, value: Vec<u8>) -> Result<(), StorageError> {
        if self.fail_key.get() && key == "primary" {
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
fn backup_newer_than_primary_is_recovered_not_lost() {
    // Real fault injection: backup.put lands, primary.put fails.
    // Append errors and memory stays at 1 entry, but reopen must
    // arbitrate to the newer backup, not drop the entry.
    let arm = std::rc::Rc::new(std::cell::Cell::new(false));
    let store = FailKeyStore {
        inner: MemoryStore::new(),
        fail_key: arm.clone(),
    };
    let mut audit = PersistentAudit::open(store).unwrap();
    assert_eq!(audit.append(1000, "muse", "claim", "task-1").unwrap(), 0);
    arm.set(true);
    assert!(audit.append(2000, "chatgpt", "verdict", "approve").is_err());
    assert_eq!(audit.log().len(), 1);
    arm.set(false);
    let store = audit.into_store();
    let mut reopened = PersistentAudit::open(store).unwrap();
    assert!(reopened.recovered_from_backup());
    assert_eq!(reopened.log().len(), 2);
    assert_eq!(reopened.log().entries()[1].action(), "verdict");
    assert_eq!(reopened.append(3000, "muse", "merge", "main").unwrap(), 2);
    assert_eq!(reopened.log().verify(), Ok(()));
}

#[test]
fn crash_between_slot_writes_recovers_newest_on_reopen() {
    let store = FailKeyStore {
        inner: MemoryStore::new(),
        fail_key: std::rc::Rc::new(std::cell::Cell::new(false)),
    };
    let mut audit = PersistentAudit::open(store).unwrap();
    audit.append(1000, "muse", "claim", "task-1").unwrap();
    // Arm failure through a second append attempt on a store we
    // control: swap is not available, so simulate the crash state
    // directly: backup = 2-entry log, primary = its 1-entry prefix.
    let mut newer = audit.log().clone();
    newer.append(2000, "chatgpt", "verdict", "approve");
    let store = audit.into_store();
    store
        .inner
        .put("runtime-audit", "backup", newer.to_bytes())
        .unwrap();
    let mut reopened = PersistentAudit::open(store).unwrap();
    assert!(reopened.recovered_from_backup());
    assert_eq!(reopened.log().len(), 2);
    assert_eq!(reopened.log().entries()[1].action(), "verdict");
    // Next append continues the sequence, no dup or gap.
    assert_eq!(reopened.append(3000, "muse", "merge", "main").unwrap(), 2);
    assert_eq!(reopened.log().verify(), Ok(()));
}

#[test]
fn diverged_valid_slots_fail_closed() {
    let store = MemoryStore::new();
    let mut a = wc_audit::AuditLog::new();
    a.append(1000, "muse", "claim", "task-1");
    let mut b = wc_audit::AuditLog::new();
    b.append(1000, "chatgpt", "claim", "task-1");
    store.put("runtime-audit", "primary", a.to_bytes()).unwrap();
    store.put("runtime-audit", "backup", b.to_bytes()).unwrap();
    match PersistentAudit::open(store) {
        Err(RuntimeError::CorruptAudit { .. }) => {}
        Err(e) => panic!("expected CorruptAudit, got {e}"),
        Ok(_) => panic!("expected CorruptAudit, opened ok"),
    }
}
