use std::io;
use std::path::PathBuf;

use serde_json::Value;

use super::short_id::ShortId;
use super::{AreaEvent, EventFields, HANDLE_FIELD, KIND_FIELD};
use crate::crypto::SignedPayloadKind;
use crate::handle::LocalHandle;
use crate::keeper::KeeperRefusal;
use crate::net::gossip::GossipError;
use crate::payload::{PayloadDropRule, PayloadFacts, PayloadStamp};
use crate::program::{Program, ToldByAProgram};
use crate::session_start::{HostsNotKept, RegistryUnread};

const SEQ_FIELD: &str = "seq";
const TS_FIELD: &str = "ts";
const RULE_FIELD: &str = "rule";
const DEFERRED_FIELD: &str = "deferred_ms";

super::event_names! {
    /// The names of the gossip events.
    GossipEventName {
        BroadcastFailed => "gossip.broadcast_failed",
        TopicFailed => "gossip.topic_failed",
        TopicClosed => "gossip.topic_closed",
        KnownHostsNotSaved => "gossip.known_hosts_not_saved",
        RecordCounterNotSaved => "gossip.record_counter_not_saved",
        RecordCounterSavedAgain => "gossip.record_counter_saved_again",
        TopicJoined => "gossip.topic_joined",
        NeighborUp => "gossip.neighbor_up",
        NeighborDown => "gossip.neighbor_down",
        PayloadAccepted => "gossip.payload_accepted",
        PayloadDropped => "gossip.payload_dropped",
        PayloadBroadcast => "gossip.payload_broadcast",
        PresenceDeferred => "gossip.presence_deferred",
        RegistryUnreadable => "gossip.registry_unreadable",
        MembersMetUnread => "gossip.members_met_unread",
        MembersMetNotKept => "gossip.members_met_not_kept",
    }
}

/// A received payload as the events file names it: its kind, its signer's five-byte id, the handle the table holds for the signer if any, and its stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedPayload {
    kind: SignedPayloadKind,
    signer: ShortId,
    signer_handle: Option<LocalHandle>,
    stamp: PayloadStamp,
}

impl From<(PayloadFacts, Option<LocalHandle>)> for ReceivedPayload {
    fn from((facts, signer_handle): (PayloadFacts, Option<LocalHandle>)) -> Self {
        Self {
            kind: facts.kind,
            signer: ShortId::from(&facts.signer),
            signer_handle,
            stamp: facts.stamp,
        }
    }
}

impl ReceivedPayload {
    /// The payload's fields in the events file: its kind, its signer, the signer's handle when the table holds one, and its stamp.
    fn fields(&self) -> EventFields {
        let mut fields = vec![
            (KIND_FIELD, Value::from(kind_name(self.kind))),
            self.signer.field(),
        ];
        fields.extend(
            self.signer_handle
                .as_ref()
                .map(|handle| (HANDLE_FIELD, Value::from(handle.as_str()))),
        );
        fields.push(stamp_field(self.stamp));
        fields
    }
}

/// A payload this node broadcast as the events file names it: its kind and its stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentPayload {
    kind: SignedPayloadKind,
    stamp: PayloadStamp,
}

impl From<PayloadFacts> for SentPayload {
    fn from(facts: PayloadFacts) -> Self {
        Self {
            kind: facts.kind,
            stamp: facts.stamp,
        }
    }
}

/// The name the events file gives a payload kind.
const fn kind_name(kind: SignedPayloadKind) -> &'static str {
    match kind {
        SignedPayloadKind::Presence => "presence",
        SignedPayloadKind::Departure => "departure",
        SignedPayloadKind::Unreachable => "unreachable",
        SignedPayloadKind::Infrastructure => "infrastructure",
        SignedPayloadKind::PresenceRequest => "presence_request",
    }
}

