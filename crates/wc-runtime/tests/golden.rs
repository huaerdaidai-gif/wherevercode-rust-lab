//! Compatibility golden vectors for the `WCM1` mention layout and
//! the `WCD1` dedup ledger record. These bytes are the frozen
//! migration contract: changing them silently would strand stored
//! inboxes, so a layout change needs a new magic instead. Values
//! were computed independently of this crate and pinned here.

use wc_channel::{DedupVerdict, MentionSignal};
use wc_runtime::{decode_mention, encode_mention, ChannelInbox};
use wc_storage::MemoryStore;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn golden_mention() -> MentionSignal {
    MentionSignal::new(
        "chan-1",
        "msg-1",
        "muse",
        vec!["chatgpt".to_owned(), "doubao".to_owned()],
        1_700_000_000_000,
    )
    .unwrap()
}

#[test]
fn golden_mention_bytes() {
    let bytes = encode_mention(&golden_mention());
    assert_eq!(bytes.len(), 64);
    assert_eq!(
        hex(&bytes),
        "57434d310068e5cf8b010000060000006368616e2d31050000006d73672d31040000006d75736502000000070000006368617467707406000000646f7562616f"
    );
    assert_eq!(decode_mention(&bytes).unwrap(), golden_mention());
}

#[test]
fn golden_dedup_ledger_record_survives_reopen() {
    let mut inbox = ChannelInbox::open(MemoryStore::new()).unwrap();
    assert_eq!(
        inbox.offer_mention(&golden_mention(), "chatgpt").unwrap(),
        DedupVerdict::Fresh
    );
    let store = inbox.into_store();
    // The stored record itself is pinned: WCD1 + count + fields.
    use wc_storage::Store;
    let stored = store.get("runtime-inbox", "dedup-ledger").unwrap().unwrap();
    assert_eq!(
        hex(&stored),
        "5743443101000000060000006368616e2d31050000006d73672d310700000063686174677074"
    );
    // And the pinned bytes reopen as a duplicate, not a fresh wake.
    let mut reopened = ChannelInbox::open(store).unwrap();
    assert_eq!(
        reopened
            .offer_mention(&golden_mention(), "chatgpt")
            .unwrap(),
        DedupVerdict::Duplicate
    );
}
