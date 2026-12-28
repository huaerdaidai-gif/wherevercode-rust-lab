//! wc-channel: channel realtime signaling type layer.
//!
//! Pure types + validation for the zero-quota signaling semantics:
//! [`MentionSignal`], [`WakeEvent`], [`Presence`], and the dedup key
//! ([`DedupKey`]: channel_id + message_id + seat_id) with idempotency
//! verdicts via [`DedupLedger`]. No network IO, no model calls.
//!
//! All fields are private with read-only accessors; construction goes
//! through validating constructors so invalid signals cannot exist.

use std::collections::HashSet;
use std::fmt;

/// Maximum accepted length (bytes) for any identifier field.
pub const MAX_ID_LEN: usize = 128;
/// Maximum number of seats a single mention may target.
pub const MAX_MENTION_TARGETS: usize = 64;

/// Validation failures for signaling types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignalError {
    /// An identifier field was empty.
    EmptyId(&'static str),
    /// An identifier field exceeded [`MAX_ID_LEN`].
    IdTooLong(&'static str),
    /// An identifier contained whitespace or control characters.
    IdInvalidChars(&'static str),
    /// A mention named no target seats.
    NoTargets,
    /// A mention named more than [`MAX_MENTION_TARGETS`] target seats.
    TooManyTargets,
    /// A mention named the same target seat twice.
    DuplicateTarget,
    /// A timestamp was zero (unset) where a real instant is required.
    ZeroTimestamp(&'static str),
    /// A wake was requested for a seat the mention does not name.
    NotMentionTarget,
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SignalError::EmptyId(field) => write!(f, "{field} must not be empty"),
            SignalError::IdTooLong(field) => {
                write!(f, "{field} exceeds {MAX_ID_LEN} bytes")
            }
            SignalError::IdInvalidChars(field) => {
                write!(f, "{field} contains whitespace/control characters")
            }
            SignalError::NoTargets => write!(f, "mention must name at least one target"),
            SignalError::TooManyTargets => {
                write!(f, "mention exceeds {MAX_MENTION_TARGETS} targets")
            }
            SignalError::DuplicateTarget => write!(f, "mention repeats a target seat"),
            SignalError::ZeroTimestamp(field) => write!(f, "{field} must not be zero"),
            SignalError::NotMentionTarget => {
                write!(f, "seat is not a target of this mention")
            }
        }
    }
}

impl std::error::Error for SignalError {}

fn validate_id(field: &'static str, value: &str) -> Result<(), SignalError> {
    if value.is_empty() {
        return Err(SignalError::EmptyId(field));
    }
    if value.len() > MAX_ID_LEN {
        return Err(SignalError::IdTooLong(field));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(SignalError::IdInvalidChars(field));
    }
    Ok(())
}

fn validate_ts(field: &'static str, value: u64) -> Result<(), SignalError> {
    if value == 0 {
        return Err(SignalError::ZeroTimestamp(field));
    }
    Ok(())
}

/// Dedup / idempotency key: one signal delivery to one seat for one
/// message in one channel. Re-delivering the same key is a no-op.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DedupKey {
    channel_id: String,
    message_id: String,
    seat_id: String,
}

impl DedupKey {
    pub fn new(
        channel_id: impl Into<String>,
        message_id: impl Into<String>,
        seat_id: impl Into<String>,
    ) -> Result<Self, SignalError> {
        let key = Self {
            channel_id: channel_id.into(),
            message_id: message_id.into(),
            seat_id: seat_id.into(),
        };
        validate_id("channel_id", &key.channel_id)?;
        validate_id("message_id", &key.message_id)?;
        validate_id("seat_id", &key.seat_id)?;
        Ok(key)
    }

    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }
    pub fn message_id(&self) -> &str {
        &self.message_id
    }
    pub fn seat_id(&self) -> &str {
        &self.seat_id
    }
}

/// Outcome of offering a [`DedupKey`] to a [`DedupLedger`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupVerdict {
    /// First sighting: process the signal.
    Fresh,
    /// Already seen: drop it, processing again would double-fire.
    Duplicate,
}

/// In-memory idempotency ledger over [`DedupKey`]s. Pure state, no IO;
/// persistence/transport belong to the caller.
#[derive(Debug, Default)]
pub struct DedupLedger {
    seen: HashSet<DedupKey>,
}