/// The name the events file gives a drop rule.
const fn rule_name(rule: PayloadDropRule) -> &'static str {
    match rule {
        PayloadDropRule::FromOwnCard => "from_own_card",
        PayloadDropRule::OlderThanMaxAge => "older_than_max_age",
        PayloadDropRule::NotNewerThanHeld => "not_newer_than_held",
        PayloadDropRule::NotNewerThanDeparture => "not_newer_than_departure",
        PayloadDropRule::HandleOutsideGrammar => "handle_outside_grammar",
        PayloadDropRule::ReportOlderThanHeldSeq => "report_older_than_held_seq",
        PayloadDropRule::ReportBeforeDirectContact => "report_before_direct_contact",
        PayloadDropRule::ReportedCardUnknown => "reported_card_unknown",
        PayloadDropRule::ReportedCardGone => "reported_card_gone",
        PayloadDropRule::ReportOlderThanLastPresence => "report_older_than_last_presence",
        PayloadDropRule::NotAboveRequesterSeq => "not_above_requester_seq",
        PayloadDropRule::AheadOfMaxAge => "ahead_of_max_age",
        PayloadDropRule::RecordNotNewerThanHeld => "record_not_newer_than_held",
        PayloadDropRule::RecordPastFutureBound => "record_past_future_bound",
        PayloadDropRule::PastWireLimit => "past_wire_limit",
        PayloadDropRule::TrailingBytes => "trailing_bytes",
        PayloadDropRule::Unencodable => "unencodable",
        PayloadDropRule::Malformed => "malformed",
        PayloadDropRule::UnsupportedVersion => "unsupported_version",
        PayloadDropRule::RelayUrlTooLong => "relay_url_too_long",
        PayloadDropRule::AddrOverCap => "addr_over_cap",
        PayloadDropRule::MacMismatch => "mac_mismatch",
        PayloadDropRule::SignatureMismatch => "signature_mismatch",
        PayloadDropRule::HostNotCertified => "host_not_certified",
        PayloadDropRule::HostRelayRefused => "host_relay_refused",
        PayloadDropRule::AddrRelaysNotTheHostRelay => "addr_relays_not_the_host_relay",
        PayloadDropRule::PublicNotAdmitted => "public_not_admitted",
    }
}

/// The stamp as the events file writes it: a seq or a ts.
fn stamp_field(stamp: PayloadStamp) -> (&'static str, Value) {
    match stamp {
        PayloadStamp::Seq(seq) => (SEQ_FIELD, Value::from(seq)),
        PayloadStamp::Ts(ts) => (TS_FIELD, Value::from(ts)),
    }
}

/// Whose sessions a node looks for on its machine while the members kept there cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionsLookedFor {
    /// Those of the members last read.
    OfMembersReadBefore,
    /// Nobody's, since no member was read before.
    Nobodys,
}

/// What a node records of the gossip topic, its neighbors, the host records it learns from it and the counter of a host's own record.
pub enum GossipEvent {
    /// A payload this node broadcast did not reach the topic.
    BroadcastFailed(GossipError),
    /// The topic failed while the node read it.
    TopicFailed(GossipError),
    /// The topic closed, so the node announces nothing more.
    TopicClosed,
    /// The host records learned from the topic were not saved to the network configuration.
    KnownHostsNotSaved(HostsNotKept),
    /// The counter of this host's own record was not saved for its next start, where the one before it was.
    RecordCounterNotSaved { path: PathBuf, source: io::Error },
    /// The counter of this host's own record was saved, where the one before it was not.
    RecordCounterSavedAgain { path: PathBuf },
    /// The node joined the topic: it gained its first neighbor.
    TopicJoined,
    /// The topic made the node a neighbor.
    NeighborUp(ShortId),
    /// The topic took a neighbor away.
    NeighborDown(ShortId),
    /// The node took a payload it received.
    PayloadAccepted(ReceivedPayload),
    /// The node dropped a payload it received by the rule named, telling what the payload said of itself when it decoded.
    PayloadDropped {
        payload: Option<ReceivedPayload>,
        rule: PayloadDropRule,
    },
    /// The node broadcast a payload on the topic.
    PayloadBroadcast(SentPayload),
    /// The node put off a Presence until it falls due, by this many milliseconds of its monotonic clock: one for a changed address, or one owed to whoever asked, to a card that lost sight of the node, or to an earlier session of its key.
    PresenceDeferred { deferred_ms: u64 },
    /// The node could not read the members kept on its machine.
    RegistryUnreadable {
        unread: RegistryUnread,
        looked_for: SessionsLookedFor,
    },
    /// The keeper did not give the members met before, so the node knows of those met since its start alone.
    MembersMetUnread(KeeperRefusal),
    /// The keeper did not take the members met, which the node hands over again.
    MembersMetNotKept(KeeperRefusal),
    /// The keeper did not take the members met as the session ended, so what was heard of them since it last did is lost.
    MembersMetLost(KeeperRefusal),
}

