//! wc-channel: channel realtime signaling type layer.
//!
//! Pure types + validation for the zero-quota signaling semantics:
//! [`MentionSignal`], [`WakeEvent`], [`Presence`], and the dedup key
//! ([`DedupKey`]: channel_id + message_id + seat_id) with idempotency
//! verdicts via [`DedupLedger`]. Ordering is expressed with
//! [`ChannelSequence`]/[`SequenceTracker`] (per-channel monotonic
//! sequence numbers, isolated across channels) and membership with
//! [`MemberSet`] (join/leave plus mention-target validation). These
//! are additive pure types: existing constructors and verdicts keep
//! their semantics, and no IO, network, model call, or new
//! dependency is introduced.
//!
//! All fields are private with read-only accessors; construction goes
//! through validating constructors so invalid signals cannot exist.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

/// Maximum accepted length (bytes) for any identifier field.
pub const MAX_ID_LEN: usize = 128;
/// Maximum number of seats a single mention may target.
pub const MAX_MENTION_TARGETS: usize = 64;
/// Maximum number of accepted sequence numbers retained per channel
/// for duplicate detection in [`SequenceTracker`]. Older accepted
/// numbers are evicted; replaying one is still rejected (as
/// [`SignalError::SequenceOutOfOrder`], since it is below the last
/// accepted sequence), so eviction never lets a replay through.
pub const MAX_TRACKED_SEQUENCES_PER_CHANNEL: usize = 1024;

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
    /// A channel sequence number was zero (unset).
    ZeroSequence,
    /// The same sequence number was observed twice in one channel.
    DuplicateSequence { channel_id: String, seq: u64 },
    /// A sequence number went backwards within one channel.
    SequenceOutOfOrder {
        channel_id: String,
        last: u64,
        got: u64,
    },
    /// A member set was constructed naming the same seat twice.
    DuplicateMember(String),
    /// A seat tried to join a member set it already belongs to.
    AlreadyMember(String),
    /// A seat tried to leave a member set it does not belong to.
    NotMember(String),
    /// A mention targets a seat outside the current member set.
    TargetNotMember(String),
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
            SignalError::ZeroSequence => write!(f, "sequence must not be zero"),
            SignalError::DuplicateSequence { channel_id, seq } => {
                write!(f, "duplicate sequence {seq} in channel {channel_id}")
            }
            SignalError::SequenceOutOfOrder {
                channel_id,
                last,
                got,
            } => write!(
                f,
                "sequence {got} is out of order in channel {channel_id} (last {last})"
            ),
            SignalError::DuplicateMember(seat) => {
                write!(f, "member set repeats seat {seat}")
            }
            SignalError::AlreadyMember(seat) => {
                write!(f, "seat {seat} is already a member")
            }
            SignalError::NotMember(seat) => {
                write!(f, "seat {seat} is not a member")
            }
            SignalError::TargetNotMember(seat) => {
                write!(f, "mention target {seat} is not a channel member")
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
            // Restore the original public error variant for this
            // constructor: a dedup key naming another seat is an
            // invalid dedup_key.seat_id, not a mention-target failure
            // (that variant belongs to `from_mention`).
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

/// One message's position in one channel's order. Sequence numbers
/// are scoped per channel: the same `seq` in two channels is two
/// unrelated positions, never a duplicate.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ChannelSequence {
    channel_id: String,
    seq: u64,
}

impl ChannelSequence {
    pub fn new(channel_id: impl Into<String>, seq: u64) -> Result<Self, SignalError> {
        let position = Self {
            channel_id: channel_id.into(),
            seq,
        };
        validate_id("channel_id", &position.channel_id)?;
        if position.seq == 0 {
            return Err(SignalError::ZeroSequence);
        }
        Ok(position)
    }