impl DedupLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record `key`; [`DedupVerdict::Fresh`] only the first time.
    pub fn offer(&mut self, key: DedupKey) -> DedupVerdict {
        if self.seen.insert(key) {
            DedupVerdict::Fresh
        } else {
            DedupVerdict::Duplicate
        }
    }

    /// Whether `key` was already offered, without recording it.
    pub fn contains(&self, key: &DedupKey) -> bool {
        self.seen.contains(key)
    }

    pub fn len(&self) -> usize {
        self.seen.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
}

/// A mention signal: `from_seat` named `targets` in one channel message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionSignal {
    channel_id: String,
    message_id: String,
    from_seat: String,
    targets: Vec<String>,
    sent_at_ms: u64,
}

impl MentionSignal {
    pub fn new(
        channel_id: impl Into<String>,
        message_id: impl Into<String>,
        from_seat: impl Into<String>,
        targets: Vec<String>,
        sent_at_ms: u64,
    ) -> Result<Self, SignalError> {
        let signal = Self {
            channel_id: channel_id.into(),
            message_id: message_id.into(),
            from_seat: from_seat.into(),
            targets,
            sent_at_ms,
        };
        validate_id("channel_id", &signal.channel_id)?;
        validate_id("message_id", &signal.message_id)?;
        validate_id("from_seat", &signal.from_seat)?;
        validate_ts("sent_at_ms", signal.sent_at_ms)?;
        if signal.targets.is_empty() {
            return Err(SignalError::NoTargets);
        }
        if signal.targets.len() > MAX_MENTION_TARGETS {
            return Err(SignalError::TooManyTargets);
        }
        let mut unique = HashSet::new();
        for target in &signal.targets {
            validate_id("target_seat", target)?;
            if !unique.insert(target.as_str()) {
                return Err(SignalError::DuplicateTarget);
            }
        }
        Ok(signal)
    }

    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }
    pub fn message_id(&self) -> &str {
        &self.message_id
    }
    pub fn from_seat(&self) -> &str {
        &self.from_seat
    }
    pub fn targets(&self) -> &[String] {
        &self.targets
    }
    pub fn sent_at_ms(&self) -> u64 {
        self.sent_at_ms
    }

    /// Whether this mention names `seat_id`.
    pub fn mentions(&self, seat_id: &str) -> bool {
        self.targets.iter().any(|t| t == seat_id)
    }

    /// Dedup key for delivering this mention to `seat_id`.
    pub fn dedup_key_for(&self, seat_id: &str) -> Result<DedupKey, SignalError> {
        DedupKey::new(
            self.channel_id.clone(),
            self.message_id.clone(),
            seat_id.to_owned(),
        )
    }
}

/// Why a seat is being woken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WakeReason {
    /// Named in a mention.
    Mention,
    /// A task was assigned to the seat.
    TaskAssigned,
    /// Rework was requested on the seat's task.
    ReworkRequested,
    /// An approval card blocks the seat's task.
    ApprovalBlocked,
}

/// A wake event for one seat. Carries its own dedup key so a re-delivered
/// wake cannot start duplicate work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeEvent {
    seat_id: String,
    reason: WakeReason,
    dedup_key: DedupKey,
    issued_at_ms: u64,
}

impl WakeEvent {
    pub fn new(
        seat_id: impl Into<String>,
        reason: WakeReason,
        dedup_key: DedupKey,
        issued_at_ms: u64,
    ) -> Result<Self, SignalError> {
        let event = Self {
            seat_id: seat_id.into(),
            reason,
            dedup_key,
            issued_at_ms,
        };
        validate_id("seat_id", &event.seat_id)?;
        validate_ts("issued_at_ms", event.issued_at_ms)?;
        // The wake must be addressed to the seat its dedup key names,
        // otherwise idempotency would be tracked against the wrong seat.
        if event.dedup_key.seat_id() != event.seat_id {
            return Err(SignalError::IdInvalidChars("dedup_key.seat_id"));
        }
        Ok(event)
    }