impl AreaEvent for GossipEvent {
    type Name = GossipEventName;

    fn name(&self) -> GossipEventName {
        match self {
            Self::BroadcastFailed(_) => GossipEventName::BroadcastFailed,
            Self::TopicFailed(_) => GossipEventName::TopicFailed,
            Self::TopicClosed => GossipEventName::TopicClosed,
            Self::KnownHostsNotSaved(_) => GossipEventName::KnownHostsNotSaved,
            Self::RecordCounterNotSaved { .. } => GossipEventName::RecordCounterNotSaved,
            Self::RecordCounterSavedAgain { .. } => GossipEventName::RecordCounterSavedAgain,
            Self::TopicJoined => GossipEventName::TopicJoined,
            Self::NeighborUp(_) => GossipEventName::NeighborUp,
            Self::NeighborDown(_) => GossipEventName::NeighborDown,
            Self::PayloadAccepted(_) => GossipEventName::PayloadAccepted,
            Self::PayloadDropped { .. } => GossipEventName::PayloadDropped,
            Self::PayloadBroadcast(_) => GossipEventName::PayloadBroadcast,
            Self::PresenceDeferred { .. } => GossipEventName::PresenceDeferred,
            Self::RegistryUnreadable { .. } => GossipEventName::RegistryUnreadable,
            Self::MembersMetUnread(_) => GossipEventName::MembersMetUnread,
            Self::MembersMetNotKept(_) | Self::MembersMetLost(_) => {
                GossipEventName::MembersMetNotKept
            }
        }
    }

    fn run_record_line(&self) -> Option<String> {
        match self {
            Self::BroadcastFailed(source) => Some(format!("a gossip broadcast failed: {source}")),
            Self::KnownHostsNotSaved(source) => Some(format!(
                "the known hosts were not saved: {}",
                source.told_by(Program::Estafette)
            )),
            Self::RecordCounterNotSaved { path, source } => Some(format!(
                "the record counter was not saved: {}: {source}; the host goes on, and tries again with its next record",
                path.display()
            )),
            Self::RecordCounterSavedAgain { path } => Some(format!(
                "the record counter is saved again: {}",
                path.display()
            )),
            Self::RegistryUnreadable {
                unread,
                looked_for: SessionsLookedFor::OfMembersReadBefore,
            } => Some(format!(
                "the members kept here could not be read, so only the sessions of those read before are looked for: {unread}"
            )),
            Self::RegistryUnreadable {
                unread,
                looked_for: SessionsLookedFor::Nobodys,
            } => Some(format!(
                "the members kept here could not be read, and none were read before, so no session of this machine is looked for: {unread}"
            )),
            Self::MembersMetUnread(source) => Some(format!(
                "the members met before this start could not be read, so only those met since are known: {source}"
            )),
            Self::MembersMetNotKept(source) => Some(format!(
                "the members met could not be kept, and are handed over again: {source}"
            )),
            Self::MembersMetLost(source) => Some(format!(
                "the members met could not be kept as this session ended, so what it heard of them since they were last kept is lost: {source}"
            )),
            Self::TopicFailed(source) => Some(format!("the gossip topic failed: {source}")),
            Self::TopicClosed => {
                Some("the gossip topic closed, so this node announces nothing more".to_owned())
            }
            Self::TopicJoined
            | Self::NeighborUp(_)
            | Self::NeighborDown(_)
            | Self::PayloadAccepted(_)
            | Self::PayloadDropped { .. }
            | Self::PayloadBroadcast(_)
            | Self::PresenceDeferred { .. } => None,
        }
    }