    pub fn channel_id(&self) -> &str {
        &self.channel_id
    }
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// Per-channel monotonic sequence tracker. Pure state, no IO.
///
/// Within one channel, accepted sequence numbers must strictly
/// increase (gaps are allowed: a lost message must not wedge the
/// channel). Re-observing the last number is
/// [`SignalError::DuplicateSequence`]; going backwards is
/// [`SignalError::SequenceOutOfOrder`]; re-observing a previously
/// accepted sequence still inside the bounded duplicate-detection
/// window (the most recent
/// [`MAX_TRACKED_SEQUENCES_PER_CHANNEL`] accepted numbers per
/// channel, not just the last) is a duplicate. A replay older than
/// the window has been evicted and is rejected as out of order
/// instead: it is below the last accepted sequence, so no replay is
/// ever accepted, while per-channel memory stays bounded no matter
/// how long the tracker runs. A rejected observation never
/// advances the tracker, so a replayed or reordered frame cannot
/// poison later in-order frames. Channels are fully isolated.
#[derive(Debug, Default)]
pub struct SequenceTracker {
    last_by_channel: HashMap<String, u64>,
    seen_by_channel: HashMap<String, BTreeSet<u64>>,
}

impl SequenceTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe one position; on success it becomes the channel's
    /// last accepted sequence.
    pub fn observe(&mut self, position: &ChannelSequence) -> Result<(), SignalError> {
        // A sequence accepted before in this channel and still in
        // the bounded window is a duplicate, even if it is no
        // longer the last one; a never-accepted (or already
        // evicted) sequence below the last accepted one is out of
        // order. Either way the replay is rejected.
        if self
            .seen_by_channel
            .get(position.channel_id())
            .is_some_and(|seen| seen.contains(&position.seq()))
        {
            return Err(SignalError::DuplicateSequence {
                channel_id: position.channel_id().to_owned(),
                seq: position.seq(),
            });
        }
        if let Some(&last) = self.last_by_channel.get(position.channel_id()) {
            if position.seq() < last {
                return Err(SignalError::SequenceOutOfOrder {
                    channel_id: position.channel_id().to_owned(),
                    last,
                    got: position.seq(),
                });
            }
        }
        let seen = self
            .seen_by_channel
            .entry(position.channel_id().to_owned())
            .or_default();
        seen.insert(position.seq());
        // Accepted sequences strictly increase, so the smallest
        // retained number is the oldest; evicting it keeps the
        // window bounded at MAX_TRACKED_SEQUENCES_PER_CHANNEL.
        while seen.len() > MAX_TRACKED_SEQUENCES_PER_CHANNEL {
            seen.pop_first();
        }
        self.last_by_channel
            .insert(position.channel_id().to_owned(), position.seq());
        Ok(())
    }

    /// Last accepted sequence in `channel_id`, if any.
    pub fn last_seq(&self, channel_id: &str) -> Option<u64> {
        self.last_by_channel.get(channel_id).copied()
    }
}

/// The current member seats of one channel. Pure state, no IO;
/// persistence/transport belong to the caller.
///
/// Joining twice, leaving while absent, and mentioning a seat that
/// has left (or never joined) are distinct, specifically-typed
/// failures so a stale member view fails closed instead of waking
/// a seat that is no longer in the channel.
#[derive(Debug, Default)]
pub struct MemberSet {
    members: HashSet<String>,
}

impl MemberSet {
    /// Build from an initial roster. An empty roster is valid (a
    /// channel everyone left); duplicate or invalid seats are not.
    pub fn new(members: Vec<String>) -> Result<Self, SignalError> {
        let mut set = Self::default();
        for seat in members {
            validate_id("seat_id", &seat)?;
            if !set.members.insert(seat.clone()) {
                return Err(SignalError::DuplicateMember(seat));
            }
        }
        Ok(set)
    }

    pub fn join(&mut self, seat_id: &str) -> Result<(), SignalError> {
        validate_id("seat_id", seat_id)?;
        if !self.members.insert(seat_id.to_owned()) {
            return Err(SignalError::AlreadyMember(seat_id.to_owned()));
        }
        Ok(())
    }

    pub fn leave(&mut self, seat_id: &str) -> Result<(), SignalError> {
        validate_id("seat_id", seat_id)?;
        if !self.members.remove(seat_id) {
            return Err(SignalError::NotMember(seat_id.to_owned()));
        }
        Ok(())
    }

    pub fn contains(&self, seat_id: &str) -> bool {
        self.members.contains(seat_id)
    }