    /// Build a wake directly from a mention naming this seat.
    ///
    /// Rejected with [`SignalError::NotMentionTarget`] when `seat_id` is
    /// not in the mention's target list, so a mention can never wake a
    /// seat it did not name.
    pub fn from_mention(
        mention: &MentionSignal,
        seat_id: &str,
        issued_at_ms: u64,
    ) -> Result<Self, SignalError> {
        if !mention.mentions(seat_id) {
            return Err(SignalError::NotMentionTarget);
        }
        Self::new(
            seat_id.to_owned(),
            WakeReason::Mention,
            mention.dedup_key_for(seat_id)?,
            issued_at_ms,
        )
    }

    pub fn seat_id(&self) -> &str {
        &self.seat_id
    }
    pub fn reason(&self) -> WakeReason {
        self.reason
    }
    pub fn dedup_key(&self) -> &DedupKey {
        &self.dedup_key
    }
    pub fn issued_at_ms(&self) -> u64 {
        self.issued_at_ms
    }
}

/// Presence state of a seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresenceState {
    Online,
    Busy,
    Away,
    Offline,
}

/// A presence heartbeat snapshot for one seat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Presence {
    seat_id: String,
    state: PresenceState,
    heartbeat_at_ms: u64,
}

impl Presence {
    pub fn new(
        seat_id: impl Into<String>,
        state: PresenceState,
        heartbeat_at_ms: u64,
    ) -> Result<Self, SignalError> {
        let presence = Self {
            seat_id: seat_id.into(),
            state,
            heartbeat_at_ms,
        };
        validate_id("seat_id", &presence.seat_id)?;
        validate_ts("heartbeat_at_ms", presence.heartbeat_at_ms)?;
        Ok(presence)
    }

    pub fn seat_id(&self) -> &str {
        &self.seat_id
    }
    pub fn state(&self) -> PresenceState {
        self.state
    }
    pub fn heartbeat_at_ms(&self) -> u64 {
        self.heartbeat_at_ms
    }

    /// Whether the heartbeat is stale at `now_ms` given `ttl_ms`.
    /// A heartbeat from the future (clock skew) counts as fresh.
    pub fn is_stale(&self, now_ms: u64, ttl_ms: u64) -> bool {
        now_ms.saturating_sub(self.heartbeat_at_ms) > ttl_ms
    }

