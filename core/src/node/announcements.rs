//! What this node announces of itself, when and under which seq: its linked card, a new state of it held back until it may go out, a seq above the last whatever the wall clock does, a changed address announced no sooner than the re-announce interval, and which presence requests and rumors call for a Presence.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::time::Instant;

use crate::card::PublicMapping;
use crate::clock::later_by;
use crate::payload::PayloadDropRule;
use crate::peers::{is_within_announcement_max_age, is_within_announcement_max_age_ahead};
use crate::shown_card::{CardRefused, CardText, LinkedCard};
use crate::wire::{self, Addr, PresenceRequest};

const REANNOUNCE_INTERVAL: Duration = Duration::from_millis(2000);
/// The longest a node goes without a look at its linked card, and the shortest time between two states of it going out.
const CARD_INTERVAL: Duration = Duration::from_secs(10);

/// What this node says of itself: the card that went out last, before the first the linked card's last good text, and without either the mapping of its card file.
pub(super) struct OwnPublic {
    of_card_file: PublicMapping,
    linked: Option<LinkedCard>,
    out: Option<CardText>,
}

impl OwnPublic {
    /// The mapping of a node that links no card.
    pub(super) const fn of_card_file(of_card_file: PublicMapping) -> Self {
        Self {
            of_card_file,
            linked: None,
            out: None,
        }
    }

    /// The mapping that Presence and Introduce carry now, beside when the session joined.
    pub(super) fn mapping(&self) -> PublicMapping {
        self.out
            .clone()
            .or_else(|| self.last_good())
            .map_or_else(|| self.of_card_file.clone(), CardText::into_mapping)
    }

    /// Links the card in place of any linked before.
    pub(super) fn link(&mut self, card: LinkedCard) {
        self.linked = Some(card);
    }

    /// The linked card, if any.
    pub(super) fn linked(&self) -> Option<LinkedCard> {
        self.linked.clone()
    }

    /// Whether the last good text of the linked card is not the one that went out last.
    pub(super) fn holds_a_new_card(&self) -> bool {
        self.last_good()
            .is_some_and(|card| self.out.as_ref() != Some(&card))
    }

    /// Lets the last good text of the linked card out.
    pub(super) fn let_the_card_out(&mut self) {
        self.out = self.last_good();
    }

    /// Why the linked file as last looked at is no card, none while it is one or none is linked.
    pub(super) fn card_refusal(&self) -> Option<CardRefused> {
        self.linked.as_ref().and_then(LinkedCard::refusal)
    }

    /// The last good text of the linked card, if any.
    fn last_good(&self) -> Option<CardText> {
        self.linked.as_ref().and_then(LinkedCard::last_good)
    }
}

/// When the linked card is looked at next, and when its last new state went out.
pub(super) struct CardPace {
    look_due: Instant,
    last_out: Option<Instant>,
}

impl CardPace {
    /// The pace of a node that starts now, with no card out.
    pub(super) fn starting_at(now: Instant) -> Self {
        Self {
            look_due: later_by(now, CARD_INTERVAL),
            last_out: None,
        }
    }

    /// When the linked card is to be looked at next.
    pub(super) const fn look_due(&self) -> Instant {
        self.look_due
    }

    /// Whether a new state of the card may go out now.
    pub(super) fn lets_a_new_card_out(&self, now: Instant) -> bool {
        self.last_out
            .is_none_or(|last| now >= later_by(last, CARD_INTERVAL))
    }

    /// Notes a look at the card now.
    pub(super) fn looked(&mut self, now: Instant) {
        self.look_due = later_by(now, CARD_INTERVAL);
    }

    /// Notes that a new state of the card goes out now, the next look falling due as soon as another may.
    pub(super) fn went_out(&mut self, now: Instant) {
        self.last_out = Some(now);
        self.looked(now);
    }
}

/// The seq a payload this node signs carries after the last of its kind: `max(now_ms, last + 1)`, rising whatever the wall clock does.
fn next_seq_after(last: Option<u64>, now_ms: u64) -> u64 {
    last.map_or(now_ms, |last| now_ms.max(last.saturating_add(1)))
}

/// Takes an Unreachable report about this node as calling for a new Presence when it is within the announcement max age and not below the last Presence's seq, or names the rule that drops it.
pub(super) fn rumor_admission(
    report_ts: u64,
    last_presence_seq: Option<u64>,
    now_ms: u64,
) -> Result<(), PayloadDropRule> {
    if !is_within_announcement_max_age(report_ts, now_ms) {
        return Err(PayloadDropRule::OlderThanMaxAge);
    }
    if last_presence_seq.is_some_and(|seq| report_ts < seq) {
        return Err(PayloadDropRule::ReportOlderThanLastPresence);
    }
    Ok(())
}

/// The last Presence this node sent: its seq, its address, and when it went out.
struct Announced {
    seq: u64,
    addr: Addr,
    at: Instant,
}