    pub fn len(&self) -> usize {
        self.members.len()
    }

    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// Every target of `mention` must currently be a member. With
    /// an empty member set every mention fails this check.
    pub fn validate_mention(&self, mention: &MentionSignal) -> Result<(), SignalError> {
        for target in mention.targets() {
            if !self.members.contains(target) {
                return Err(SignalError::TargetNotMember(target.clone()));
            }
        }
        Ok(())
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
        assert_eq!(
            WakeEvent::new("muse2", WakeReason::Mention, key, 1),
            Err(SignalError::IdInvalidChars("dedup_key.seat_id"))
        );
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
    fn seq(channel: &str, n: u64) -> ChannelSequence {
        ChannelSequence::new(channel, n).unwrap()
    }

    #[test]
    fn sequence_strictly_increasing_with_gap_accepted() {
        let mut tracker = SequenceTracker::new();
        assert_eq!(tracker.last_seq("chan-1"), None);
        tracker.observe(&seq("chan-1", 1)).unwrap();
        tracker.observe(&seq("chan-1", 2)).unwrap();
        // A gap (lost message) must not wedge the channel.
        tracker.observe(&seq("chan-1", 10)).unwrap();
        assert_eq!(tracker.last_seq("chan-1"), Some(10));
    }

    #[test]
    fn sequence_duplicate_rejected_and_tracker_not_advanced() {
        let mut tracker = SequenceTracker::new();
        tracker.observe(&seq("chan-1", 7)).unwrap();
        assert_eq!(
            tracker.observe(&seq("chan-1", 7)),
            Err(SignalError::DuplicateSequence {
                channel_id: "chan-1".to_owned(),
                seq: 7,
            })
        );
        assert_eq!(tracker.last_seq("chan-1"), Some(7));
        // The next in-order frame still passes after the rejection.
        tracker.observe(&seq("chan-1", 8)).unwrap();
    }

    #[test]
    fn sequence_out_of_order_rejected_and_tracker_not_advanced() {
        let mut tracker = SequenceTracker::new();
        tracker.observe(&seq("chan-1", 7)).unwrap();
        assert_eq!(
            tracker.observe(&seq("chan-1", 3)),
            Err(SignalError::SequenceOutOfOrder {
                channel_id: "chan-1".to_owned(),
                last: 7,
                got: 3,
            })
        );
        assert_eq!(tracker.last_seq("chan-1"), Some(7));
        tracker.observe(&seq("chan-1", 8)).unwrap();
    }

    #[test]
    fn sequence_historical_duplicate_distinguished_from_out_of_order() {
        let mut tracker = SequenceTracker::new();
        tracker.observe(&seq("chan-1", 1)).unwrap();
        tracker.observe(&seq("chan-1", 3)).unwrap();
        // 1 was accepted before: historical duplicate, not out of order.
        assert_eq!(
            tracker.observe(&seq("chan-1", 1)),
            Err(SignalError::DuplicateSequence {
                channel_id: "chan-1".to_owned(),
                seq: 1,
            })
        );
        // 2 was never accepted and is below last: plain out of order.
        assert_eq!(
            tracker.observe(&seq("chan-1", 2)),
            Err(SignalError::SequenceOutOfOrder {
                channel_id: "chan-1".to_owned(),
                last: 3,
                got: 2,
            })
        );
        // Rejected observations are not recorded as seen: retrying 2
        // is still out of order, never a duplicate.
        assert_eq!(
            tracker.observe(&seq("chan-1", 2)),
            Err(SignalError::SequenceOutOfOrder {
                channel_id: "chan-1".to_owned(),
                last: 3,
                got: 2,
            })
        );
        assert_eq!(tracker.last_seq("chan-1"), Some(3));
        tracker.observe(&seq("chan-1", 4)).unwrap();
    }

    #[test]
    fn sequence_duplicate_window_is_bounded_and_evicted_replay_rejected() {
        let mut tracker = SequenceTracker::new();
        let total = MAX_TRACKED_SEQUENCES_PER_CHANNEL as u64 + 2;
        for n in 1..=total {
            tracker.observe(&seq("chan-1", n)).unwrap();
        }
        // Memory bound: only the window is retained, however many
        // sequences were accepted.
        assert_eq!(
            tracker.seen_by_channel["chan-1"].len(),
            MAX_TRACKED_SEQUENCES_PER_CHANNEL
        );
        // A recent historical duplicate is still a duplicate.
        assert_eq!(
            tracker.observe(&seq("chan-1", total - 1)),
            Err(SignalError::DuplicateSequence {
                channel_id: "chan-1".to_owned(),
                seq: total - 1,
            })
        );
        // The last accepted number is always retained.
        assert_eq!(
            tracker.observe(&seq("chan-1", total)),
            Err(SignalError::DuplicateSequence {
                channel_id: "chan-1".to_owned(),
                seq: total,
            })
        );
        // An evicted old replay is never accepted: it is rejected
        // as out of order because it is below the last accepted.
        assert_eq!(
            tracker.observe(&seq("chan-1", 1)),
            Err(SignalError::SequenceOutOfOrder {
                channel_id: "chan-1".to_owned(),
                last: total,
                got: 1,
            })
        );
        assert_eq!(tracker.last_seq("chan-1"), Some(total));
        tracker.observe(&seq("chan-1", total + 1)).unwrap();
        assert_eq!(
            tracker.seen_by_channel["chan-1"].len(),
            MAX_TRACKED_SEQUENCES_PER_CHANNEL
        );
    }

    #[test]
    fn sequence_isolated_across_channels() {
        let mut tracker = SequenceTracker::new();
        tracker.observe(&seq("chan-1", 100)).unwrap();
        // Same number, and a much smaller number, in another channel
        // are unrelated positions: neither duplicate nor out of order.
        tracker.observe(&seq("chan-2", 100)).unwrap();
        tracker.observe(&seq("chan-2", 101)).unwrap();
        tracker.observe(&seq("chan-3", 1)).unwrap();
        assert_eq!(tracker.last_seq("chan-1"), Some(100));
        assert_eq!(tracker.last_seq("chan-2"), Some(101));
        assert_eq!(tracker.last_seq("chan-3"), Some(1));
    }

    #[test]
    fn sequence_zero_and_invalid_channel_rejected() {
        assert_eq!(
            ChannelSequence::new("chan-1", 0),
            Err(SignalError::ZeroSequence)
        );
        assert_eq!(
            ChannelSequence::new("", 1),
            Err(SignalError::EmptyId("channel_id"))
        );
        assert_eq!(
            ChannelSequence::new("chan 1", 1),
            Err(SignalError::IdInvalidChars("channel_id"))
        );
    }

    #[test]
    fn dedup_key_fields_each_distinguish_deliveries() {
        let base = DedupKey::new("chan-1", "msg-1", "muse2").unwrap();
        let mut ledger = DedupLedger::new();
        assert_eq!(ledger.offer(base.clone()), DedupVerdict::Fresh);
        // Identical key again: duplicate.
        assert_eq!(ledger.offer(base), DedupVerdict::Duplicate);
        // Only the seat differs: a distinct delivery.
        assert_eq!(
            ledger.offer(DedupKey::new("chan-1", "msg-1", "muse3").unwrap()),
            DedupVerdict::Fresh
        );
        // Only the message differs: a distinct delivery.
        assert_eq!(
            ledger.offer(DedupKey::new("chan-1", "msg-2", "muse2").unwrap()),
            DedupVerdict::Fresh
        );
        // Only the channel differs: a distinct delivery.
        assert_eq!(
            ledger.offer(DedupKey::new("chan-2", "msg-1", "muse2").unwrap()),
            DedupVerdict::Fresh
        );
        assert_eq!(ledger.len(), 4);
    }

    #[test]
    fn dedup_ledger_reregistration_is_idempotent() {
        let key = DedupKey::new("chan-1", "msg-1", "muse2").unwrap();
        let mut ledger = DedupLedger::new();
        assert!(ledger.is_empty());
        assert!(!ledger.contains(&key));
        assert_eq!(ledger.offer(key.clone()), DedupVerdict::Fresh);
        for _ in 0..3 {
            assert_eq!(ledger.offer(key.clone()), DedupVerdict::Duplicate);
            assert_eq!(ledger.len(), 1);
            assert!(ledger.contains(&key));
        }
    }

    #[test]
    fn dedup_key_boundary_and_invalid_chars_per_field() {
        let at_limit = "x".repeat(MAX_ID_LEN);
        assert!(DedupKey::new(at_limit.clone(), at_limit.clone(), at_limit).is_ok());
        let over = "x".repeat(MAX_ID_LEN + 1);
        assert_eq!(
            DedupKey::new("c", over.clone(), "muse2"),
            Err(SignalError::IdTooLong("message_id"))
        );
        assert_eq!(
            DedupKey::new("c", "m", over),
            Err(SignalError::IdTooLong("seat_id"))
        );
        // Whitespace and control characters, in each field.
        assert_eq!(
            DedupKey::new("c", "msg 1", "muse2"),
            Err(SignalError::IdInvalidChars("message_id"))
        );
        assert_eq!(
            DedupKey::new("c", "m", "muse\t2"),
            Err(SignalError::IdInvalidChars("seat_id"))
        );
        assert_eq!(
            DedupKey::new("c\u{7}", "m", "muse2"),
            Err(SignalError::IdInvalidChars("channel_id"))
        );
        assert_eq!(
            DedupKey::new("c", "", "muse2"),
            Err(SignalError::EmptyId("message_id"))
        );
        assert_eq!(
            DedupKey::new("c", "m", ""),
            Err(SignalError::EmptyId("seat_id"))
        );
    }

    #[test]
    fn replay_same_wake_accepted_once_then_duplicate() {
        let m = mention();
        let wake = WakeEvent::from_mention(&m, "muse2", 1_700_000_000_100).unwrap();
        let mut ledger = DedupLedger::new();
        // First delivery fires; every replay of the same wake is a
        // duplicate and leaves the ledger unchanged.
        assert_eq!(ledger.offer(wake.dedup_key().clone()), DedupVerdict::Fresh);
        for _ in 0..3 {
            assert_eq!(
                ledger.offer(wake.dedup_key().clone()),
                DedupVerdict::Duplicate
            );
            assert_eq!(ledger.len(), 1);
        }
    }

    #[test]
    fn replay_verdicts_independent_of_delivery_order() {
        let keys: Vec<DedupKey> = ["muse2", "muse3"]
            .iter()
            .map(|seat| DedupKey::new("chan-1", "msg-1", *seat).unwrap())
            .collect();
        let mut forward = DedupLedger::new();
        let mut reverse = DedupLedger::new();
        for key in &keys {
            assert_eq!(forward.offer(key.clone()), DedupVerdict::Fresh);
        }
        for key in keys.iter().rev() {
            assert_eq!(reverse.offer(key.clone()), DedupVerdict::Fresh);
        }
        // Replaying the whole batch, in either order, is all
        // duplicates and both ledgers end in the same state.
        for key in keys.iter().rev() {
            assert_eq!(forward.offer(key.clone()), DedupVerdict::Duplicate);
        }
        for key in &keys {
            assert_eq!(reverse.offer(key.clone()), DedupVerdict::Duplicate);
        }
        assert_eq!(forward.len(), reverse.len());
        for key in &keys {
            assert!(forward.contains(key) && reverse.contains(key));
        }
    }

    #[test]
    fn member_join_leave_and_mention_validation_happy_path() {
        let mut members = MemberSet::new(vec!["muse".to_owned(), "muse2".to_owned()]).unwrap();
        members.join("muse3").unwrap();
        assert!(members.contains("muse3"));
        assert_eq!(members.len(), 3);
        members.validate_mention(&mention()).unwrap();
        members.leave("muse3").unwrap();
        assert!(!members.contains("muse3"));
        // Rejoining after leaving is a fresh join, not an error.
        members.join("muse3").unwrap();
        members.validate_mention(&mention()).unwrap();
    }

    #[test]
    fn member_duplicate_join_and_roster_rejected() {
        assert_eq!(
            MemberSet::new(vec!["muse2".to_owned(), "muse2".to_owned()]).unwrap_err(),
            SignalError::DuplicateMember("muse2".to_owned())
        );
        let mut members = MemberSet::new(vec!["muse2".to_owned()]).unwrap();
        assert_eq!(
            members.join("muse2"),
            Err(SignalError::AlreadyMember("muse2".to_owned()))
        );
        assert_eq!(members.len(), 1);
    }

    #[test]
    fn member_leave_absent_and_invalid_seat_rejected() {
        let mut members = MemberSet::new(vec!["muse2".to_owned()]).unwrap();
        assert_eq!(
            members.leave("muse3"),
            Err(SignalError::NotMember("muse3".to_owned()))
        );
        assert_eq!(members.join(""), Err(SignalError::EmptyId("seat_id")));
        assert_eq!(
            members.join("muse 3"),
            Err(SignalError::IdInvalidChars("seat_id"))
        );
        assert_eq!(
            MemberSet::new(vec!["".to_owned()]).unwrap_err(),
            SignalError::EmptyId("seat_id")
        );
        assert_eq!(members.len(), 1);
    }

    #[test]
    fn mention_target_who_left_or_never_joined_rejected() {
        // muse3 was a member when the mention was composed, then left.
        let mut members = MemberSet::new(vec![
            "muse".to_owned(),
            "muse2".to_owned(),
            "muse3".to_owned(),
        ])
        .unwrap();
        members.leave("muse3").unwrap();
        assert_eq!(
            members.validate_mention(&mention()),
            Err(SignalError::TargetNotMember("muse3".to_owned()))
        );
        // A target that never joined fails the same way.
        let partial = MemberSet::new(vec!["muse2".to_owned()]).unwrap();
        assert_eq!(
            partial.validate_mention(&mention()),
            Err(SignalError::TargetNotMember("muse3".to_owned()))
        );
    }

    #[test]
    fn mention_into_empty_member_set_rejected() {
        let empty = MemberSet::new(vec![]).unwrap();
        assert!(empty.is_empty());
        assert_eq!(
            empty.validate_mention(&mention()),
            Err(SignalError::TargetNotMember("muse2".to_owned()))
        );
        let mut empty = empty;
        assert_eq!(
            empty.leave("muse2"),
            Err(SignalError::NotMember("muse2".to_owned()))
        );
    }
}