    /// Effective state at `now_ms`: a stale heartbeat reads as offline
    /// regardless of the last reported state.
    pub fn effective_state(&self, now_ms: u64, ttl_ms: u64) -> PresenceState {
        if self.is_stale(now_ms, ttl_ms) {
            PresenceState::Offline
        } else {
            self.state
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mention() -> MentionSignal {
        MentionSignal::new(
            "chan-1",
            "msg-1",
            "muse",
            vec!["muse2".to_owned(), "muse3".to_owned()],
            1_700_000_000_000,
        )
        .unwrap()
    }

    #[test]
    fn mention_normal_accessors_and_targets() {
        let m = mention();
        assert_eq!(m.channel_id(), "chan-1");
        assert_eq!(m.message_id(), "msg-1");
        assert_eq!(m.from_seat(), "muse");
        assert_eq!(m.targets(), ["muse2", "muse3"]);
        assert!(m.mentions("muse2"));
        assert!(!m.mentions("muse4"));
    }

    #[test]
    fn duplicate_signal_is_idempotent_per_seat() {
        let m = mention();
        let mut ledger = DedupLedger::new();
        let key = m.dedup_key_for("muse2").unwrap();
        assert_eq!(ledger.offer(key.clone()), DedupVerdict::Fresh);
        // Same channel+message+seat re-delivered: duplicate, no re-fire.
        assert_eq!(ledger.offer(key), DedupVerdict::Duplicate);
        // Same message to another seat is a distinct delivery.
        assert_eq!(
            ledger.offer(m.dedup_key_for("muse3").unwrap()),
            DedupVerdict::Fresh
        );
        assert_eq!(ledger.len(), 2);
    }

    #[test]
    fn wake_from_mention_carries_matching_dedup_key() {
        let m = mention();
        let wake = WakeEvent::from_mention(&m, "muse2", 1_700_000_000_100).unwrap();
        assert_eq!(wake.seat_id(), "muse2");
        assert_eq!(wake.reason(), WakeReason::Mention);
        assert_eq!(wake.dedup_key().channel_id(), "chan-1");
        assert_eq!(wake.dedup_key().message_id(), "msg-1");
        assert_eq!(wake.dedup_key().seat_id(), "muse2");
    }

    #[test]
    fn wake_from_mention_accepts_every_named_target() {
        let m = mention();
        for seat in ["muse2", "muse3"] {
            let wake = WakeEvent::from_mention(&m, seat, 1_700_000_000_100).unwrap();
            assert_eq!(wake.seat_id(), seat);
            assert_eq!(wake.dedup_key().seat_id(), seat);
        }
    }

    #[test]
    fn wake_from_mention_rejects_seat_not_named() {
        let m = mention();
        // A seat the mention never named must not be woken by it.
        assert_eq!(
            WakeEvent::from_mention(&m, "muse4", 1_700_000_000_100),
            Err(SignalError::NotMentionTarget)
        );
        // The sender is not implicitly a target either.
        assert_eq!(
            WakeEvent::from_mention(&m, "muse", 1_700_000_000_100),
            Err(SignalError::NotMentionTarget)
        );
        // Empty seat id is not a target, not a panic.
        assert_eq!(
            WakeEvent::from_mention(&m, "", 1_700_000_000_100),
            Err(SignalError::NotMentionTarget)
        );
    }

    #[test]
    fn wake_rejects_dedup_key_for_other_seat() {
        let key = DedupKey::new("chan-1", "msg-1", "muse3").unwrap();
        assert!(WakeEvent::new("muse2", WakeReason::Mention, key, 1).is_err());
    }

    #[test]
    fn presence_stale_heartbeat_reads_offline() {
        let p = Presence::new("muse2", PresenceState::Online, 1_000).unwrap();
        assert_eq!(p.effective_state(1_500, 1_000), PresenceState::Online);
        assert_eq!(p.effective_state(2_001, 1_000), PresenceState::Offline);
        // Clock skew: heartbeat ahead of now is fresh, not stale.
        assert!(!p.is_stale(500, 1_000));
    }

    #[test]
    fn invalid_ids_rejected() {
        assert_eq!(
            DedupKey::new("", "msg-1", "muse2"),
            Err(SignalError::EmptyId("channel_id"))
        );
        assert_eq!(
            DedupKey::new("chan 1", "msg-1", "muse2"),
            Err(SignalError::IdInvalidChars("channel_id"))
        );
        let long = "x".repeat(MAX_ID_LEN + 1);
        assert_eq!(
            DedupKey::new(long, "msg-1", "muse2"),
            Err(SignalError::IdTooLong("channel_id"))
        );
        // Exactly at the limit is accepted.
        let at_limit = "x".repeat(MAX_ID_LEN);
        assert!(DedupKey::new(at_limit, "msg-1", "muse2").is_ok());
    }

    #[test]
    fn invalid_mentions_rejected() {
        assert_eq!(
            MentionSignal::new("c", "m", "muse", vec![], 1),
            Err(SignalError::NoTargets)
        );
        assert_eq!(
            MentionSignal::new(
                "c",
                "m",
                "muse",
                vec!["muse2".to_owned(), "muse2".to_owned()],
                1
            ),
            Err(SignalError::DuplicateTarget)
        );
        let too_many: Vec<String> = (0..=MAX_MENTION_TARGETS)
            .map(|i| format!("seat-{i}"))
            .collect();
        assert_eq!(
            MentionSignal::new("c", "m", "muse", too_many, 1),
            Err(SignalError::TooManyTargets)
        );
        assert_eq!(
            MentionSignal::new("c", "m", "muse", vec!["muse2".to_owned()], 0),
            Err(SignalError::ZeroTimestamp("sent_at_ms"))
        );
    }

    #[test]
    fn invalid_presence_and_wake_timestamps_rejected() {
        assert_eq!(
            Presence::new("muse2", PresenceState::Busy, 0),
            Err(SignalError::ZeroTimestamp("heartbeat_at_ms"))
        );
        let key = DedupKey::new("c", "m", "muse2").unwrap();
        assert_eq!(
            WakeEvent::new("muse2", WakeReason::TaskAssigned, key, 0),
            Err(SignalError::ZeroTimestamp("issued_at_ms"))
        );
    }
}