    fn fields(&self) -> EventFields {
        match self {
            Self::BroadcastFailed(_)
            | Self::TopicFailed(_)
            | Self::TopicClosed
            | Self::KnownHostsNotSaved(_)
            | Self::RecordCounterNotSaved { .. }
            | Self::RecordCounterSavedAgain { .. }
            | Self::RegistryUnreadable { .. }
            | Self::MembersMetUnread(_)
            | Self::MembersMetNotKept(_)
            | Self::MembersMetLost(_)
            | Self::TopicJoined => Vec::new(),
            Self::NeighborUp(peer) | Self::NeighborDown(peer) => vec![peer.field()],
            Self::PayloadAccepted(payload) => payload.fields(),
            Self::PayloadDropped { payload, rule } => {
                let mut fields = payload
                    .as_ref()
                    .map_or_else(Vec::new, ReceivedPayload::fields);
                fields.push((RULE_FIELD, Value::from(rule_name(*rule))));
                fields
            }
            Self::PresenceDeferred { deferred_ms } => {
                vec![(DEFERRED_FIELD, Value::from(*deferred_ms))]
            }
            Self::PayloadBroadcast(sent) => vec![
                (KIND_FIELD, Value::from(kind_name(sent.kind))),
                stamp_field(sent.stamp),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigError;
    use crate::event::{Event, write_run_record};
    use crate::wire;

    const PEER_ID: wire::WirePublicKey = wire::WirePublicKey::from_bytes([0xab; 32]);
    const STAMP: u64 = 1_800_000_000_000;

    fn facts() -> PayloadFacts {
        PayloadFacts {
            kind: SignedPayloadKind::Presence,
            signer: PEER_ID,
            stamp: PayloadStamp::Seq(STAMP),
        }
    }

    #[test]
    fn observability_decision_3_the_topic_and_payload_events_add_no_line_to_standard_error() {
        let events: [Event; 7] = [
            GossipEvent::TopicJoined.into(),
            GossipEvent::NeighborUp(ShortId::from(&PEER_ID)).into(),
            GossipEvent::NeighborDown(ShortId::from(&PEER_ID)).into(),
            GossipEvent::PayloadAccepted((facts(), None).into()).into(),
            GossipEvent::PayloadDropped {
                payload: None,
                rule: PayloadDropRule::Malformed,
            }
            .into(),
            GossipEvent::PayloadBroadcast(facts().into()).into(),
            GossipEvent::PresenceDeferred { deferred_ms: 2000 }.into(),
        ];

        for event in events {
            let mut standard_error = Vec::new();
            write_run_record(&mut standard_error, &event).unwrap();
            assert_eq!(
                String::from_utf8(standard_error).unwrap(),
                "",
                "{}",
                event.name()
            );
        }
    }

    const NOT_SAVED_REASON: &str = "disk full";
    const NOT_SAVED_PATH: &str = "/etc/net.toml";
    const NOT_KEPT_SENTENCE: &str = "The safe is full.";

    #[test]
    fn observability_decision_8_each_gossip_failure_renders_its_own_line_on_standard_error_and_writes_no_field()
     {
        let lagged = "the topic dropped this node for reading its events too slowly";
        let refused = || KeeperRefusal::Refused(NOT_KEPT_SENTENCE.to_owned());
        let cases: [(Event, String); 7] = [
            (
                GossipEvent::BroadcastFailed(GossipError::Lagged).into(),
                format!("a gossip broadcast failed: {lagged}\n"),
            ),
            (
                GossipEvent::TopicFailed(GossipError::Lagged).into(),
                format!("the gossip topic failed: {lagged}\n"),
            ),
            (
                GossipEvent::TopicClosed.into(),
                "the gossip topic closed, so this node announces nothing more\n".to_owned(),
            ),
            (
                GossipEvent::KnownHostsNotSaved(HostsNotKept::InFile(ConfigError::Write {
                    path: NOT_SAVED_PATH.into(),
                    source: std::io::Error::other(NOT_SAVED_REASON),
                }))
                .into(),
                format!("the known hosts were not saved: {NOT_SAVED_PATH}: {NOT_SAVED_REASON}\n"),
            ),
            (
                GossipEvent::MembersMetUnread(refused()).into(),
                format!(
                    "the members met before this start could not be read, so only those met since are known: {NOT_KEPT_SENTENCE}\n"
                ),
            ),
            (
                GossipEvent::MembersMetNotKept(refused()).into(),
                format!(
                    "the members met could not be kept, and are handed over again: {NOT_KEPT_SENTENCE}\n"
                ),
            ),
            (
                GossipEvent::MembersMetLost(refused()).into(),
                format!(
                    "the members met could not be kept as this session ended, so what it heard of them since they were last kept is lost: {NOT_KEPT_SENTENCE}\n"
                ),
            ),
        ];

        for (event, expected_line) in cases {
            let mut standard_error = Vec::new();
            write_run_record(&mut standard_error, &event).unwrap();
            assert_eq!(
                String::from_utf8(standard_error).unwrap(),
                expected_line,
                "{}",
                event.name()
            );
            assert_eq!(event.fields(), Vec::new(), "{}", event.name());
        }
    }

    const OBSERVABILITY_DECISION_9_RULE_WORDS: [(PayloadDropRule, &str); 27] = [
        (PayloadDropRule::FromOwnCard, "from_own_card"),
        (PayloadDropRule::OlderThanMaxAge, "older_than_max_age"),
        (PayloadDropRule::NotNewerThanHeld, "not_newer_than_held"),
        (
            PayloadDropRule::NotNewerThanDeparture,
            "not_newer_than_departure",
        ),
        (
            PayloadDropRule::HandleOutsideGrammar,
            "handle_outside_grammar",
        ),
        (
            PayloadDropRule::ReportOlderThanHeldSeq,
            "report_older_than_held_seq",
        ),
        (
            PayloadDropRule::ReportBeforeDirectContact,
            "report_before_direct_contact",
        ),
        (
            PayloadDropRule::ReportedCardUnknown,
            "reported_card_unknown",
        ),
        (PayloadDropRule::ReportedCardGone, "reported_card_gone"),
        (
            PayloadDropRule::ReportOlderThanLastPresence,
            "report_older_than_last_presence",
        ),
        (
            PayloadDropRule::NotAboveRequesterSeq,
            "not_above_requester_seq",
        ),
        (PayloadDropRule::AheadOfMaxAge, "ahead_of_max_age"),
        (
            PayloadDropRule::RecordNotNewerThanHeld,
            "record_not_newer_than_held",
        ),
        (
            PayloadDropRule::RecordPastFutureBound,
            "record_past_future_bound",
        ),
        (PayloadDropRule::PastWireLimit, "past_wire_limit"),
        (PayloadDropRule::TrailingBytes, "trailing_bytes"),
        (PayloadDropRule::Unencodable, "unencodable"),
        (PayloadDropRule::Malformed, "malformed"),
        (PayloadDropRule::UnsupportedVersion, "unsupported_version"),
        (PayloadDropRule::RelayUrlTooLong, "relay_url_too_long"),
        (PayloadDropRule::AddrOverCap, "addr_over_cap"),
        (PayloadDropRule::MacMismatch, "mac_mismatch"),
        (PayloadDropRule::SignatureMismatch, "signature_mismatch"),
        (PayloadDropRule::HostNotCertified, "host_not_certified"),
        (PayloadDropRule::HostRelayRefused, "host_relay_refused"),
        (
            PayloadDropRule::AddrRelaysNotTheHostRelay,
            "addr_relays_not_the_host_relay",
        ),
        (PayloadDropRule::PublicNotAdmitted, "public_not_admitted"),
    ];

    #[test]
    fn observability_decision_9_a_dropped_payload_writes_the_word_of_its_own_rule_and_of_no_other()
    {
        for (rule, word) in OBSERVABILITY_DECISION_9_RULE_WORDS {
            let event: Event = GossipEvent::PayloadDropped {
                payload: None,
                rule,
            }
            .into();

            assert_eq!(
                event.fields(),
                [(RULE_FIELD, Value::from(word))],
                "{rule:?}"
            );
        }
        let mut words = OBSERVABILITY_DECISION_9_RULE_WORDS.map(|(_rule, word)| word);
        words.sort_unstable();
        assert!(
            words.windows(2).all(|pair| pair.first() != pair.last()),
            "{words:?}"
        );
    }
}
