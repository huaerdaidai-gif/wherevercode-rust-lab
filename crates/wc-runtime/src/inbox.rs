use std::collections::BTreeSet;

use wc_channel::{DedupKey, DedupLedger, DedupVerdict, MentionSignal, SignalError};
use wc_storage::Store;

use crate::mention_codec::Cursor;
use crate::RuntimeError;

const NAMESPACE: &str = "runtime-inbox";
const LEDGER_KEY: &str = "dedup-ledger";
const LEDGER_MAGIC: &[u8; 4] = b"WCD1";
/// Refuse absurd stored ledgers before allocating: each key needs
/// at least 3 length prefixes (12 bytes) in the record.
const MAX_LEDGER_KEYS: usize = 1_000_000;

/// A [`DedupLedger`] persisted through a [`Store`], so mention
/// dedup survives process restart. The stored `WCD1` record is
/// deterministic: keys sorted by (channel, message, seat), each
/// field u32 LE length + UTF-8.
pub struct ChannelInbox<S: Store> {
    store: S,
    ledger: DedupLedger,
    keys: BTreeSet<(String, String, String)>,
}

fn encode_ledger(keys: &BTreeSet<(String, String, String)>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(LEDGER_MAGIC);
    out.extend_from_slice(&(keys.len() as u32).to_le_bytes());
    for (channel, message, seat) in keys {
        for field in [channel, message, seat] {
            out.extend_from_slice(&(field.len() as u32).to_le_bytes());
            out.extend_from_slice(field.as_bytes());
        }
    }
    out
}

fn decode_ledger(bytes: &[u8]) -> Result<BTreeSet<(String, String, String)>, RuntimeError> {
    let mut cur = Cursor { bytes, pos: 0 };
    if cur.take(4)? != LEDGER_MAGIC {
        return Err(RuntimeError::CorruptInbox("bad dedup ledger magic"));
    }
    let count = cur.u32()? as usize;
    if count > MAX_LEDGER_KEYS || count > bytes.len() / 12 + 1 {
        return Err(RuntimeError::CorruptInbox(
            "dedup ledger count out of range",
        ));
    }
    let mut keys = BTreeSet::new();
    for _ in 0..count {
        let key = (cur.string()?, cur.string()?, cur.string()?);
        // Re-validate through the channel constructor: a stored
        // record must not smuggle in ids the live path rejects.
        DedupKey::new(key.0.clone(), key.1.clone(), key.2.clone())?;
        if !keys.insert(key) {
            return Err(RuntimeError::CorruptInbox("duplicate key in dedup ledger"));
        }
    }
    if cur.pos != bytes.len() {
        return Err(RuntimeError::CorruptInbox(
            "trailing bytes after dedup ledger",
        ));
    }
    Ok(keys)
}

impl<S: Store> ChannelInbox<S> {
    /// Open the persisted inbox. A corrupt stored record fails
    /// closed and is left untouched for inspection/repair.
    pub fn open(store: S) -> Result<Self, RuntimeError> {
        let keys = match store.get(NAMESPACE, LEDGER_KEY)? {
            Some(bytes) => decode_ledger(&bytes)?,
            None => BTreeSet::new(),
        };
        let mut ledger = DedupLedger::new();
        for (channel, message, seat) in &keys {
            ledger.offer(DedupKey::new(
                channel.clone(),
                message.clone(),
                seat.clone(),
            )?);
        }
        Ok(Self {
            store,
            ledger,
            keys,
        })
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn into_store(self) -> S {
        self.store
    }

    /// Offer one dedup key. `Fresh` is returned only after the new
    /// ledger is persisted; if persisting fails the in-memory
    /// insert is rolled back and the error returned, so a retry
    /// can still be offered.
    ///
    /// This is durable dedup, not end-to-end exactly-once
    /// delivery: the dedup record and the caller's actual signal
    /// dispatch are not one transaction. A crash after the record
    /// persists but before the caller dispatches leaves the key
    /// recorded, so after restart it reads `Duplicate` even
    /// though the signal may never have been dispatched. Callers
    /// needing exactly-once must layer a recoverable pending/ack
    /// state machine on top.
    ///
    /// A new key at the ledger capacity is refused with
    /// [`RuntimeError::InboxFull`] before anything is persisted
    /// (the write cap matches the read cap in `decode_ledger`, so
    /// a stored ledger always reopens); an existing key still
    /// returns `Duplicate` at capacity.
    pub fn offer(&mut self, key: DedupKey) -> Result<DedupVerdict, RuntimeError> {
        self.offer_capped(key, MAX_LEDGER_KEYS)
    }

    fn offer_capped(&mut self, key: DedupKey, limit: usize) -> Result<DedupVerdict, RuntimeError> {
        if self.ledger.contains(&key) {
            return Ok(DedupVerdict::Duplicate);
        }
        if self.keys.len() >= limit {
            return Err(RuntimeError::InboxFull { limit });
        }
        let tuple = (
            key.channel_id().to_owned(),
            key.message_id().to_owned(),
            key.seat_id().to_owned(),
        );
        self.keys.insert(tuple.clone());
        if let Err(e) = self
            .store
            .put(NAMESPACE, LEDGER_KEY, encode_ledger(&self.keys))
        {
            self.keys.remove(&tuple);
            return Err(e.into());
        }
        Ok(self.ledger.offer(key))
    }

    /// Offer a mention for one target seat: builds the dedup key
    /// from the mention (rejecting seats it does not name) and
    /// applies [`Self::offer`].
    pub fn offer_mention(
        &mut self,
        mention: &MentionSignal,
        seat_id: &str,
    ) -> Result<DedupVerdict, RuntimeError> {
        if !mention.mentions(seat_id) {
            return Err(SignalError::NotMentionTarget.into());
        }
        self.offer(mention.dedup_key_for(seat_id)?)
    }
}

impl<S: Store> std::fmt::Debug for ChannelInbox<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelInbox")
            .field("keys", &self.keys.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wc_storage::MemoryStore;

    fn key(message: &str) -> DedupKey {
        DedupKey::new("c", message, "s").unwrap()
    }

    #[test]
    fn capacity_boundary_last_fits_overflow_refused_reopens() {
        // Same code path as offer() with the production cap; a
        // small limit keeps the boundary test fast. decode_ledger
        // rejects count > MAX_LEDGER_KEYS and offer() caps at the
        // same constant, so write and read caps cannot diverge.
        let mut inbox = ChannelInbox::open(MemoryStore::new()).unwrap();
        assert_eq!(
            inbox.offer_capped(key("m0"), 2).unwrap(),
            DedupVerdict::Fresh
        );
        // Last key inside the cap fills the ledger and reopens.
        assert_eq!(
            inbox.offer_capped(key("m1"), 2).unwrap(),
            DedupVerdict::Fresh
        );
        assert_eq!(inbox.len(), 2);
        let mut inbox = ChannelInbox::open(inbox.into_store()).unwrap();
        assert_eq!(inbox.len(), 2);
        // At capacity: existing is Duplicate, new is refused
        // before persisting, ledger unchanged and still reopens.
        assert_eq!(
            inbox.offer_capped(key("m0"), 2).unwrap(),
            DedupVerdict::Duplicate
        );
        match inbox.offer_capped(key("overflow"), 2) {
            Err(RuntimeError::InboxFull { limit }) => assert_eq!(limit, 2),
            other => panic!("expected InboxFull, got {other:?}"),
        }
        assert_eq!(inbox.len(), 2);
        let inbox = ChannelInbox::open(inbox.into_store()).unwrap();
        assert_eq!(inbox.len(), 2);
    }
}