/// What a change of this node's address or a Presence owed calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReannounceStep {
    Unchanged,
    AnnounceNow,
    AnnounceAt(Instant),
}

/// The seq and address of this node's announcements, the seq of the latest Departure another session of its key sent, whether a Presence is owed though the address stands, and the instant a put-off announcement falls due.
#[derive(Default)]
pub(super) struct Announcer {
    last: Option<Announced>,
    departure_of_another_session: Option<u64>,
    is_presence_owed: bool,
    put_off_until: Option<Instant>,
}

impl Announcer {
    /// The seq of the next Presence, above the last one this node sent and above every Departure another session of its key sent.
    pub(super) fn next_seq(&self, now_ms: u64) -> u64 {
        next_seq_after(
            self.last_seq().max(self.departure_of_another_session),
            now_ms,
        )
    }

    /// Notes the seq of a Departure another session of this node's key sent, after which the others take only a Presence above it.
    pub(super) fn heard_departure_of_another_session(&mut self, seq: u64) {
        self.departure_of_another_session = self.departure_of_another_session.max(Some(seq));
    }

    /// The seq of the last Presence this node sent, if any.
    pub(super) fn last_seq(&self) -> Option<u64> {
        self.last.as_ref().map(|last| last.seq)
    }

    /// The instant from which the last Presence this node sent lies that long back, none before the first.
    pub(super) fn last_lies_back_from(&self, span: Duration) -> Option<Instant> {
        self.last.as_ref().map(|last| later_by(last.at, span))
    }

    /// Notes that a card lost sight of this node, which owes it a Presence though its address stands.
    pub(super) const fn owe_presence(&mut self) {
        self.is_presence_owed = true;
    }

    /// Remembers the Presence just sent as the last one, which settles a Presence owed and ends any put-off announcement.
    pub(super) fn record(&mut self, seq: u64, addr: Addr, at: Instant) {
        self.last = Some(Announced { seq, addr, at });
        self.is_presence_owed = false;
        self.put_off_until = None;
    }

    /// The instant the announcement put off falls due, if one is put off.
    pub(super) const fn put_off_until(&self) -> Option<Instant> {
        self.put_off_until
    }

    /// Puts the announcement off until `due`, and tells whether that moved the instant it was put off to.
    pub(super) fn put_off_to_telling_if_moved(&mut self, due: Instant) -> bool {
        let moved = self.put_off_until != Some(due);
        self.put_off_until = Some(due);
        moved
    }

    /// Ends the put-off once its instant has come.
    pub(super) const fn end_put_off(&mut self) {
        self.put_off_until = None;
    }

    /// Whether a Presence is owed or the current address differs from the last announced one, and when it may be announced.
    pub(super) fn reannounce_step(&self, current: &Addr, now: Instant) -> ReannounceStep {
        let Some(last) = &self.last else {
            return ReannounceStep::Unchanged;
        };
        if last.addr == *current && !self.is_presence_owed {
            return ReannounceStep::Unchanged;
        }
        let earliest = later_by(last.at, REANNOUNCE_INTERVAL);
        if now >= earliest {
            ReannounceStep::AnnounceNow
        } else {
            ReannounceStep::AnnounceAt(earliest)
        }
    }
}

/// The seq of the last presence request this node sent.
#[derive(Default)]
pub(super) struct RequestSeqs {
    last: Option<u64>,
}

impl RequestSeqs {
    /// The seq of the next request, above the last one sent, recorded as sent.
    pub(super) fn advance(&mut self, now_ms: u64) -> u64 {
        let seq = next_seq_after(self.last, now_ms);
        self.last = Some(seq);
        seq
    }
}

/// The highest seq heard from each node that asked for Presence within the announcement max age.
#[derive(Default)]
pub(super) struct HeardPresenceRequests {
    highest_seq: BTreeMap<wire::WirePublicKey, u64>,
}

impl HeardPresenceRequests {
    /// Admits and remembers a request dated within the announcement max age of the clock, behind or ahead, whose seq is above the last heard from its requester, or names the rule that drops it.
    pub(super) fn admit(
        &mut self,
        request: &PresenceRequest,
        now_ms: u64,
    ) -> Result<(), PayloadDropRule> {
        self.highest_seq
            .retain(|_requester, seq| is_within_announcement_max_age(*seq, now_ms));
        if !is_within_announcement_max_age(request.seq, now_ms) {
            return Err(PayloadDropRule::OlderThanMaxAge);
        }
        if !is_within_announcement_max_age_ahead(request.seq, now_ms) {
            return Err(PayloadDropRule::AheadOfMaxAge);
        }
        if self
            .highest_seq
            .get(&request.requester)
            .is_some_and(|heard| request.seq <= *heard)
        {
            return Err(PayloadDropRule::NotAboveRequesterSeq);
        }
        self.highest_seq.insert(request.requester, request.seq);
        Ok(())
    }
}
