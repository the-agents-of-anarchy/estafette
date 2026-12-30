//! The peer table of spec 3.8: one entry per card, changed by pure operations that return the network effects they call for.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::handle::{AnnouncedHandle, LocalHandle};
use crate::last_heard::LastHeard;
use crate::payload::{PayloadDropRule, ToldPublicFacts};
use crate::public_mapping::is_card_public;
use crate::shown_card::{CardOfAMember, MOST_MEMBERS_REMEMBERED};
use crate::transfer::{Envelope, TransferKind};
use crate::wire::{Addr, Departure, Introduce, IntroduceAck, Presence, Unreachable, WirePublicKey};

/// How old a payload may be and still count as a word of now.
pub const ANNOUNCEMENT_MAX_AGE_MS: u64 = 300_000;
/// How long a member that left, or that nobody could reach, stays listed by the wall clock, which a sleep of the machine does not stop.
const AWAY_ENTRY_RETENTION: Duration = Duration::from_millis(3_600_000);
/// How often, at most, a node asks every member to announce itself because a card whose Departure it holds answered it: more than once, since an ask or its answer is lost with the link it goes over.
const PRESENCE_ASKS_PER_DEPARTURE: u8 = 3;
/// How long after a node last heard a card an Introduce of that card may be the one a newcomer sends right after its Presence.
const NEWCOMER_INTRODUCES_ITSELF_WITHIN: Duration = Duration::from_millis(5_000);
const ONLINE_STATUS_WORD: &str = "online";
const UNREACHABLE_STATUS_WORD: &str = "unreachable";
const GONE_STATUS_WORD: &str = "gone";

mod kept {
    use std::collections::BTreeMap;

    use crate::wire::WirePublicKey;

    /// A value kept until a clock reading and forgotten from then on.
    pub trait Expiring {
        /// Whether the value is still kept at `now_ms`.
        fn is_kept_at(&self, now_ms: u64) -> bool;
    }

    /// Values keyed by card, reached only at a clock reading, so no access meets a value whose time ran out.
    #[derive(Debug)]
    pub struct Kept<T>(BTreeMap<WirePublicKey, T>);

    impl<T: Expiring> Kept<T> {
        /// No values.
        pub const fn new() -> Self {
            Self(BTreeMap::new())
        }

        /// The value for `card` still kept at `now_ms`.
        pub fn get(&self, card: &WirePublicKey, now_ms: u64) -> Option<&T> {
            self.0.get(card).filter(|value| value.is_kept_at(now_ms))
        }

        /// Every value still kept at `now_ms`, in card order.
        pub fn values(&self, now_ms: u64) -> impl Iterator<Item = &T> {
            self.0
                .values()
                .filter(move |value| value.is_kept_at(now_ms))
        }

        /// The value for `card` to change at `now_ms`, once every value whose time ran out is forgotten.
        pub fn get_mut(&mut self, card: &WirePublicKey, now_ms: u64) -> Option<&mut T> {
            drop(self.forget_expired(now_ms));
            self.0.get_mut(card)
        }

        /// Puts `value` under `card` at `now_ms`, once every value whose time ran out is forgotten.
        pub fn insert(&mut self, card: WirePublicKey, value: T, now_ms: u64) {
            drop(self.forget_expired(now_ms));
            self.0.insert(card, value);
        }

        /// The value for `card` to change at `now_ms`, `absent` where none is kept.
        pub fn get_or_insert_with(
            &mut self,
            card: WirePublicKey,
            now_ms: u64,
            absent: impl FnOnce() -> T,
        ) -> &mut T {
            drop(self.forget_expired(now_ms));
            self.0.entry(card).or_insert_with(absent)
        }

        /// Forgets every value whose time ran out by `now_ms`, returning them in card order.
        pub fn forget_expired(&mut self, now_ms: u64) -> Vec<T> {
            self.0
                .extract_if(.., |_, value| !value.is_kept_at(now_ms))
                .map(|(_, forgotten)| forgotten)
                .collect()
        }
    }
}

use kept::{Expiring, Kept};

/// Where a peer stands at this node, as the peers tool reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Online,
    /// Reached by nobody since `since_ms` by this node's clock; the entry is removed once the away entry retention passes.
    Unreachable {
        since_ms: u64,
    },
    /// Departed at `since_ms` by this node's clock; the entry is removed once the away entry retention passes.
    Gone {
        since_ms: u64,
    },
}

impl Status {
    /// The word the peers tool and the observer commands report the status by.
    #[must_use]
    pub const fn wire_word(self) -> &'static str {
        match self {
            Self::Online => ONLINE_STATUS_WORD,
            Self::Unreachable { .. } => UNREACHABLE_STATUS_WORD,
            Self::Gone { .. } => GONE_STATUS_WORD,
        }
    }
}

/// One member as this node knows it, keyed by its card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub card: WirePublicKey,
    pub effective_handle: LocalHandle,
    /// What the member says of itself, the `public` mapping as JSON bytes without the time its session joined, `None` until a Presence, Introduce or `IntroduceAck` carries it.
    pub public: Option<Vec<u8>>,
    pub attached: bool,
    /// The address last carried, `None` until a Presence, Introduce or `IntroduceAck` carries one.
    pub addr: Option<Addr>,
    pub status: Status,
    /// When this node last took a Presence, Introduce, `IntroduceAck` or Message from the card, or another session of its keeper did where that was later, each by the clock of its own machine.
    pub last_seen: u64,
    /// When the session last taken for the card's joined.
    joined: Joined,
    /// When that session last told, by this node's clock, a word that carries when it joined; an answered Probe and a Message, which any session of the card may have sent, leave this.
    session_told_ms: u64,
    /// When the latest session of the card the entry ever held joined, whichever it holds now.
    latest_met: Joined,
    /// When this node, by its own clock, last heard two sessions of the card: one while the entry held another, or the held one after a Departure, which was then another's; `None` while it never has.
    two_sessions_heard: Option<u64>,
    /// The seq last taken from that session, `None` until a Presence or Departure of it came.
    seq: Option<u64>,
    /// When the last Presence or Message whose `attached` the entry took was sent, by its sender's clock; an Introduce or `IntroduceAck` sets `attached` too and leaves this, since it carries no time.
    attached_told_at: Option<u64>,
    last_direct_contact_ms: Option<u64>,
    last_told: LastTold,
    question: Question,
    /// Whether the member spoke after it was last told of as unreachable and has had no direct contact with this node since, so that a Probe which fails may fail for this node alone.
    outlived_a_report: bool,
    /// The `public` mapping it had sent before the table last forgot it, or that a keeper kept of it, shown until it sends one again.
    shown_before: Option<Vec<u8>>,
    /// The `last_seen` that this node's keeper has of the member, `None` until it gave or took one.
    kept_as_seen_at: Option<u64>,
}

/// A member this node met, or that its keeper kept as met, by what it last said of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetMember {
    /// The name this node knows it by, or last knew it by.
    pub name: LocalHandle,
    /// Where it stands, Gone for one no longer listed.
    pub status: Status,
    /// When it last gave a sign of life, to this node or to another session of its keeper, by the clock of the one that heard it.
    pub last_heard: u64,
    pub card: CardOfAMember,
}

impl MetMember {
    /// The member as a reader of its card is told of it.
    fn of(peer: &Peer) -> Self {
        Self {
            name: peer.effective_handle.clone(),
            status: peer.status,
            last_heard: peer.last_seen,
            card: peer
                .last_shown()
                .map(CardOfAMember::shown_by)
                .unwrap_or_default(),
        }
    }
}

/// The members met that the table does not list, by their card's key and as they last stood, no more than `MOST_MEMBERS_REMEMBERED`: those it forgot, so that a member that left shows its card past the hour its entry stays listed, and those its keeper kept.
#[derive(Debug)]
struct FormerMembers(BTreeMap<WirePublicKey, Peer>);

impl FormerMembers {
    /// No former member.
    const fn none_yet() -> Self {
        Self(BTreeMap::new())
    }

    /// Takes in a member the table does not list, forgetting the longest silent where they are too many.
    fn take_in(&mut self, former: Peer) {
        self.0.insert(former.card, former);
        if self.0.len() <= MOST_MEMBERS_REMEMBERED {
            return;
        }
        let longest_silent = self
            .0
            .values()
            .min_by_key(|former| former.last_seen)
            .map(|former| former.card);
        if let Some(card) = longest_silent {
            self.0.remove(&card);
        }
    }

    /// Gives back the public mapping the card last sent, if any, the member being listed again.
    fn give_back(&mut self, card: WirePublicKey) -> Option<Vec<u8>> {
        self.0
            .remove(&card)
            .and_then(|former| former.last_shown().map(<[u8]>::to_vec))
    }
}

/// A network action an operation calls for, performed by the node, never by the table.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    /// Send Introduce directly to the card.
    SendIntroduce(WirePublicKey),
    /// Replace the card's entry in the address lookup with `addr`, never merging the two.
    ReplaceLookupEntry { card: WirePublicKey, addr: Addr },
    /// Drop the held connection to the card, sparing the connection the event arrived on.
    DropHeldConnection(WirePublicKey),
    /// Send Probe to the node.
    SendProbe(WirePublicKey),
    /// Broadcast an Unreachable report about the card, observed now.
    BroadcastUnreachable(WirePublicKey),
    /// Ask every member to announce itself.
    RequestPresence,
    /// Announce this node again, since a card has lost sight of it or may not reach it either.
    AnnounceSelf,
}

/// When a session of a card joined, by its own clock, as far as this node was told, the later joined the greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Joined {
    /// Not told yet, since the card is known by a Message or a Departure alone, which carry no public facts.
    NotYetTold,
    /// Public facts came without it, as an older version sends them.
    NeverTold,
    At(u64),
}

impl Joined {
    /// What the public facts of a Presence or an introduction tell.
    fn told_by(facts: &ToldPublicFacts) -> Self {
        facts.joined_ms.map_or(Self::NeverTold, Self::At)
    }

    /// Whether it is of a later session than the other; never so where the other is not yet told.
    fn is_later_than(self, other: Self) -> bool {
        other != Self::NotYetTold && self > other
    }
}

/// How many words its cards had said to a table at one moment, by which a node orders what it was told beside what it asked, since a request and its outcome carry no stamp of the card's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WordsTaken(u64);

impl WordsTaken {
    /// Before the first word.
    const NONE: Self = Self(0);

    /// With one more word taken.
    const fn and_one_more(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Whether what was told last with this many words taken stands against the outcome of a request that left with so many taken, since it is the newer of the two.
    const fn stands_against_the_outcome_of(self, words_taken_at_send: Self) -> bool {
        self.0 > words_taken_at_send.0
    }
}

/// With how many words taken a card last told each thing its entry holds: that it is here, its public facts, its address and its attached flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LastTold {
    here: WordsTaken,
    public: WordsTaken,
    addr: WordsTaken,
    attached: WordsTaken,
}

impl LastTold {
    /// Nothing told yet.
    const NEVER: Self = Self {
        here: WordsTaken::NONE,
        public: WordsTaken::NONE,
        addr: WordsTaken::NONE,
        attached: WordsTaken::NONE,
    };

    /// Everything told by one word.
    const fn all_at(word: WordsTaken) -> Self {
        Self {
            here: word,
            public: word,
            addr: word,
            attached: word,
        }
    }
}

/// How this node stands with the question it puts to a member by an Introduce of its own, one at a time, called for by a word of the card that differs from what the entry holds and was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    NoneOut,
    /// One is out, called for with so many words taken.
    Out {
        called_for: WordsTaken,
    },
    /// One is out, and a word that came since calls for the next as soon as that one has ended.
    OutBeforeTheNext {
        called_for: WordsTaken,
    },
}

impl Question {
    /// Notes a word that calls for a question, returning whether it leaves now, since none is out.
    const fn call_for(&mut self, word: WordsTaken) -> bool {
        match *self {
            Self::NoneOut => {
                *self = Self::Out { called_for: word };
                true
            }
            Self::Out { called_for } | Self::OutBeforeTheNext { called_for } => {
                *self = Self::OutBeforeTheNext { called_for };
                false
            }
        }
    }

    /// Notes that an Introduce which left then has ended, answered or not, returning whether the next question leaves now, with so many words taken.
    const fn end(&mut self, words_taken_at_send: WordsTaken, word: WordsTaken) -> bool {
        match *self {
            Self::Out { called_for } | Self::OutBeforeTheNext { called_for }
                if called_for.stands_against_the_outcome_of(words_taken_at_send) =>
            {
                false
            }
            Self::NoneOut | Self::Out { .. } => {
                *self = Self::NoneOut;
                false
            }
            Self::OutBeforeTheNext { .. } => {
                *self = Self::Out { called_for: word };
                true
            }
        }
    }
}

/// An accepted Departure, which does not tell its session: when the latest session of the card joined that this node had met by then, its seq, and when this node recorded it.
#[derive(Debug)]
struct RecordedDeparture {
    latest_met: Joined,
    seq: u64,
    recorded_ms: u64,
}

impl RecordedDeparture {
    /// Whether it stands for the session that joined then, as for every one no later than the latest met.
    fn stands_for(&self, joined: Joined) -> bool {
        !joined.is_later_than(self.latest_met)
    }

    /// Whether it stands for the session that joined then and came after its word of that seq.
    fn came_after(&self, joined: Joined, seq: u64) -> bool {
        self.stands_for(joined) && seq <= self.seq
    }
}

impl Expiring for RecordedDeparture {
    fn is_kept_at(&self, now_ms: u64) -> bool {
        is_still_kept(
            Duration::from_millis(ANNOUNCEMENT_MAX_AGE_MS),
            self.recorded_ms,
            now_ms,
        )
    }
}

/// The Departures accepted of a card, the last for each latest session met, and how often this node may still ask for a Presence of the card.
#[derive(Debug)]
struct Tombstone {
    departures: Vec<RecordedDeparture>,
    presence_asks_left: u8,
}

impl Tombstone {
    /// A card none of whose sessions is known to have departed.
    const fn empty() -> Self {
        Self {
            departures: Vec::new(),
            presence_asks_left: 0,
        }
    }

    /// Records the Departure beside those still kept from when another session was the latest met, and lets this node ask for a Presence anew.
    fn record(&mut self, departure: RecordedDeparture, now_ms: u64) {
        self.departures.retain(|earlier| {
            earlier.is_kept_at(now_ms) && earlier.latest_met != departure.latest_met
        });
        self.departures.push(departure);
        self.presence_asks_left = PRESENCE_ASKS_PER_DEPARTURE;
    }

    /// The Departures still kept at `now_ms`.
    fn kept_at(&self, now_ms: u64) -> impl Iterator<Item = &RecordedDeparture> {
        self.departures
            .iter()
            .filter(move |departure| departure.is_kept_at(now_ms))
    }

    /// Uses up one ask for a Presence of the card, or tells that none is left.
    const fn take_presence_ask(&mut self) -> bool {
        match self.presence_asks_left.checked_sub(1) {
            Some(left) => {
                self.presence_asks_left = left;
                true
            }
            None => false,
        }
    }
}

/// The input that created or moved an entry: a payload, a request or its answer, or the outcome of a direct contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableCause {
    Presence,
    Departure,
    Unreachable,
    Introduce,
    IntroduceAck,
    Message,
    File,
    ContactFailed(FailedContactKind),
    ContactSucceeded(ContactSucceeded),
}

/// A direct contact with a card that failed: an Introduce, a Probe or the send of a Message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailedContactKind {
    Introduce,
    Probe,
    Send,
}

/// A direct contact with a card that succeeded: an answered Probe or an acknowledged send of a Message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactSucceeded {
    Probe,
    Send,
}

/// An input that moves the table, naming the cause every change it makes carries.
trait MovesTheTable {
    /// The cause each change this input makes carries.
    fn cause(&self) -> TableCause;
}

impl MovesTheTable for Presence {
    fn cause(&self) -> TableCause {
        TableCause::Presence
    }
}

impl MovesTheTable for Departure {
    fn cause(&self) -> TableCause {
        TableCause::Departure
    }
}

impl MovesTheTable for Unreachable {
    fn cause(&self) -> TableCause {
        TableCause::Unreachable
    }
}

impl MovesTheTable for Introduce {
    fn cause(&self) -> TableCause {
        TableCause::Introduce
    }
}

impl MovesTheTable for IntroduceAck {
    fn cause(&self) -> TableCause {
        TableCause::IntroduceAck
    }
}

impl MovesTheTable for Envelope<'_> {
    fn cause(&self) -> TableCause {
        match self.kind {
            TransferKind::Message => TableCause::Message,
            TransferKind::File => TableCause::File,
        }
    }
}

impl MovesTheTable for FailedContactKind {
    fn cause(&self) -> TableCause {
        TableCause::ContactFailed(*self)
    }
}

impl MovesTheTable for ContactSucceeded {
    fn cause(&self) -> TableCause {
        TableCause::ContactSucceeded(*self)
    }
}

/// One change a table operation made, for its caller to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableChange {
    /// An entry was created by the input named, under the handle assigned for the handle its card requested.
    Created {
        card: WirePublicKey,
        requested: AnnouncedHandle,
        handle: LocalHandle,
        status: Status,
        cause: TableCause,
    },
    /// An entry's status moved from one word to another by the input named.
    Moved {
        card: WirePublicKey,
        handle: LocalHandle,
        from: Status,
        to: Status,
        cause: TableCause,
    },
    /// An entry was removed once its time ran out.
    Removed {
        card: WirePublicKey,
        handle: LocalHandle,
        status: Status,
    },
    /// This node's own handle was assigned for the handle it requested.
    OwnHandleAssigned {
        requested: AnnouncedHandle,
        handle: LocalHandle,
    },
}

/// What a table operation gave, with every change it made to the table, oldest first.
#[must_use]
#[derive(Debug)]
pub struct Operated<Given> {
    pub value: Given,
    pub changes: Vec<TableChange>,
}

/// Every other member this node knows, with the effects each event on them calls for.
#[derive(Debug)]
pub struct PeerTable {
    own_card: WirePublicKey,
    own_handle: Option<LocalHandle>,
    peers: Kept<Peer>,
    tombstones: Kept<Tombstone>,
    former: FormerMembers,
    words_taken: WordsTaken,
    asked_everybody: WordsTaken,
}

impl PeerTable {
    /// An empty table for the node that holds `own_card`.
    #[must_use]
    pub const fn new(own_card: WirePublicKey) -> Self {
        Self {
            own_card,
            own_handle: None,
            peers: Kept::new(),
            tombstones: Kept::new(),
            former: FormerMembers::none_yet(),
            words_taken: WordsTaken::NONE,
            asked_everybody: WordsTaken::NONE,
        }
    }

    /// How many words of its cards this table has taken, for a request that leaves now.
    pub(crate) const fn words_taken(&self) -> WordsTaken {
        self.words_taken
    }

    /// Notes that this node asks every member to announce itself now, returning how many words were taken by then.
    pub(crate) const fn everybody_is_asked(&mut self) -> WordsTaken {
        self.asked_everybody = self.words_taken;
        self.asked_everybody
    }

    /// The cards listed Online.
    pub(crate) fn cards_here(&self, now_ms: u64) -> impl Iterator<Item = WirePublicKey> {
        self.peers
            .values(now_ms)
            .filter(|peer| !peer.is_away())
            .map(|peer| peer.card)
    }

    /// Whether the card is listed Online and told nothing since so many words were taken, no answer to a request among them.
    pub(crate) fn is_here_and_silent_since(
        &self,
        card: WirePublicKey,
        since: WordsTaken,
        now_ms: u64,
    ) -> bool {
        self.peers.get(&card, now_ms).is_some_and(|peer| {
            !peer.is_away() && !peer.last_told.here.stands_against_the_outcome_of(since)
        })
    }

    /// Counts one more word of a card and returns the count with it.
    const fn take_word(&mut self) -> WordsTaken {
        self.words_taken = self.words_taken.and_one_more();
        self.words_taken
    }

    /// This node's own effective handle, assigned against the table at the first call and never changed afterward.
    pub fn assign_own_handle(
        &mut self,
        requested: &AnnouncedHandle,
        now_ms: u64,
    ) -> Operated<LocalHandle> {
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            if let Some(own) = &table.own_handle {
                return own.clone();
            }
            let own = table.free_handle_for(requested, now_ms);
            table.own_handle = Some(own.clone());
            changes.push(TableChange::OwnHandleAssigned {
                requested: requested.clone(),
                handle: own.clone(),
            });
            own
        })
    }

    /// Takes a Presence whose signature verified when it tells of a session the held one gives way to, or is newer than all this node holds of the same one, and names an announced handle, returning its effects, this node's own announcement among them when the card may have missed it, or the rule that drops it.
    pub(crate) fn admit_presence(
        &mut self,
        presence: &Presence,
        now_ms: u64,
    ) -> Operated<Result<Vec<Effect>, PayloadDropRule>> {
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            table.refuse_own_or_aged(presence.card, presence.seq, now_ms)?;
            let told = ToldPublicFacts::of(&presence.public);
            let joined = Joined::told_by(&told);
            if let Some(peer) = table.peers.get_mut(&presence.card, now_ms) {
                peer.hear_session(joined, now_ms);
            }
            table.refuse_outlived(presence, joined, now_ms)?;
            let answers_a_departure = table.has_departed_since_it_spoke(presence.card, now_ms);
            let handle = presence
                .handle
                .parse::<AnnouncedHandle>()
                .map_err(|_outside_the_grammar| PayloadDropRule::HandleOutsideGrammar)?;
            let mut effects = lookup_refresh_effects(presence.card, &presence.addr);
            effects.extend(
                table
                    .may_have_missed_this_node(presence, now_ms)
                    .then_some(Effect::AnnounceSelf),
            );
            effects.extend(table.insert_if_unseen(
                changes,
                presence.card,
                &handle,
                now_ms,
                presence,
            ));
            let word = table.take_word();
            table.change_entry(changes, presence.card, now_ms, presence, |peer| {
                if answers_a_departure {
                    peer.two_sessions_heard = Some(now_ms);
                }
                peer.take_presence(presence, told, word, now_ms);
            });
            Ok(effects)
        })
    }

    /// Takes that a Presence was refused as no newer than what the table holds, asking to introduce this node to its card where that Presence is of an earlier session and the later one held may be dead, having told nothing for as long as a living one stays silent beside another, since the answer comes from one that lives.
    pub(crate) fn ask_who_lives(
        &mut self,
        refused: &Presence,
        a_living_one_is_silent_for: Duration,
        now_ms: u64,
    ) -> Operated<Vec<Effect>> {
        let speaks = Joined::told_by(&ToldPublicFacts::of(&refused.public));
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            let word = table.words_taken();
            table
                .peers
                .get_mut(&refused.card, now_ms)
                .is_some_and(|peer| {
                    peer.asks_who_lives(speaks, a_living_one_is_silent_for, word, now_ms)
                })
                .then_some(Effect::SendIntroduce(refused.card))
                .into_iter()
                .collect()
        })
    }

    /// Whether the Presence may come from a session of the card that never took this node's own: of a card held here as departed, or at other direct addresses than the Presence names.
    fn may_have_missed_this_node(&self, presence: &Presence, now_ms: u64) -> bool {
        self.peers.get(&presence.card, now_ms).is_some_and(|held| {
            held.is_gone()
                || held
                    .addr
                    .as_ref()
                    .is_some_and(|addr| addr.direct() != presence.addr.direct())
        })
    }

    /// The effective handle this node names `card` by, when the table holds the card.
    pub(crate) fn handle_of(&self, card: WirePublicKey, now_ms: u64) -> Option<LocalHandle> {
        self.peers
            .get(&card, now_ms)
            .map(|peer| peer.effective_handle.clone())
    }

    /// Takes a Departure whose signature verified when it is newer than all this node holds for its card, setting the card Gone and returning the drop of the held connection to it, or the rule that drops it.
    pub(crate) fn admit_departure(
        &mut self,
        departure: &Departure,
        now_ms: u64,
    ) -> Operated<Result<Vec<Effect>, PayloadDropRule>> {
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            table.refuse_own_or_aged(departure.card, departure.seq, now_ms)?;
            table.refuse_departure_told_before(departure, now_ms)?;
            let recorded = RecordedDeparture {
                latest_met: table
                    .peers
                    .get(&departure.card, now_ms)
                    .map_or(Joined::NotYetTold, |peer| peer.latest_met),
                seq: departure.seq,
                recorded_ms: now_ms,
            };
            table
                .tombstones
                .get_or_insert_with(departure.card, now_ms, Tombstone::empty)
                .record(recorded, now_ms);
            table.change_entry(changes, departure.card, now_ms, departure, |peer| {
                peer.take_departure(departure.seq, now_ms);
            });
            Ok(vec![Effect::DropHeldConnection(departure.card)])
        })
    }

    /// Takes an Unreachable report whose signature verified, setting the peer it names Unreachable, or returns the rule that drops it: stale, about a card absent or Gone, or older than the card's seq or its last direct contact.
    pub(crate) fn admit_unreachable(
        &mut self,
        report: &Unreachable,
        now_ms: u64,
    ) -> Operated<Result<(), PayloadDropRule>> {
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            if !is_within_announcement_max_age(report.ts, now_ms) {
                return Err(PayloadDropRule::OlderThanMaxAge);
            }
            table
                .change_entry(changes, report.card, now_ms, report, |peer| {
                    if peer.is_gone() {
                        Err(PayloadDropRule::ReportedCardGone)
                    } else {
                        peer.take_unreachable_report(report.ts, now_ms)
                    }
                })
                .unwrap_or(Err(PayloadDropRule::ReportedCardUnknown))
        })
    }

    /// Takes a gossip report of `node` as a new neighbor, asking to introduce this node to it unless it is an Online entry.
    #[must_use]
    pub fn neighbor_up(&self, node: WirePublicKey, now_ms: u64) -> Vec<Effect> {
        if self
            .peers
            .get(&node, now_ms)
            .is_some_and(|peer| peer.status == Status::Online)
        {
            return Vec::new();
        }
        vec![Effect::SendIntroduce(node)]
    }

    /// Takes a gossip report that `node` is no longer a neighbor, asking to probe it when it is in the table and not Gone.
    pub fn neighbor_down(&mut self, node: WirePublicKey, now_ms: u64) -> Operated<Vec<Effect>> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            if table.present_entry(node, now_ms).is_none() {
                return Vec::new();
            }
            vec![Effect::SendProbe(node)]
        })
    }

    /// Takes a request to `card` that failed at connect or at ack, setting it Unreachable and asking to announce that, unless it is Gone or a word of it was taken since the request left, which a failure from before it says nothing against, or, after a Probe of a card that outlived such a report, asking every member to announce itself and this node to be announced while the card has not stayed silent to such an ask, and, after an Introduce, asking to introduce this node to the card again where that was called for meanwhile.
    pub fn direct_contact_failed(
        &mut self,
        card: WirePublicKey,
        now_ms: u64,
        failed: FailedContactKind,
        words_taken_at_send: WordsTaken,
    ) -> Operated<Vec<Effect>> {
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            let asked_everybody = table.asked_everybody;
            table
                .change_present_entry(changes, card, now_ms, &failed, |peer| {
                    peer.take_failed_contact(failed, words_taken_at_send, asked_everybody, now_ms)
                })
                .unwrap_or_default()
                .into_iter()
                .chain(
                    (failed == FailedContactKind::Introduce)
                        .then(|| table.end_question(card, words_taken_at_send, now_ms))
                        .flatten(),
                )
                .collect()
        })
    }

    /// Takes a direct contact with `card` that succeeded, setting it Online unless it is Gone.
    pub fn direct_contact_succeeded(
        &mut self,
        card: WirePublicKey,
        now_ms: u64,
        succeeded: ContactSucceeded,
    ) -> Operated<()> {
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            let word = table.take_word();
            table.change_present_entry(changes, card, now_ms, &succeeded, |peer| {
                peer.take_direct_contact(word, now_ms);
            });
        })
    }

    /// Takes an Introduce that arrived on a connection from `card`, whole where the entry holds no Presence of its session, as a contact at the address it names where it holds one, asking to introduce this node back where it differs, or as a lookup refresh alone while the card stands departed, asking also to announce this node when the card has lost sight of it.
    pub fn receive_introduce(
        &mut self,
        card: WirePublicKey,
        introduce: &Introduce,
        now_ms: u64,
    ) -> Operated<Vec<Effect>> {
        let has_lost_sight = self.has_lost_sight_of_this_node(card, now_ms);
        let mut taken =
            self.receive_introduction(card, introduce, now_ms, |table, changes, handle| {
                if table.holds_a_presence_of_the_session(card, &introduce.public, now_ms) {
                    table.take_beside_a_presence(changes, card, introduce, now_ms)
                } else {
                    let word = table.words_taken();
                    table.take_as_told(changes, card, handle, introduce, word, now_ms)
                }
            });
        taken
            .value
            .extend(has_lost_sight.then_some(Effect::AnnounceSelf));
        taken
    }

    /// Takes an `IntroduceAck` that arrived on a connection to `card`, as an accepted Presence without the seq check but for what the card told since the Introduce it answers left, asking again where what was passed over differs, or, while the card stands departed, as a lookup refresh that changes no entry and, when a member's card answers, a call to ask every member to announce itself, a bounded number of times for each Departure.
    pub fn receive_introduce_ack(
        &mut self,
        card: WirePublicKey,
        ack: &IntroduceAck,
        words_taken_at_send: WordsTaken,
        now_ms: u64,
    ) -> Operated<Vec<Effect>> {
        let mut taken = self.receive_introduction(card, ack, now_ms, |table, changes, handle| {
            table.take_as_told(changes, card, handle, ack, words_taken_at_send, now_ms)
        });
        taken
            .value
            .extend(self.end_question(card, words_taken_at_send, now_ms));
        taken
    }

    /// Takes that an Introduce to `card` failed without telling whether the card is there, asking to introduce this node to it again where that was called for meanwhile.
    pub fn introduce_failed_unjudged(
        &mut self,
        card: WirePublicKey,
        words_taken_at_send: WordsTaken,
        now_ms: u64,
    ) -> Operated<Vec<Effect>> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            table
                .end_question(card, words_taken_at_send, now_ms)
                .into_iter()
                .collect()
        })
    }

    /// Ends the question to `card` that an Introduce which left then answers, returning the next one where a word called for it meanwhile.
    fn end_question(
        &mut self,
        card: WirePublicKey,
        words_taken_at_send: WordsTaken,
        now_ms: u64,
    ) -> Option<Effect> {
        let word = self.words_taken();
        self.peers
            .get_mut(&card, now_ms)?
            .end_question(words_taken_at_send, word)
            .then_some(Effect::SendIntroduce(card))
    }

    /// Whether the entry of `card` was filled by a Presence of the session whose public facts these are, and that session has not departed.
    fn holds_a_presence_of_the_session(
        &self,
        card: WirePublicKey,
        public: &[u8],
        now_ms: u64,
    ) -> bool {
        let joined = Joined::told_by(&ToldPublicFacts::of(public));
        self.peers
            .get(&card, now_ms)
            .is_some_and(|held| !held.is_gone() && held.seq.is_some() && held.joined == joined)
    }

    /// Takes the contact and the address of an Introduce whose card this node holds by a Presence, asking to introduce this node back where the entry calls for it.
    fn take_beside_a_presence(
        &mut self,
        changes: &mut Vec<TableChange>,
        card: WirePublicKey,
        introduce: &Introduce,
        now_ms: u64,
    ) -> Vec<Effect> {
        let mut effects = lookup_refresh_effects(card, &introduce.addr);
        let word = self.words_taken();
        let asks_now = self
            .change_entry(changes, card, now_ms, introduce, |peer| {
                peer.take_unplaced_introduce(&introduce.introduction(), word, now_ms)
            })
            .unwrap_or_default();
        effects.extend(asks_now.then_some(Effect::SendIntroduce(card)));
        effects
    }

    /// Takes of an Introduce or `IntroduceAck` what nothing told since so many words were taken stands against, listing its card when unseen and asking to introduce this node to it where what was passed over calls for that.
    fn take_as_told<Request: Introduces>(
        &mut self,
        changes: &mut Vec<TableChange>,
        card: WirePublicKey,
        handle: &AnnouncedHandle,
        request: &Request,
        told: WordsTaken,
        now_ms: u64,
    ) -> Vec<Effect> {
        let introduction = request.introduction();
        let word = self.words_taken();
        let newcomers_introduce = self.insert_if_unseen(changes, card, handle, now_ms, request);
        let mut effects = Vec::new();
        self.change_entry(changes, card, now_ms, request, |peer| {
            if peer.take_introduction(&introduction, told, now_ms) {
                effects = lookup_refresh_effects(card, introduction.addr);
            }
            peer.take_introduction_contact(word, now_ms);
            effects.extend(
                peer.asks_about(&introduction, word)
                    .then_some(Effect::SendIntroduce(card)),
            );
        });
        effects.extend(newcomers_introduce);
        effects
    }

    /// Whether `card`, introducing itself at `now_ms`, has lost sight of this node: a card introduces itself to those it does not list online, and one held here and not heard just now is no newcomer.
    fn has_lost_sight_of_this_node(&self, card: WirePublicKey, now_ms: u64) -> bool {
        self.peers.get(&card, now_ms).is_some_and(|peer| {
            !is_still_kept(NEWCOMER_INTRODUCES_ITSELF_WITHIN, peer.last_seen, now_ms)
        })
    }

    /// Whether the session this node holds for `card` is the latest it held and was heard beside an earlier one so lately that the earlier one, which may refuse for the span, may be what refuses a request to the card.
    pub(crate) fn holds_a_later_session(
        &self,
        card: WirePublicKey,
        an_earlier_one_may_refuse_for: Duration,
        now_ms: u64,
    ) -> bool {
        self.peers.get(&card, now_ms).is_some_and(|peer| {
            peer.joined == peer.latest_met
                && peer.two_sessions_heard.is_some_and(|heard_ms| {
                    is_still_kept(an_earlier_one_may_refuse_for, heard_ms, now_ms)
                })
        })
    }

    /// Takes a validated Message or file from `card` by what stands on it, inserting an unseen sender Online and asking to introduce this node to it, unless a Departure held for the card was sent at or after it.
    pub fn receive_message<'transfer>(
        &mut self,
        card: WirePublicKey,
        message: impl Into<Envelope<'transfer>>,
        now_ms: u64,
    ) -> Operated<Vec<Effect>> {
        let message = message.into();
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            let Some(handle) = announced_sender_handle(message) else {
                return Vec::new();
            };
            if let Some(departure_seq) = table.departure_sent_since(card, message.sent_at, now_ms) {
                table.insert_departed_if_unseen(
                    changes,
                    card,
                    &handle,
                    &message,
                    departure_seq,
                    now_ms,
                );
                return Vec::new();
            }
            let effects = table.insert_if_unseen(changes, card, &handle, now_ms, &message);
            let word = table.take_word();
            table.change_entry(changes, card, now_ms, &message, |peer| {
                peer.take_message(message, word, now_ms);
            });
            effects
        })
    }

    /// The member here under the name, or the one away that `members_away` names, none for a name that is neither's.
    pub fn member_met(&mut self, name: &str, now_ms: u64) -> Operated<Option<MetMember>> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            table
                .peers
                .values(now_ms)
                .find(|peer| !peer.is_away() && peer.effective_handle.as_str() == name)
                .or_else(|| {
                    table
                        .away(now_ms)
                        .into_iter()
                        .find(|away| away.effective_handle.as_str() == name)
                })
                .map(MetMember::of)
        })
    }

    /// Every member met that is not online, the last heard first and no more than `MOST_MEMBERS_REMEMBERED`, but for one no longer listed whose name this node or a listed member bears or another such one had later.
    pub fn members_away(&mut self, now_ms: u64) -> Operated<Vec<MetMember>> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            table.away(now_ms).into_iter().map(MetMember::of).collect()
        })
    }

    /// The members away, listed or former, the last heard first, a former one only where no listed member, no former one heard later and not this node bears its name.
    fn away(&self, now_ms: u64) -> Vec<&Peer> {
        let mut taken_names: BTreeSet<&str> = self
            .peers
            .values(now_ms)
            .map(|peer| &peer.effective_handle)
            .chain(&self.own_handle)
            .map(LocalHandle::as_str)
            .collect();
        let mut away: Vec<&Peer> = self.former.0.values().collect();
        away.sort_by_key(|former| Reverse(former.last_seen));
        away.retain(|former| taken_names.insert(former.effective_handle.as_str()));
        away.extend(self.peers.values(now_ms).filter(|peer| peer.is_away()));
        away.sort_by_key(|peer| Reverse(peer.last_seen));
        away.truncate(MOST_MEMBERS_REMEMBERED);
        away
    }

    /// Takes in the members a keeper kept beside those met, the later word of a member standing, but for this node's own card and without a word against one that is here.
    pub(crate) fn take_in_kept(&mut self, kept: Vec<LastHeard>, now_ms: u64) -> Operated<()> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            for member in kept {
                if member.card == table.own_card {
                    continue;
                }
                match table.met_mut(member.card, now_ms) {
                    Some(met) => met.take_kept_word(member),
                    None => table.former.take_in(Peer::kept(member)),
                }
            }
        })
    }

    /// Every member met that has shown something of itself, here or by a kept word, as it was last heard and where the keeper has another word of it or none, since a word of one that has shown nothing would take away the card that another session kept.
    pub(crate) fn members_to_keep(&mut self, now_ms: u64) -> Operated<Vec<LastHeard>> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            table
                .peers
                .values(now_ms)
                .chain(table.former.0.values())
                .filter(|met| met.kept_as_seen_at != Some(met.last_seen))
                .map(Peer::last_heard)
                .filter(|heard| heard.public.is_some())
                .collect()
        })
    }

    /// Notes that the keeper has taken the members as they were heard then.
    pub(crate) fn note_kept(&mut self, taken: &[LastHeard], now_ms: u64) -> Operated<()> {
        self.operate_after_forgetting_expired(now_ms, |table, _changes| {
            for member in taken {
                if let Some(met) = table.met_mut(member.card, now_ms) {
                    met.kept_as_seen_at = Some(member.heard_at);
                }
            }
        })
    }

    /// The member met of the card, listed or former.
    fn met_mut(&mut self, card: WirePublicKey, now_ms: u64) -> Option<&mut Peer> {
        self.peers
            .get_mut(&card, now_ms)
            .or_else(|| self.former.0.get_mut(&card))
    }

    /// Every entry still kept at `now_ms`, in card order.
    pub fn peers(&self, now_ms: u64) -> impl Iterator<Item = &Peer> {
        self.peers.values(now_ms)
    }

    /// Hands what an Introduce or `IntroduceAck` from `card` carries, once counted as a word of the card, to `take` under the handle it names; while the card stands departed it only refreshes the lookup, and when a member's card answers this node it also asks every member, a bounded number of times for each Departure, to announce itself, since that card is here and only a Presence lists it again.
    fn receive_introduction<Request: Introduces>(
        &mut self,
        card: WirePublicKey,
        request: &Request,
        now_ms: u64,
        take: impl FnOnce(&mut Self, &mut Vec<TableChange>, &AnnouncedHandle) -> Vec<Effect>,
    ) -> Operated<Vec<Effect>> {
        let introduction = request.introduction();
        self.operate_after_forgetting_expired(now_ms, |table, changes| {
            let Ok(handle) =
                admissible_introduction_handle(introduction.handle, introduction.public)
            else {
                return Vec::new();
            };
            match (table.stands_departed(card, now_ms), handle) {
                (false, Some(handle)) => {
                    table.take_word();
                    take(table, changes, &handle)
                }
                (true, Some(_member)) => {
                    let mut effects = lookup_refresh_effects(card, introduction.addr);
                    if Request::ANSWERS_THIS_NODE
                        && table
                            .tombstones
                            .get_mut(&card, now_ms)
                            .is_some_and(Tombstone::take_presence_ask)
                    {
                        effects.push(Effect::RequestPresence);
                    }
                    effects
                }
                (true | false, None) => lookup_refresh_effects(card, introduction.addr),
            }
        })
    }

    /// Runs one operation at `now_ms` once every entry whose time ran out is removed, handing back what it gave with those removals and every change it made.
    fn operate_after_forgetting_expired<Given>(
        &mut self,
        now_ms: u64,
        operation: impl FnOnce(&mut Self, &mut Vec<TableChange>) -> Given,
    ) -> Operated<Given> {
        let mut changes = Vec::new();
        for removed in self.peers.forget_expired(now_ms) {
            changes.push(TableChange::Removed {
                card: removed.card,
                handle: removed.effective_handle.clone(),
                status: removed.status,
            });
            self.former.take_in(removed);
        }
        let value = operation(self, &mut changes);
        Operated { value, changes }
    }

    /// Changes the entry of `card` and adds its status move, made by `input`, to `changes`, when the table holds the card.
    fn change_entry<Changed>(
        &mut self,
        changes: &mut Vec<TableChange>,
        card: WirePublicKey,
        now_ms: u64,
        input: &impl MovesTheTable,
        change: impl FnOnce(&mut Peer) -> Changed,
    ) -> Option<Changed> {
        let peer = self.peers.get_mut(&card, now_ms)?;
        let from = peer.status;
        let outcome = change(peer);
        if std::mem::discriminant(&from) != std::mem::discriminant(&peer.status) {
            changes.push(TableChange::Moved {
                card,
                handle: peer.effective_handle.clone(),
                from,
                to: peer.status,
                cause: input.cause(),
            });
        }
        Some(outcome)
    }

    /// Changes the entry of `card` as `change_entry` does, unless it is Gone.
    fn change_present_entry<Changed>(
        &mut self,
        changes: &mut Vec<TableChange>,
        card: WirePublicKey,
        now_ms: u64,
        input: &impl MovesTheTable,
        change: impl FnOnce(&mut Peer) -> Changed,
    ) -> Option<Changed> {
        self.change_entry(changes, card, now_ms, input, |peer| {
            (!peer.is_gone()).then(|| change(peer))
        })
        .flatten()
    }

    /// The entry of `card` unless it is Gone, since a Gone entry leaves Gone only through an accepted Presence, Introduce, `IntroduceAck` or Message.
    fn present_entry(&mut self, card: WirePublicKey, now_ms: u64) -> Option<&mut Peer> {
        self.peers
            .get_mut(&card, now_ms)
            .filter(|peer| !peer.is_gone())
    }

    /// Refuses a Presence or Departure of this node's own card, or one whose seq is older than the announcement max age.
    fn refuse_own_or_aged(
        &self,
        card: WirePublicKey,
        seq: u64,
        now_ms: u64,
    ) -> Result<(), PayloadDropRule> {
        if card == self.own_card {
            return Err(PayloadDropRule::FromOwnCard);
        }
        if !is_within_announcement_max_age(seq, now_ms) {
            return Err(PayloadDropRule::OlderThanMaxAge);
        }
        Ok(())
    }

    /// Refuses a Presence of the session that joined then when the held one stands against it, or when a Departure which stands for its session came after it.
    fn refuse_outlived(
        &self,
        presence: &Presence,
        joined: Joined,
        now_ms: u64,
    ) -> Result<(), PayloadDropRule> {
        if self
            .peers
            .get(&presence.card, now_ms)
            .is_some_and(|held| held.stands_against(joined, presence.seq))
        {
            return Err(PayloadDropRule::NotNewerThanHeld);
        }
        if self
            .tombstones
            .get(&presence.card, now_ms)
            .is_some_and(|left| {
                left.kept_at(now_ms)
                    .any(|departure| departure.came_after(joined, presence.seq))
            })
        {
            return Err(PayloadDropRule::NotNewerThanDeparture);
        }
        Ok(())
    }

    /// Refuses a Departure whose seq is not above all this node holds of the session it holds for the card.
    fn refuse_departure_told_before(
        &self,
        departure: &Departure,
        now_ms: u64,
    ) -> Result<(), PayloadDropRule> {
        let held = self
            .peers
            .get(&departure.card, now_ms)
            .and_then(|peer| peer.seq);
        if held.is_some_and(|held| departure.seq <= held) {
            return Err(PayloadDropRule::NotNewerThanHeld);
        }
        if self
            .departure_seq_of_the_held(departure.card, now_ms)
            .is_some_and(|departed| departure.seq <= departed)
        {
            return Err(PayloadDropRule::NotNewerThanDeparture);
        }
        Ok(())
    }

    /// The highest seq of the Departures held for `card` that stand for the session listed, or for any session when none is listed.
    fn departure_seq_of_the_held(&self, card: WirePublicKey, now_ms: u64) -> Option<u64> {
        let listed = self.peers.get(&card, now_ms);
        self.tombstones
            .get(&card, now_ms)?
            .kept_at(now_ms)
            .filter(|departure| listed.is_none_or(|peer| departure.stands_for(peer.joined)))
            .map(|departure| departure.seq)
            .max()
    }

    /// Whether the last payload this node took for the session it holds for `card`, Messages aside, is a Departure, which was another session's when the held one speaks again, since none says anything after its own.
    fn has_departed_since_it_spoke(&self, card: WirePublicKey, now_ms: u64) -> bool {
        self.departure_seq_of_the_held(card, now_ms)
            .is_some_and(|departed| {
                self.peers
                    .get(&card, now_ms)
                    .is_some_and(|held| held.seq == Some(departed))
            })
    }

    /// Whether this node holds a Departure of `card` and no entry newer than it, so an Introduce or `IntroduceAck`, which carry no seq, cannot show the card back.
    fn stands_departed(&self, card: WirePublicKey, now_ms: u64) -> bool {
        self.tombstones.get(&card, now_ms).is_some()
            && self.peers.get(&card, now_ms).is_none_or(Peer::is_gone)
    }

    /// The seq of the Departure held for `card` when it was sent at or after `sent_at`, so what the card sent then came from its departed session.
    fn departure_sent_since(&self, card: WirePublicKey, sent_at: u64, now_ms: u64) -> Option<u64> {
        self.departure_seq_of_the_held(card, now_ms)
            .filter(|departure_seq| *departure_seq >= sent_at)
    }

    /// Inserts `card` Gone since now under a free effective handle when unseen, adding its creation by the Message to `changes`, so a Message of its departed session is named without listing the card Online.
    fn insert_departed_if_unseen(
        &mut self,
        changes: &mut Vec<TableChange>,
        card: WirePublicKey,
        handle: &AnnouncedHandle,
        message: &Envelope<'_>,
        departure_seq: u64,
        now_ms: u64,
    ) {
        if self.peers.get(&card, now_ms).is_some() {
            return;
        }
        let mut departed = self.newly_listed(card, handle, now_ms);
        departed.take_departure(departure_seq, now_ms);
        changes.push(creation_of(&departed, handle, message));
        self.peers.insert(card, departed, now_ms);
    }

    /// Inserts `card` Online under a free effective handle when unseen, adding its creation by `input` to `changes`, and returns the Introduce that a newcomer calls for.
    fn insert_if_unseen(
        &mut self,
        changes: &mut Vec<TableChange>,
        card: WirePublicKey,
        handle: &AnnouncedHandle,
        now_ms: u64,
        input: &impl MovesTheTable,
    ) -> Vec<Effect> {
        if self.peers.get(&card, now_ms).is_some() {
            return Vec::new();
        }
        let seen = self.newly_listed(card, handle, now_ms);
        changes.push(creation_of(&seen, handle, input));
        self.peers.insert(card, seen, now_ms);
        vec![Effect::SendIntroduce(card)]
    }

    /// A new entry of `card` under a free effective handle, which shows what the card had sent before the table last forgot it.
    fn newly_listed(&mut self, card: WirePublicKey, handle: &AnnouncedHandle, now_ms: u64) -> Peer {
        Peer {
            shown_before: self.former.give_back(card),
            ..Peer::first_seen(card, self.free_handle_for(handle, now_ms), now_ms)
        }
    }

    /// The handle a new entry announcing `announced` takes at `now_ms`: free beside every entry seen before it.
    fn free_handle_for(&self, announced: &AnnouncedHandle, now_ms: u64) -> LocalHandle {
        let taken = self
            .peers
            .values(now_ms)
            .map(|peer| &peer.effective_handle)
            .chain(&self.own_handle)
            .cloned()
            .collect();
        LocalHandle::assign(announced, &taken)
    }
}

/// The creation of `created` by `input`, the entry assigned for the `requested` handle.
fn creation_of(
    created: &Peer,
    requested: &AnnouncedHandle,
    input: &impl MovesTheTable,
) -> TableChange {
    TableChange::Created {
        card: created.card,
        requested: requested.clone(),
        handle: created.effective_handle.clone(),
        status: created.status,
        cause: input.cause(),
    }
}

/// The handle a Message or a file announces its sender by, or none when the text is outside the announced-handle grammar and the node drops it (spec 3.1).
pub fn announced_sender_handle(message: Envelope<'_>) -> Option<AnnouncedHandle> {
    message.handle.parse().ok()
}

/// What an Introduce or `IntroduceAck` carries.
struct Introduction<'request> {
    handle: Option<&'request str>,
    public: &'request [u8],
    attached: bool,
    addr: &'request Addr,
}

/// An Introduce or `IntroduceAck`: a request that moves the table by what it carries.
trait Introduces: MovesTheTable {
    /// Whether the card gives this in answer to a request of this node.
    const ANSWERS_THIS_NODE: bool;

    /// What this request carries.
    fn introduction(&self) -> Introduction<'_>;
}

impl Introduces for Introduce {
    const ANSWERS_THIS_NODE: bool = false;

    fn introduction(&self) -> Introduction<'_> {
        Introduction {
            handle: self.handle.as_deref(),
            public: &self.public,
            attached: self.attached,
            addr: &self.addr,
        }
    }
}

impl Introduces for IntroduceAck {
    const ANSWERS_THIS_NODE: bool = true;

    fn introduction(&self) -> Introduction<'_> {
        Introduction {
            handle: self.handle.as_deref(),
            public: &self.public,
            attached: self.attached,
            addr: &self.addr,
        }
    }
}

/// An Introduce or `IntroduceAck` the node drops: its handle is outside the announced-handle grammar, or its `public` is one no card sends (spec 3.1, 3.5).
#[derive(Debug)]
pub struct InadmissibleIntroduction;

/// The handle an Introduce or `IntroduceAck` names, none when it names no handle, or `InadmissibleIntroduction` when the node drops it.
pub fn admissible_introduction_handle(
    handle: Option<&str>,
    public: &[u8],
) -> Result<Option<AnnouncedHandle>, InadmissibleIntroduction> {
    let Some(handle) = handle else {
        return Ok(None);
    };
    let announced = handle
        .parse::<AnnouncedHandle>()
        .map_err(|_outside_the_grammar| InadmissibleIntroduction)?;
    if is_card_public(public) {
        Ok(Some(announced))
    } else {
        Err(InadmissibleIntroduction)
    }
}

/// Whether `stamp` is no older than the announcement max age by the clock reading `now_ms`.
pub const fn is_within_announcement_max_age(stamp: u64, now_ms: u64) -> bool {
    stamp >= now_ms.saturating_sub(ANNOUNCEMENT_MAX_AGE_MS)
}

/// Whether `seq` is dated no further ahead of the clock reading `now_ms` than the announcement max age.
pub const fn is_within_announcement_max_age_ahead(seq: u64, now_ms: u64) -> bool {
    seq <= now_ms.saturating_add(ANNOUNCEMENT_MAX_AGE_MS)
}

/// Whether something kept for the period from `since_ms` is still kept at `now_ms`.
fn is_still_kept(period: Duration, since_ms: u64, now_ms: u64) -> bool {
    Duration::from_millis(now_ms.saturating_sub(since_ms)) < period
}

impl Expiring for Peer {
    fn is_kept_at(&self, now_ms: u64) -> bool {
        self.away_since()
            .is_none_or(|since_ms| is_still_kept(AWAY_ENTRY_RETENTION, since_ms, now_ms))
    }
}

impl Expiring for Tombstone {
    fn is_kept_at(&self, now_ms: u64) -> bool {
        self.kept_at(now_ms).next().is_some()
    }
}

/// The effects every accepted Presence and every Introduce or `IntroduceAck` calls for: replace the lookup entry, drop the held connection.
fn lookup_refresh_effects(card: WirePublicKey, addr: &Addr) -> Vec<Effect> {
    vec![
        Effect::ReplaceLookupEntry {
            card,
            addr: addr.clone(),
        },
        Effect::DropHeldConnection(card),
    ]
}

impl Peer {
    /// A newly seen entry, Online and seen now, before the event that brought it fills in what it carried.
    const fn first_seen(card: WirePublicKey, effective_handle: LocalHandle, now_ms: u64) -> Self {
        Self {
            card,
            effective_handle,
            public: None,
            attached: false,
            addr: None,
            status: Status::Online,
            last_seen: now_ms,
            joined: Joined::NotYetTold,
            session_told_ms: now_ms,
            latest_met: Joined::NotYetTold,
            two_sessions_heard: None,
            seq: None,
            attached_told_at: None,
            last_direct_contact_ms: None,
            last_told: LastTold::NEVER,
            question: Question::NoneOut,
            outlived_a_report: false,
            shown_before: None,
            kept_as_seen_at: None,
        }
    }

    /// A member that this node has not met and that its keeper kept: away since it was last heard.
    fn kept(member: LastHeard) -> Self {
        Self {
            shown_before: member.public,
            status: Status::Gone {
                since_ms: member.heard_at,
            },
            kept_as_seen_at: Some(member.heard_at),
            ..Self::first_seen(member.card, member.name, member.heard_at)
        }
    }

    /// The member as this node last heard it.
    fn last_heard(&self) -> LastHeard {
        LastHeard {
            card: self.card,
            name: self.effective_handle.clone(),
            heard_at: self.last_seen,
            public: self.last_shown().map(<[u8]>::to_vec),
        }
    }

    /// Takes what a keeper kept of the member: its time and what it showed where the member is away and was heard later there, and what it showed alone where it has shown nothing here.
    fn take_kept_word(&mut self, kept: LastHeard) {
        if self.is_away() && kept.heard_at > self.last_seen {
            self.last_seen = kept.heard_at;
            self.kept_as_seen_at = Some(kept.heard_at);
            self.public = None;
            self.shown_before = kept.public;
        } else if self.last_shown().is_none() {
            self.shown_before = kept.public;
        }
    }

    /// The `public` mapping it last sent, before the table last forgot it if not since.
    fn last_shown(&self) -> Option<&[u8]> {
        self.public.as_deref().or(self.shown_before.as_deref())
    }

    /// Whether the member is not here.
    const fn is_away(&self) -> bool {
        !matches!(self.status, Status::Online)
    }

    /// Since when the member is not here, by this node's clock, none while it is.
    const fn away_since(&self) -> Option<u64> {
        match self.status {
            Status::Online => None,
            Status::Unreachable { since_ms } | Status::Gone { since_ms } => Some(since_ms),
        }
    }

    /// Whether the entry departed and awaits its removal.
    const fn is_gone(&self) -> bool {
        matches!(self.status, Status::Gone { .. })
    }

    /// Whether the entry stands against a Presence of that seq from the session that joined then: against an earlier joined session while it is Online and, once Gone, up to its Departure, against its own session up to the seq held, and never against a later joined one, which only an entry told when its session joined can know.
    fn stands_against(&self, joined: Joined, seq: u64) -> bool {
        let is_not_newer = self.seq.is_some_and(|held| seq <= held);
        match self.status {
            Status::Online if self.joined.is_later_than(joined) => true,
            Status::Unreachable { .. } if self.joined.is_later_than(joined) => false,
            Status::Online | Status::Unreachable { .. } | Status::Gone { .. } => {
                is_not_newer && !joined.is_later_than(self.joined)
            }
        }
    }

    /// Notes when a session of the card speaks while the entry holds another, whether or not the entry holds it from then on.
    fn hear_session(&mut self, joined: Joined, now_ms: u64) {
        if self.joined != Joined::NotYetTold && self.joined != joined {
            self.two_sessions_heard = Some(now_ms);
        }
    }

    /// Records what a session says of itself now and when it joined, forgetting the seq held of another session.
    fn take_public_facts(&mut self, told: ToldPublicFacts, now_ms: u64) {
        let joined = Joined::told_by(&told);
        self.public = Some(told.says);
        self.session_told_ms = now_ms;
        self.latest_met = self.latest_met.max(joined);
        if joined != self.joined {
            self.joined = joined;
            self.seq = None;
        }
    }

    /// Records a Presence, which told those public facts: what it carries, seen now, Online.
    fn take_presence(
        &mut self,
        presence: &Presence,
        told: ToldPublicFacts,
        word: WordsTaken,
        now_ms: u64,
    ) {
        self.take_public_facts(told, now_ms);
        self.attached = presence.attached;
        self.attached_told_at = Some(presence.seq);
        self.addr = Some(presence.addr.clone());
        self.seq = Some(presence.seq);
        self.last_seen = now_ms;
        self.outlived_a_report = match self.status {
            Status::Online => self.outlived_a_report,
            Status::Unreachable { .. } => true,
            Status::Gone { .. } => false,
        };
        self.status = Status::Online;
        self.last_told = LastTold::all_at(word);
    }

    /// Records each thing an Introduce or `IntroduceAck` carries as told with so many words taken, unless the card told that thing since, returning whether it took the address.
    fn take_introduction(
        &mut self,
        introduction: &Introduction<'_>,
        told: WordsTaken,
        now_ms: u64,
    ) -> bool {
        let facts = ToldPublicFacts::of(introduction.public);
        self.hear_session(Joined::told_by(&facts), now_ms);
        if !self.last_told.public.stands_against_the_outcome_of(told) {
            self.take_public_facts(facts, now_ms);
            self.last_told.public = told;
        }
        if !self.last_told.attached.stands_against_the_outcome_of(told) {
            self.attached = introduction.attached;
            self.last_told.attached = told;
        }
        let takes_address = !self.last_told.addr.stands_against_the_outcome_of(told);
        if takes_address {
            self.addr = Some(introduction.addr.clone());
            self.last_told.addr = told;
        }
        takes_address
    }

    /// Records an Introduce that may be older or newer than the Presence the entry holds: its address and the contact alone, returning whether a question about it leaves now.
    fn take_unplaced_introduce(
        &mut self,
        introduction: &Introduction<'_>,
        word: WordsTaken,
        now_ms: u64,
    ) -> bool {
        let asks_now = self.asks_about(introduction, word);
        self.session_told_ms = now_ms;
        self.addr = Some(introduction.addr.clone());
        self.last_told.addr = word;
        self.take_introduction_contact(word, now_ms);
        asks_now
    }

    /// Calls for a question where the entry holds anything else than an Introduce or `IntroduceAck` tells, but for one of a session that joined before the one held, returning whether the question leaves now.
    fn asks_about(&mut self, introduction: &Introduction<'_>, word: WordsTaken) -> bool {
        let told = ToldPublicFacts::of(introduction.public);
        let differs = self.public.as_ref() != Some(&told.says)
            || self.attached != introduction.attached
            || self.addr.as_ref() != Some(introduction.addr);
        differs
            && !self.joined.is_later_than(Joined::told_by(&told))
            && self.question.call_for(word)
    }

    /// Calls for a question where a session that joined before the one held here speaks and the held one told nothing for as long as a living one stays silent beside another, unless one is out, returning whether it leaves now.
    fn asks_who_lives(
        &mut self,
        speaks: Joined,
        a_living_one_is_silent_for: Duration,
        word: WordsTaken,
        now_ms: u64,
    ) -> bool {
        !self.is_away()
            && self.joined.is_later_than(speaks)
            && !is_still_kept(a_living_one_is_silent_for, self.session_told_ms, now_ms)
            && self.question == Question::NoneOut
            && self.question.call_for(word)
    }

    /// Ends the question that an Introduce which left then answers, returning whether the next one leaves now, none to a member that has departed.
    const fn end_question(&mut self, words_taken_at_send: WordsTaken, word: WordsTaken) -> bool {
        if self.is_gone() {
            self.question = Question::NoneOut;
        }
        self.question.end(words_taken_at_send, word)
    }

    /// Records that an Introduce or `IntroduceAck` came, whatever it carries: seen now, a direct contact.
    const fn take_introduction_contact(&mut self, word: WordsTaken, now_ms: u64) {
        self.last_seen = now_ms;
        self.take_direct_contact(word, now_ms);
    }

    /// Records an Unreachable report observed at `ts`: Unreachable, unless the held seq is above `ts` or a direct contact came after it, each named as the rule that drops the report.
    fn take_unreachable_report(&mut self, ts: u64, now_ms: u64) -> Result<(), PayloadDropRule> {
        if self.seq.is_some_and(|held| ts < held) {
            return Err(PayloadDropRule::ReportOlderThanHeldSeq);
        }
        if self
            .last_direct_contact_ms
            .is_some_and(|contact_ms| contact_ms > ts)
        {
            return Err(PayloadDropRule::ReportBeforeDirectContact);
        }
        self.become_unreachable(now_ms);
        Ok(())
    }

    /// Sets the entry Unreachable, since now unless it was so already.
    const fn become_unreachable(&mut self, now_ms: u64) {
        let since_ms = match self.status {
            Status::Unreachable { since_ms } => since_ms,
            Status::Online | Status::Gone { .. } => now_ms,
        };
        self.outlived_a_report = false;
        self.status = Status::Unreachable { since_ms };
    }

    /// Records a request that failed, returning what it calls for: nothing where the card told since the request left that it is here, an ask to every member, and this node's own announcement for a card that may not reach it either, where the Probe may have failed for this node alone and the card told something since the last such ask, and else, with the entry Unreachable, the report of that.
    fn take_failed_contact(
        &mut self,
        failed: FailedContactKind,
        words_taken_at_send: WordsTaken,
        asked_everybody: WordsTaken,
        now_ms: u64,
    ) -> Vec<Effect> {
        let here = self.last_told.here;
        if here.stands_against_the_outcome_of(words_taken_at_send) {
            return Vec::new();
        }
        if failed == FailedContactKind::Probe
            && self.outlived_a_report
            && here.stands_against_the_outcome_of(asked_everybody)
        {
            return vec![Effect::RequestPresence, Effect::AnnounceSelf];
        }
        self.become_unreachable(now_ms);
        vec![Effect::BroadcastUnreachable(self.card)]
    }

    /// Records a direct contact now: Online, told by the card's word or its acknowledgement.
    const fn take_direct_contact(&mut self, word: WordsTaken, now_ms: u64) {
        self.last_told.here = word;
        self.last_direct_contact_ms = Some(now_ms);
        self.outlived_a_report = false;
        self.status = Status::Online;
    }

    /// Records a Departure: its seq as the highest held, Gone from now.
    const fn take_departure(&mut self, seq: u64, now_ms: u64) {
        self.seq = Some(seq);
        self.status = Status::Gone { since_ms: now_ms };
    }

    /// Records a Message: its attached flag unless a Presence or Message sent after it told that, seen now, a direct contact.
    fn take_message(&mut self, message: Envelope<'_>, word: WordsTaken, now_ms: u64) {
        if self
            .attached_told_at
            .is_none_or(|told_at| told_at <= message.sent_at)
        {
            self.attached = message.attached;
            self.attached_told_at = Some(message.sent_at);
            self.last_told.attached = word;
        }
        self.last_seen = now_ms;
        self.take_direct_contact(word, now_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::payload::ZERO_MAC;
    use crate::public_mapping::PublicMapping;
    use crate::public_mapping::tests::{SPEC_PUBLIC_CAP_BYTES, public_mapping_of_bytes};
    use crate::seeded_draws::Draws;
    use crate::wire::{
        Departure, Introduce, IntroduceAck, Message, MessageId, Presence, SignatureBytes,
        Unreachable, Version,
    };
    use std::num::NonZeroU64;
    use std::slice;

    const SPEC_ANNOUNCEMENT_MAX_AGE_MS: u64 = 300_000;
    const SPEC_GONE_ENTRY_RETENTION_MS: u64 = 3_600_000;
    const NOW_MS: u64 = 1_700_000_000_000;
    const OWN_CARD: WirePublicKey = WirePublicKey::from_bytes([1; 32]);
    const PEER_CARD: WirePublicKey = WirePublicKey::from_bytes([2; 32]);
    const PEER_HANDLE: &str = "bob";
    const FIRST_SEQ: u64 = 1_699_999_999_000;
    const FIRST_PUBLIC: &[u8] = br#"{"role":"reviewer"}"#;
    const FIRST_RELAY: &str = "https://relay-first.example";
    const LATER_MS: u64 = 1_700_000_060_000;
    const SECOND_SEQ: u64 = 1_700_000_030_000;
    const SECOND_HANDLE: &str = "carol";
    const SECOND_PUBLIC: &[u8] = br#"{"role":"author"}"#;
    const SECOND_RELAY: &str = "https://relay-second.example";
    const SECOND_DIRECT: &str = "192.0.2.7:4433";
    const SECOND_DIRECT_AT_ANOTHER_PORT: &str = "192.0.2.7:4434";
    const DEPARTURE_SEQ: u64 = 1_700_000_040_000;
    const OLDEST_ACCEPTED_SEQ: u64 = NOW_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS;
    const DEPARTURE_SEQ_FROM_A_CLOCK_AHEAD: u64 = NOW_MS + 400_000;
    const PRESENCE_SEQ_FROM_A_CLOCK_AHEAD: u64 = NOW_MS + 350_000;
    const TOMBSTONE_LAST_KEPT_MS: u64 = NOW_MS + SPEC_ANNOUNCEMENT_MAX_AGE_MS - 1;
    const TOMBSTONE_FORGOTTEN_MS: u64 = NOW_MS + SPEC_ANNOUNCEMENT_MAX_AGE_MS;
    const FIRST_MEMBER_CARD: WirePublicKey = WirePublicKey::from_bytes([4; 32]);
    const SECOND_MEMBER_CARD: WirePublicKey = WirePublicKey::from_bytes([5; 32]);
    const THIRD_NODE_CARD: WirePublicKey = WirePublicKey::from_bytes([6; 32]);
    const REQUESTED_HANDLE: &str = "hal";
    const NOT_AN_ANNOUNCED_HANDLE: &str = "Hal";
    const SECOND_MEMBER_EFFECTIVE_HANDLE: &str = "hal-2";
    const RESTART_SEQ: u64 = 1_700_000_050_000;
    const REPORTER_CARD: WirePublicKey = WirePublicKey::from_bytes([7; 32]);
    const OBSERVED_TS: u64 = 1_700_000_001_000;
    const SEQ_BEFORE_OBSERVATION: u64 = 1_700_000_000_500;
    const REPORT_RECEIVED_MS: u64 = NOW_MS + 1_000;
    const OLDEST_TAKEN_REPORT_TS: u64 = REPORT_RECEIVED_MS - SPEC_ANNOUNCEMENT_MAX_AGE_MS;
    const GONE_LAST_KEPT_MS: u64 = NOW_MS + SPEC_GONE_ENTRY_RETENTION_MS - 1;
    const GONE_REMOVED_MS: u64 = NOW_MS + SPEC_GONE_ENTRY_RETENTION_MS;
    const SENT_AFTER_DEPARTURE: u64 = DEPARTURE_SEQ + 1;
    const MESSAGE_ID: MessageId = [3; 16];
    const BODY: &str = "hello";

    fn message_from(handle: &str, attached: bool) -> Message {
        Message {
            v: Version::CURRENT,
            id: MESSAGE_ID,
            to: OWN_CARD,
            handle: handle.to_owned(),
            attached,
            sent_at: NOW_MS,
            body: BODY.to_owned(),
            mac: ZERO_MAC,
        }
    }

    fn first_addr() -> Addr {
        Addr::from_endpoint_report([FIRST_RELAY.to_owned()], [])
    }

    fn second_addr() -> Addr {
        Addr::from_endpoint_report([SECOND_RELAY.to_owned()], [SECOND_DIRECT.parse().unwrap()])
    }

    fn second_session_presence(card: WirePublicKey) -> Presence {
        Presence {
            handle: SECOND_HANDLE.to_owned(),
            public: SECOND_PUBLIC.to_vec(),
            attached: false,
            addr: second_addr(),
            ..presence(card, SECOND_HANDLE, SECOND_SEQ)
        }
    }

    fn departure(card: WirePublicKey, seq: u64) -> Departure {
        Departure {
            v: Version::CURRENT,
            card,
            seq,
            mac: ZERO_MAC,
            sig: SignatureBytes([0; 64]),
        }
    }

    fn introduce(handle: Option<&str>) -> Introduce {
        Introduce {
            v: Version::CURRENT,
            handle: handle.map(str::to_owned),
            public: SECOND_PUBLIC.to_vec(),
            attached: true,
            addr: second_addr(),
            mac: ZERO_MAC,
        }
    }

    fn introduce_ack(handle: Option<&str>) -> IntroduceAck {
        IntroduceAck {
            v: Version::CURRENT,
            handle: handle.map(str::to_owned),
            public: SECOND_PUBLIC.to_vec(),
            attached: true,
            addr: second_addr(),
            mac: ZERO_MAC,
        }
    }

    fn introduction_effects(card: WirePublicKey) -> Vec<Effect> {
        vec![
            Effect::ReplaceLookupEntry {
                card,
                addr: second_addr(),
            },
            Effect::DropHeldConnection(card),
            Effect::SendIntroduce(card),
        ]
    }

    fn lookup_only(card: WirePublicKey) -> Vec<Effect> {
        vec![
            Effect::ReplaceLookupEntry {
                card,
                addr: second_addr(),
            },
            Effect::DropHeldConnection(card),
        ]
    }

    /// The effects of an ack that a departed member's card gives.
    fn departed_member_ack_effects(card: WirePublicKey) -> Vec<Effect> {
        let mut effects = lookup_only(card);
        effects.push(Effect::RequestPresence);
        effects
    }

    /// The effects of an Introduce from a card held here and not heard just now.
    fn unheard_card_introduce_effects(card: WirePublicKey) -> Vec<Effect> {
        let mut effects = lookup_only(card);
        effects.push(Effect::AnnounceSelf);
        effects
    }

    fn unreachable_report(card: WirePublicKey, ts: u64) -> Unreachable {
        Unreachable {
            v: Version::CURRENT,
            card,
            reporter: REPORTER_CARD,
            ts,
            mac: ZERO_MAC,
            sig: SignatureBytes([0; 64]),
        }
    }

    fn snapshot(table: &PeerTable, now_ms: u64) -> Vec<Peer> {
        table.peers(now_ms).cloned().collect()
    }

    fn presence(card: WirePublicKey, handle: &str, seq: u64) -> Presence {
        Presence {
            v: Version::CURRENT,
            card,
            handle: handle.to_owned(),
            public: FIRST_PUBLIC.to_vec(),
            attached: true,
            addr: first_addr(),
            seq,
            mac: ZERO_MAC,
            sig: SignatureBytes([0; 64]),
        }
    }

    impl<Given: std::fmt::Debug> Operated<Result<Given, PayloadDropRule>> {
        #[track_caller]
        fn admitted(self) -> Given {
            match self.value {
                Ok(given) => given,
                Err(rule) => panic!("the table dropped the payload by {rule:?}"),
            }
        }

        #[track_caller]
        fn dropped_by(self) -> PayloadDropRule {
            self.value.expect_err("the table admitted the payload")
        }
    }

    fn only_peer(table: &PeerTable, now_ms: u64) -> Peer {
        let peers: Vec<Peer> = table.peers(now_ms).cloned().collect();
        assert_eq!(peers.len(), 1, "{peers:?}");
        peers.into_iter().next().unwrap()
    }

    fn accept_presence(table: &mut PeerTable, presence: &Presence, now_ms: u64) {
        assert_ne!(
            table.admit_presence(presence, now_ms).admitted(),
            vec![],
            "a setup Presence changed nothing in the table"
        );
    }

    #[derive(Debug, PartialEq)]
    struct Carried<'peer> {
        handle: &'peer str,
        public: Option<&'peer [u8]>,
        attached: bool,
        addr: Option<&'peer Addr>,
        status: Status,
        last_seen: u64,
    }

    fn carried(peer: &Peer) -> Carried<'_> {
        Carried {
            handle: peer.effective_handle.as_str(),
            public: peer.public.as_deref(),
            attached: peer.attached,
            addr: peer.addr.as_ref(),
            status: peer.status,
            last_seen: peer.last_seen,
        }
    }

    fn listed(table: &PeerTable, now_ms: u64) -> Vec<(WirePublicKey, Carried<'_>)> {
        table
            .peers(now_ms)
            .map(|peer| (peer.card, carried(peer)))
            .collect()
    }

    #[test]
    fn a_message_from_an_unseen_card_lists_its_sender_online_and_asks_for_an_introduce_test_8() {
        let mut table = PeerTable::new(OWN_CARD);
        let effects = table
            .receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), NOW_MS)
            .value;
        assert_eq!(effects, vec![Effect::SendIntroduce(PEER_CARD)]);
        assert_eq!(
            listed(&table, NOW_MS),
            vec![(
                PEER_CARD,
                Carried {
                    handle: PEER_HANDLE,
                    public: None,
                    attached: true,
                    addr: None,
                    status: Status::Online,
                    last_seen: NOW_MS
                }
            )]
        );
    }

    #[test]
    fn a_presence_from_an_unknown_card_inserts_it_online_and_calls_for_lookup_drop_and_introduce_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        let effects = table
            .admit_presence(&presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ), NOW_MS)
            .admitted();
        assert_eq!(
            effects,
            vec![
                Effect::ReplaceLookupEntry {
                    card: PEER_CARD,
                    addr: first_addr()
                },
                Effect::DropHeldConnection(PEER_CARD),
                Effect::SendIntroduce(PEER_CARD),
            ]
        );
        assert_eq!(
            listed(&table, NOW_MS),
            vec![(
                PEER_CARD,
                Carried {
                    handle: PEER_HANDLE,
                    public: Some(FIRST_PUBLIC),
                    attached: true,
                    addr: Some(&first_addr()),
                    status: Status::Online,
                    last_seen: NOW_MS
                }
            )]
        );
    }

    #[test]
    fn a_replayed_presence_with_a_lower_or_equal_seq_changes_nothing_test_20() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(&mut table, &second_session_presence(PEER_CARD), NOW_MS);
        let before = snapshot(&table, NOW_MS);
        for replayed_seq in [FIRST_SEQ, SECOND_SEQ] {
            let replay = presence(PEER_CARD, PEER_HANDLE, replayed_seq);
            assert_eq!(
                table.admit_presence(&replay, LATER_MS).dropped_by(),
                PayloadDropRule::NotNewerThanHeld
            );
            assert_eq!(snapshot(&table, LATER_MS), before);
        }
    }

    /// How a node holds a card when a Presence of it comes.
    #[derive(Debug, Clone, Copy)]
    enum Held {
        Listed,
        ListedAtADirectAddress,
        Departed,
        Unreachable,
        ByAMessageAlone,
    }

    /// A table that holds the card of the peer that way, at the first address but for the card listed at a direct one, which stands at the second.
    fn table_holding(held: Held) -> PeerTable {
        match held {
            Held::Listed => table_showing_the_first_card(),
            Held::ListedAtADirectAddress => {
                let mut table = PeerTable::new(OWN_CARD);
                let at_a_direct_address = Presence {
                    addr: second_addr(),
                    ..presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ)
                };
                accept_presence(&mut table, &at_a_direct_address, NOW_MS);
                table
            }
            Held::Departed => {
                let mut table = table_showing_the_first_card();
                let left = departure(PEER_CARD, FIRST_SEQ + 1);
                let _effects = table.admit_departure(&left, NOW_MS).admitted();
                table
            }
            Held::Unreachable => {
                let mut table = table_showing_the_first_card();
                let report = unreachable_report(PEER_CARD, NOW_MS);
                table.admit_unreachable(&report, NOW_MS).admitted();
                table
            }
            Held::ByAMessageAlone => {
                let mut table = PeerTable::new(OWN_CARD);
                let message = message_from(PEER_HANDLE, true);
                let _effects = table.receive_message(PEER_CARD, &message, NOW_MS);
                table
            }
        }
    }

    #[test]
    fn a_presence_of_a_card_back_from_gone_or_at_other_direct_addresses_calls_for_this_nodes_own_spec_3_8()
     {
        let at_another_relay = Addr::from_endpoint_report([SECOND_RELAY.to_owned()], []);
        let at_another_port = Addr::from_endpoint_report(
            [SECOND_RELAY.to_owned()],
            [SECOND_DIRECT_AT_ANOTHER_PORT.parse().unwrap()],
        );
        for (held, addr, is_answered) in [
            (Held::Listed, first_addr(), false),
            (Held::Listed, at_another_relay.clone(), false),
            (Held::Listed, second_addr(), true),
            (Held::Departed, first_addr(), true),
            (Held::Unreachable, first_addr(), false),
            (Held::Unreachable, second_addr(), true),
            (Held::ByAMessageAlone, second_addr(), false),
            (Held::ListedAtADirectAddress, at_another_port, true),
            (Held::ListedAtADirectAddress, at_another_relay, true),
        ] {
            let mut table = table_holding(held);
            let came = Presence {
                addr: addr.clone(),
                ..presence(PEER_CARD, PEER_HANDLE, SECOND_SEQ)
            };

            let effects = table.admit_presence(&came, LATER_MS).admitted();

            assert_eq!(
                effects.contains(&Effect::AnnounceSelf),
                is_answered,
                "held: {held:?}, at: {addr:?}"
            );
        }
    }

    #[test]
    fn two_members_that_each_held_the_other_gone_announce_once_each_and_then_no_more_spec_3_8() {
        const MOST_PRESENCES_WATCHED: usize = 8;
        let cards = [OWN_CARD, PEER_CARD];
        let mut tables = cards.map(PeerTable::new);
        for (own, table) in tables.iter_mut().enumerate() {
            let other = cards[1 - own];
            accept_presence(table, &presence(other, PEER_HANDLE, FIRST_SEQ), NOW_MS);
            let left = departure(other, FIRST_SEQ + 1);
            let _effects = table.admit_departure(&left, NOW_MS).admitted();
        }
        let mut sender = 0;
        let mut answered = Vec::new();

        for seq in (NOW_MS..).take(MOST_PRESENCES_WATCHED) {
            let receiver = 1 - sender;
            let came = presence(cards[sender], PEER_HANDLE, seq);
            let effects = tables[receiver].admit_presence(&came, seq).admitted();
            answered.push(effects.contains(&Effect::AnnounceSelf));
            if answered.last() == Some(&false) {
                break;
            }
            sender = receiver;
        }

        assert_eq!(answered, [true, true, false]);
    }

    #[test]
    fn a_newer_presence_of_a_known_card_replaces_what_it_carries_and_keeps_the_handle_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        let effects = table
            .admit_presence(&second_session_presence(PEER_CARD), LATER_MS)
            .admitted();
        assert_eq!(
            effects,
            vec![
                Effect::ReplaceLookupEntry {
                    card: PEER_CARD,
                    addr: second_addr()
                },
                Effect::DropHeldConnection(PEER_CARD),
                Effect::AnnounceSelf,
            ]
        );
        assert_eq!(
            carried(&only_peer(&table, LATER_MS)),
            Carried {
                handle: PEER_HANDLE,
                public: Some(SECOND_PUBLIC),
                attached: false,
                addr: Some(&second_addr()),
                status: Status::Online,
                last_seen: LATER_MS
            }
        );
    }

    #[test]
    fn a_presence_older_than_the_announcement_max_age_is_dropped_and_one_exactly_that_old_accepted_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        let too_old = presence(PEER_CARD, PEER_HANDLE, OLDEST_ACCEPTED_SEQ - 1);
        assert_eq!(
            table.admit_presence(&too_old, NOW_MS).dropped_by(),
            PayloadDropRule::OlderThanMaxAge
        );
        assert_eq!(snapshot(&table, NOW_MS), vec![]);
        let oldest_accepted = presence(PEER_CARD, PEER_HANDLE, OLDEST_ACCEPTED_SEQ);
        assert_ne!(
            table.admit_presence(&oldest_accepted, NOW_MS).admitted(),
            vec![]
        );
        assert_eq!(only_peer(&table, NOW_MS).card, PEER_CARD);
    }

    const HOUR_MS: u64 = 3_600_000;
    const JOINED_FIRST: u64 = NOW_MS - 2 * HOUR_MS;
    const JOINED_LATER: u64 = NOW_MS - HOUR_MS;
    /// The seq of a session whose clock runs an hour ahead of this node's.
    const SEQ_AN_HOUR_AHEAD: u64 = NOW_MS + HOUR_MS;

    /// A Presence of a session of the peer's card that joined then, none for one of a version that does not tell, at an address of its own.
    fn session_presence(joined_ms: Option<u64>, seq: u64) -> Presence {
        Presence {
            public: public_of_session(joined_ms),
            addr: addr_of_session(joined_ms),
            ..presence(PEER_CARD, PEER_HANDLE, seq)
        }
    }

    fn public_of_session(joined_ms: Option<u64>) -> Vec<u8> {
        joined_ms.map_or_else(
            || FIRST_PUBLIC.to_vec(),
            |joined_ms| PublicMapping::of(FIRST_PUBLIC).json_of_a_session(joined_ms),
        )
    }

    fn addr_of_session(joined_ms: Option<u64>) -> Addr {
        Addr::from_endpoint_report(
            [format!(
                "https://relay-{}.example",
                joined_ms.map_or_else(|| "untold".to_owned(), |joined_ms| joined_ms.to_string())
            )],
            [],
        )
    }

    fn introduce_of_session(joined_ms: Option<u64>) -> Introduce {
        Introduce {
            public: public_of_session(joined_ms),
            addr: addr_of_session(joined_ms),
            ..introduce(Some(PEER_HANDLE))
        }
    }

    /// Whether the one entry is the session's, by its address, with its status.
    fn held_session(table: &PeerTable) -> (Option<Addr>, Status) {
        let peer = only_peer(table, NOW_MS);
        (peer.addr, peer.status)
    }

    #[test]
    fn doubled_key_decision_11_of_two_living_sessions_the_later_joined_is_held_whatever_their_seqs()
    {
        for older in [None, Some(JOINED_FIRST)] {
            let mut table = PeerTable::new(OWN_CARD);
            accept_presence(
                &mut table,
                &session_presence(older, SEQ_AN_HOUR_AHEAD),
                NOW_MS,
            );

            accept_presence(
                &mut table,
                &session_presence(Some(JOINED_LATER), NOW_MS),
                NOW_MS,
            );
            let after_a_later_word_of_the_older = table
                .admit_presence(&session_presence(older, SEQ_AN_HOUR_AHEAD + 1), NOW_MS)
                .dropped_by();

            assert_eq!(
                after_a_later_word_of_the_older,
                PayloadDropRule::NotNewerThanHeld,
                "{older:?}"
            );
            assert_eq!(
                held_session(&table),
                (Some(addr_of_session(Some(JOINED_LATER))), Status::Online),
                "{older:?}"
            );
        }
    }

    #[test]
    fn doubled_key_decision_11_an_earlier_joined_session_takes_the_place_of_one_unreachable_and_of_one_gone_by_a_word_after_its_departure()
     {
        for earlier in [None, Some(JOINED_FIRST)] {
            for lost in [
                Status::Unreachable { since_ms: NOW_MS },
                Status::Gone { since_ms: NOW_MS },
            ] {
                let mut table = PeerTable::new(OWN_CARD);
                accept_presence(
                    &mut table,
                    &session_presence(Some(JOINED_LATER), SEQ_AN_HOUR_AHEAD),
                    NOW_MS,
                );
                if matches!(lost, Status::Unreachable { .. }) {
                    let _announced = table.direct_contact_failed(
                        PEER_CARD,
                        NOW_MS,
                        FailedContactKind::Send,
                        table.words_taken(),
                    );
                } else {
                    table
                        .admit_departure(&departure(PEER_CARD, SEQ_AN_HOUR_AHEAD + 1), NOW_MS)
                        .admitted();
                }
                assert_eq!(only_peer(&table, NOW_MS).status, lost);
                let from_now_on = if matches!(lost, Status::Unreachable { .. }) {
                    NOW_MS
                } else {
                    let replayed = session_presence(earlier, SEQ_AN_HOUR_AHEAD + 1);
                    assert_eq!(
                        table.admit_presence(&replayed, NOW_MS).dropped_by(),
                        PayloadDropRule::NotNewerThanHeld
                    );
                    SEQ_AN_HOUR_AHEAD + 2
                };

                accept_presence(&mut table, &session_presence(earlier, from_now_on), NOW_MS);
                accept_presence(
                    &mut table,
                    &session_presence(earlier, from_now_on + 1),
                    NOW_MS,
                );

                assert_eq!(
                    held_session(&table),
                    (Some(addr_of_session(earlier)), Status::Online),
                    "{earlier:?} after {lost:?}"
                );
            }
        }
    }

    /// A table that holds a session whose clock runs an hour ahead as departed.
    fn table_after_the_departure_of_a_session_an_hour_ahead(joined_ms: u64) -> PeerTable {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &session_presence(Some(joined_ms), SEQ_AN_HOUR_AHEAD),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, SEQ_AN_HOUR_AHEAD + 1), NOW_MS)
            .admitted();
        table
    }

    #[test]
    fn doubled_key_decision_11_a_late_word_of_a_departed_session_neither_lists_it_nor_displaces_its_successor()
     {
        let mut table = table_after_the_departure_of_a_session_an_hour_ahead(JOINED_LATER);
        let late_word = session_presence(Some(JOINED_LATER), SEQ_AN_HOUR_AHEAD);

        assert_eq!(
            table.admit_presence(&late_word, NOW_MS).dropped_by(),
            PayloadDropRule::NotNewerThanHeld
        );
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_FIRST), SEQ_AN_HOUR_AHEAD + 2),
            NOW_MS,
        );
        assert_eq!(
            table.admit_presence(&late_word, NOW_MS).dropped_by(),
            PayloadDropRule::NotNewerThanDeparture
        );

        assert_eq!(
            held_session(&table),
            (Some(addr_of_session(Some(JOINED_FIRST))), Status::Online)
        );
    }

    #[test]
    fn doubled_key_decision_11_no_word_from_before_either_of_two_departures_lists_the_card_again() {
        let word_of_the_later = session_presence(Some(JOINED_LATER), NOW_MS - 4);
        let word_of_the_earlier = session_presence(Some(JOINED_FIRST), NOW_MS - 2);
        let mut table = PeerTable::new(OWN_CARD);

        accept_presence(&mut table, &word_of_the_later, NOW_MS);
        table
            .admit_departure(&departure(PEER_CARD, NOW_MS - 3), NOW_MS)
            .admitted();
        accept_presence(&mut table, &word_of_the_earlier, NOW_MS);
        table
            .admit_departure(&departure(PEER_CARD, NOW_MS - 1), NOW_MS)
            .admitted();

        for (played_again, rule) in [
            (&word_of_the_later, PayloadDropRule::NotNewerThanDeparture),
            (&word_of_the_earlier, PayloadDropRule::NotNewerThanHeld),
        ] {
            assert_eq!(
                table.admit_presence(played_again, NOW_MS).dropped_by(),
                rule
            );
        }
        assert!(only_peer(&table, NOW_MS).is_gone());
    }

    #[test]
    fn doubled_key_decision_11_once_both_sessions_departed_no_word_of_the_later_lists_the_card_whichever_the_entry_held()
     {
        let word_of_the_later = session_presence(Some(JOINED_LATER), NOW_MS - 5);
        let introduces_itself = |table: &mut PeerTable| {
            let _effects = table.receive_introduce(
                PEER_CARD,
                &introduce_of_session(Some(JOINED_FIRST)),
                NOW_MS,
            );
        };
        let shows_itself_once_the_later_is_unreachable = |table: &mut PeerTable| {
            let _effects = table.direct_contact_failed(
                PEER_CARD,
                NOW_MS,
                FailedContactKind::Send,
                table.words_taken(),
            );
            accept_presence(
                table,
                &session_presence(Some(JOINED_FIRST), NOW_MS - 4),
                NOW_MS,
            );
        };
        let ways_to_the_earlier: [&dyn Fn(&mut PeerTable); 2] = [
            &introduces_itself,
            &shows_itself_once_the_later_is_unreachable,
        ];

        for the_entry_passes_to_the_earlier in ways_to_the_earlier {
            let mut table = PeerTable::new(OWN_CARD);
            accept_presence(&mut table, &word_of_the_later, NOW_MS);
            the_entry_passes_to_the_earlier(&mut table);
            for departed in [NOW_MS - 3, NOW_MS - 2] {
                table
                    .admit_departure(&departure(PEER_CARD, departed), NOW_MS)
                    .admitted();
                assert_eq!(
                    table
                        .admit_presence(&word_of_the_later, NOW_MS)
                        .dropped_by(),
                    PayloadDropRule::NotNewerThanDeparture
                );
            }

            let later_than_any_met = session_presence(Some(JOINED_LATER + 1), NOW_MS - 5);
            accept_presence(&mut table, &later_than_any_met, NOW_MS);
        }
    }

    /// What a session of the peer's card says, or a contact with the card that fails.
    #[derive(Debug, Clone, Copy)]
    enum Heard {
        Presence(u64),
        Introduce(u64),
        Message,
        Departure,
        FailedContact,
    }

    const EVERY_HEARD: [Heard; 7] = [
        Heard::Presence(JOINED_FIRST),
        Heard::Presence(JOINED_LATER),
        Heard::Introduce(JOINED_FIRST),
        Heard::Introduce(JOINED_LATER),
        Heard::Message,
        Heard::Departure,
        Heard::FailedContact,
    ];
    const LONGEST_ORDER: usize = 5;

    /// Has the table take each in turn, each said under a seq above the last, and returns the Presences among them.
    fn presences_of_the_order(table: &mut PeerTable, order: &[Heard]) -> Vec<Presence> {
        let mut presences = Vec::new();
        for (heard, seq) in order.iter().zip(NOW_MS - 100..) {
            match heard {
                Heard::Presence(joined_ms) => {
                    let presence = session_presence(Some(*joined_ms), seq);
                    let _judged = table.admit_presence(&presence, NOW_MS);
                    presences.push(presence);
                }
                Heard::Introduce(joined_ms) => {
                    let _effects = table.receive_introduce(
                        PEER_CARD,
                        &introduce_of_session(Some(*joined_ms)),
                        NOW_MS,
                    );
                }
                Heard::Message => {
                    let message = Message {
                        sent_at: seq,
                        ..message_from(PEER_HANDLE, true)
                    };
                    let _effects = table.receive_message(PEER_CARD, &message, NOW_MS);
                }
                Heard::Departure => {
                    let _judged = table.admit_departure(&departure(PEER_CARD, seq), NOW_MS);
                }
                Heard::FailedContact => {
                    let _effects = table.direct_contact_failed(
                        PEER_CARD,
                        NOW_MS,
                        FailedContactKind::Send,
                        table.words_taken(),
                    );
                }
            }
        }
        presences
    }

    #[test]
    fn doubled_key_decision_11_after_no_order_of_up_to_five_events_that_ends_gone_does_an_old_presence_list_the_card()
     {
        let mut orders: Vec<Vec<Heard>> = vec![Vec::new()];
        let mut ended_gone = 0;
        for _event in 0..LONGEST_ORDER {
            orders = orders
                .iter()
                .flat_map(|order| {
                    EVERY_HEARD.map(|next| {
                        let mut longer = order.clone();
                        longer.push(next);
                        longer
                    })
                })
                .collect();
            for order in &orders {
                let mut table = PeerTable::new(OWN_CARD);
                let presences = presences_of_the_order(&mut table, order);
                if !table.peers(NOW_MS).any(Peer::is_gone) {
                    continue;
                }
                ended_gone += 1;
                for played_again in &presences {
                    let _judged = table.admit_presence(played_again, NOW_MS);
                    assert!(only_peer(&table, NOW_MS).is_gone(), "{order:?}");
                }
            }
        }

        assert!(ended_gone > 0);
    }

    #[test]
    fn doubled_key_decision_11_a_departure_of_a_higher_seq_outlasts_the_departure_of_a_later_session()
     {
        let word_of_the_earlier = session_presence(Some(JOINED_FIRST), NOW_MS - 3);
        let mut table = PeerTable::new(OWN_CARD);

        accept_presence(&mut table, &word_of_the_earlier, NOW_MS);
        table
            .admit_departure(&departure(PEER_CARD, NOW_MS - 2), NOW_MS)
            .admitted();
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_LATER), NOW_MS - 6),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, NOW_MS - 5), NOW_MS)
            .admitted();

        assert_eq!(
            table
                .admit_presence(&word_of_the_earlier, NOW_MS)
                .dropped_by(),
            PayloadDropRule::NotNewerThanDeparture
        );
    }

    #[test]
    fn doubled_key_decision_11_the_departure_of_a_later_session_stands_before_the_word_of_an_earlier_one_when_a_third_is_unreachable()
     {
        let mut table = PeerTable::new(OWN_CARD);

        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_LATER), NOW_MS - 4),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, NOW_MS - 1), NOW_MS)
            .admitted();
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_LATER + 1), NOW_MS),
            NOW_MS,
        );
        let _effects = table.direct_contact_failed(
            PEER_CARD,
            NOW_MS,
            FailedContactKind::Send,
            table.words_taken(),
        );

        assert_eq!(
            table
                .admit_presence(&session_presence(Some(JOINED_FIRST), NOW_MS - 2), NOW_MS)
                .dropped_by(),
            PayloadDropRule::NotNewerThanDeparture
        );
    }

    #[test]
    fn doubled_key_decision_11_a_card_known_by_a_message_alone_is_not_listed_again_by_a_presence_from_before_its_departure()
     {
        for joined in [None, Some(JOINED_FIRST), Some(JOINED_LATER)] {
            let mut table = PeerTable::new(OWN_CARD);
            let _effects =
                table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), NOW_MS);
            table
                .admit_departure(&departure(PEER_CARD, NOW_MS + 1), NOW_MS)
                .admitted();

            assert_eq!(
                table
                    .admit_presence(&session_presence(joined, NOW_MS), NOW_MS)
                    .dropped_by(),
                PayloadDropRule::NotNewerThanHeld,
                "{joined:?}"
            );
            accept_presence(&mut table, &session_presence(joined, NOW_MS + 2), NOW_MS);
        }
    }

    #[test]
    fn doubled_key_decision_11_the_departure_of_an_earlier_session_blocks_no_message_and_no_departure_of_its_successor()
     {
        let mut table = table_after_the_departure_of_a_session_an_hour_ahead(JOINED_FIRST);
        let successor = Presence {
            attached: false,
            ..session_presence(Some(JOINED_LATER), NOW_MS)
        };
        accept_presence(&mut table, &successor, NOW_MS);

        let _effects = table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), NOW_MS);
        assert!(only_peer(&table, NOW_MS).attached);
        table
            .admit_departure(&departure(PEER_CARD, NOW_MS + 1), NOW_MS)
            .admitted();

        assert_eq!(
            only_peer(&table, NOW_MS).status,
            Status::Gone { since_ms: NOW_MS }
        );
    }

    #[test]
    fn doubled_key_decision_11_a_session_that_introduces_itself_is_held_and_its_next_presence_taken_under_a_dead_ones_seq()
     {
        for successor in [None, Some(JOINED_FIRST)] {
            let mut table = PeerTable::new(OWN_CARD);
            accept_presence(
                &mut table,
                &session_presence(Some(JOINED_LATER), SEQ_AN_HOUR_AHEAD),
                NOW_MS,
            );

            let _effects =
                table.receive_introduce(PEER_CARD, &introduce_of_session(successor), NOW_MS);
            accept_presence(&mut table, &session_presence(successor, NOW_MS), NOW_MS);

            assert_eq!(
                held_session(&table),
                (Some(addr_of_session(successor)), Status::Online),
                "{successor:?}"
            );
        }
    }

    /// A span the table is handed in these tests, which is not the node's.
    const A_SPAN_HANDED_TO_THE_TABLE: Duration = Duration::from_millis(7000);

    /// Something that happens to the peer's card at a third member.
    #[derive(Debug, Clone, Copy)]
    enum Happens {
        PresenceOf(Option<u64>),
        Departure,
    }

    #[test]
    fn doubled_key_decision_11_a_later_session_is_held_beside_one_that_told_no_join_and_beside_one_that_has_departed()
     {
        use Happens::{Departure, PresenceOf};
        const FIRST: Happens = PresenceOf(Some(JOINED_FIRST));
        const LATER: Happens = PresenceOf(Some(JOINED_LATER));
        const UNTOLD: Happens = PresenceOf(None);
        for (happened, is_held) in [
            (vec![UNTOLD, UNTOLD], false),
            (vec![UNTOLD, FIRST], true),
            (vec![FIRST, Departure, LATER], true),
        ] {
            let mut table = PeerTable::new(OWN_CARD);
            for (event, seq) in happened.iter().zip(NOW_MS..) {
                match event {
                    PresenceOf(joined_ms) => {
                        drop(table.admit_presence(&session_presence(*joined_ms, seq), NOW_MS));
                    }
                    Departure => drop(table.admit_departure(&departure(PEER_CARD, seq), NOW_MS)),
                }
            }

            assert_eq!(
                table.holds_a_later_session(PEER_CARD, A_SPAN_HANDED_TO_THE_TABLE, NOW_MS),
                is_held,
                "{happened:?}"
            );
        }
    }

    #[test]
    fn doubled_key_decision_11_the_time_an_earlier_session_may_refuse_for_starts_again_at_its_answer_though_the_later_one_spoke_since()
     {
        let span_ms = u64::try_from(A_SPAN_HANDED_TO_THE_TABLE.as_millis()).unwrap();
        let answered_ms = NOW_MS + span_ms - 1;
        let mut table = PeerTable::new(OWN_CARD);
        let earlier = session_presence(Some(JOINED_FIRST), NOW_MS);
        accept_presence(&mut table, &earlier, NOW_MS);
        let left = table.words_taken();
        let later = session_presence(Some(JOINED_LATER), NOW_MS);
        accept_presence(&mut table, &later, NOW_MS);
        let answer_of_the_earlier = IntroduceAck {
            public: public_of_session(Some(JOINED_FIRST)),
            ..introduce_ack(Some(PEER_HANDLE))
        };

        drop(table.receive_introduce_ack(PEER_CARD, &answer_of_the_earlier, left, answered_ms));

        let over_at = answered_ms + span_ms;
        assert_eq!(
            [over_at - 1, over_at].map(|now_ms| table.holds_a_later_session(
                PEER_CARD,
                A_SPAN_HANDED_TO_THE_TABLE,
                now_ms
            )),
            [true, false]
        );
    }

    #[test]
    fn doubled_key_decision_11_an_ack_of_the_older_session_changes_nothing_once_the_newer_one_announced_itself()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_FIRST), SEQ_AN_HOUR_AHEAD),
            NOW_MS,
        );
        let left = table.words_taken();
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_LATER), NOW_MS),
            NOW_MS,
        );
        let ack = IntroduceAck {
            public: public_of_session(Some(JOINED_FIRST)),
            addr: addr_of_session(Some(JOINED_FIRST)),
            ..introduce_ack(Some(PEER_HANDLE))
        };

        let _effects = table.receive_introduce_ack(PEER_CARD, &ack, left, NOW_MS);

        assert_eq!(
            held_session(&table),
            (Some(addr_of_session(Some(JOINED_LATER))), Status::Online)
        );
    }

    #[test]
    fn spec_3_10_a_peer_status_is_reported_as_online_unreachable_or_gone() {
        assert_eq!(Status::Online.wire_word(), "online");
        assert_eq!(
            Status::Unreachable { since_ms: 0 }.wire_word(),
            "unreachable"
        );
        assert_eq!(Status::Gone { since_ms: NOW_MS }.wire_word(), "gone");
    }

    #[test]
    fn a_presence_for_the_own_card_is_ignored_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        let own = presence(OWN_CARD, PEER_HANDLE, FIRST_SEQ);
        assert_eq!(
            table.admit_presence(&own, NOW_MS).dropped_by(),
            PayloadDropRule::FromOwnCard
        );
        assert_eq!(snapshot(&table, NOW_MS), vec![]);
    }

    #[test]
    fn after_a_departure_a_replay_of_any_earlier_presence_leaves_the_peer_gone_test_20() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), LATER_MS)
            .admitted();
        let departed = snapshot(&table, LATER_MS);
        assert_eq!(
            departed.iter().map(|peer| peer.status).collect::<Vec<_>>(),
            vec![Status::Gone { since_ms: LATER_MS }]
        );
        for replayed_seq in [FIRST_SEQ, SECOND_SEQ, DEPARTURE_SEQ] {
            let replay = presence(PEER_CARD, PEER_HANDLE, replayed_seq);
            assert_eq!(
                table.admit_presence(&replay, LATER_MS).dropped_by(),
                PayloadDropRule::NotNewerThanHeld
            );
            assert_eq!(snapshot(&table, LATER_MS), departed);
        }
    }

    #[test]
    fn an_accepted_departure_asks_to_drop_the_held_connection_and_a_stale_one_asks_nothing_test_4()
    {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        assert_eq!(
            table
                .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
                .admitted(),
            vec![Effect::DropHeldConnection(PEER_CARD)]
        );
        assert_eq!(
            table
                .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
                .dropped_by(),
            PayloadDropRule::NotNewerThanHeld
        );
        assert_eq!(
            table
                .admit_departure(&departure(SECOND_MEMBER_CARD, FIRST_SEQ), NOW_MS)
                .admitted(),
            vec![Effect::DropHeldConnection(SECOND_MEMBER_CARD)]
        );
    }

    #[test]
    fn a_departure_of_an_unknown_card_blocks_presences_up_to_its_seq_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        assert_eq!(snapshot(&table, NOW_MS), vec![]);
        for blocked_seq in [SECOND_SEQ, DEPARTURE_SEQ] {
            let blocked = presence(PEER_CARD, PEER_HANDLE, blocked_seq);
            assert_eq!(
                table.admit_presence(&blocked, NOW_MS).dropped_by(),
                PayloadDropRule::NotNewerThanDeparture
            );
            assert_eq!(snapshot(&table, NOW_MS), vec![]);
        }
        let newer = presence(PEER_CARD, PEER_HANDLE, DEPARTURE_SEQ + 1);
        assert_ne!(table.admit_presence(&newer, NOW_MS).admitted(), vec![]);
        assert_eq!(only_peer(&table, NOW_MS).status, Status::Online);
    }

    #[test]
    fn a_tombstone_is_kept_for_the_announcement_max_age_by_the_receivers_clock_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        table
            .admit_departure(
                &departure(PEER_CARD, DEPARTURE_SEQ_FROM_A_CLOCK_AHEAD),
                NOW_MS,
            )
            .admitted();
        let below_tombstone = presence(PEER_CARD, PEER_HANDLE, PRESENCE_SEQ_FROM_A_CLOCK_AHEAD);
        assert_eq!(
            table
                .admit_presence(&below_tombstone, TOMBSTONE_LAST_KEPT_MS)
                .dropped_by(),
            PayloadDropRule::NotNewerThanDeparture
        );
        assert_ne!(
            table
                .admit_presence(&below_tombstone, TOMBSTONE_FORGOTTEN_MS)
                .admitted(),
            vec![]
        );
    }

    #[test]
    fn a_gone_entry_is_kept_for_the_gone_entry_retention_then_removed_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        assert_eq!(
            only_peer(&table, GONE_LAST_KEPT_MS).status,
            Status::Gone { since_ms: NOW_MS }
        );
        assert_eq!(snapshot(&table, GONE_REMOVED_MS), vec![]);
    }

    fn announced(text: &str) -> AnnouncedHandle {
        text.parse().unwrap()
    }

    fn handles_at(table: &PeerTable, now_ms: u64) -> Vec<(WirePublicKey, String)> {
        table
            .peers(now_ms)
            .map(|peer| (peer.card, peer.effective_handle.as_str().to_owned()))
            .collect()
    }

    #[test]
    fn the_second_member_with_a_taken_handle_is_h_2_at_every_node_and_keeps_it_after_the_first_restarts_test_7()
     {
        let first_member = presence(FIRST_MEMBER_CARD, REQUESTED_HANDLE, FIRST_SEQ);
        let second_member = presence(
            SECOND_MEMBER_CARD,
            SECOND_MEMBER_EFFECTIVE_HANDLE,
            SECOND_SEQ,
        );
        let first_member_restarted = presence(FIRST_MEMBER_CARD, REQUESTED_HANDLE, RESTART_SEQ);
        let expected = vec![
            (FIRST_MEMBER_CARD, REQUESTED_HANDLE.to_owned()),
            (
                SECOND_MEMBER_CARD,
                SECOND_MEMBER_EFFECTIVE_HANDLE.to_owned(),
            ),
        ];

        let mut at_second = PeerTable::new(SECOND_MEMBER_CARD);
        accept_presence(&mut at_second, &first_member, NOW_MS);
        let own = at_second
            .assign_own_handle(&announced(REQUESTED_HANDLE), NOW_MS)
            .value;
        assert_eq!(own.as_str(), SECOND_MEMBER_EFFECTIVE_HANDLE);
        accept_presence(&mut at_second, &first_member_restarted, LATER_MS);
        assert_eq!(
            at_second
                .assign_own_handle(&announced(REQUESTED_HANDLE), LATER_MS)
                .value
                .as_str(),
            SECOND_MEMBER_EFFECTIVE_HANDLE
        );
        assert_eq!(handles_at(&at_second, LATER_MS), expected[..1]);

        let mut at_first = PeerTable::new(FIRST_MEMBER_CARD);
        let own = at_first
            .assign_own_handle(&announced(REQUESTED_HANDLE), NOW_MS)
            .value;
        assert_eq!(own.as_str(), REQUESTED_HANDLE);
        accept_presence(&mut at_first, &second_member, NOW_MS);
        assert_eq!(handles_at(&at_first, NOW_MS), expected[1..]);

        let mut at_third = PeerTable::new(THIRD_NODE_CARD);
        accept_presence(&mut at_third, &first_member, NOW_MS);
        accept_presence(&mut at_third, &second_member, NOW_MS);
        accept_presence(&mut at_third, &first_member_restarted, LATER_MS);
        assert_eq!(handles_at(&at_third, LATER_MS), expected);
    }

    #[test]
    fn a_newcomer_announcing_the_own_handle_yields_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        assert_eq!(
            table
                .assign_own_handle(&announced(REQUESTED_HANDLE), NOW_MS)
                .value
                .as_str(),
            REQUESTED_HANDLE
        );
        accept_presence(
            &mut table,
            &presence(PEER_CARD, REQUESTED_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        assert_eq!(
            handles_at(&table, NOW_MS),
            vec![(PEER_CARD, SECOND_MEMBER_EFFECTIVE_HANDLE.to_owned())]
        );
    }

    #[test]
    fn a_gone_entry_keeps_its_handle_until_removed_and_a_newcomer_yields_to_it_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(FIRST_MEMBER_CARD, REQUESTED_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(FIRST_MEMBER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        let newcomer_while_gone = presence(SECOND_MEMBER_CARD, REQUESTED_HANDLE, GONE_LAST_KEPT_MS);
        accept_presence(&mut table, &newcomer_while_gone, GONE_LAST_KEPT_MS);
        assert_eq!(
            handles_at(&table, GONE_LAST_KEPT_MS),
            vec![
                (FIRST_MEMBER_CARD, REQUESTED_HANDLE.to_owned()),
                (
                    SECOND_MEMBER_CARD,
                    SECOND_MEMBER_EFFECTIVE_HANDLE.to_owned()
                ),
            ]
        );
        let newcomer_after_removal = presence(PEER_CARD, REQUESTED_HANDLE, GONE_REMOVED_MS);
        accept_presence(&mut table, &newcomer_after_removal, GONE_REMOVED_MS);
        assert_eq!(
            handles_at(&table, GONE_REMOVED_MS),
            vec![
                (PEER_CARD, REQUESTED_HANDLE.to_owned()),
                (
                    SECOND_MEMBER_CARD,
                    SECOND_MEMBER_EFFECTIVE_HANDLE.to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_presence_introduce_ack_or_message_whose_announced_handle_does_not_match_is_dropped_spec_3_1()
     {
        let mut table = PeerTable::new(OWN_CARD);
        let presence = presence(PEER_CARD, NOT_AN_ANNOUNCED_HANDLE, FIRST_SEQ);
        assert_eq!(
            table.admit_presence(&presence, NOW_MS).dropped_by(),
            PayloadDropRule::HandleOutsideGrammar
        );
        let introduce = introduce(Some(NOT_AN_ANNOUNCED_HANDLE));
        assert_eq!(
            table.receive_introduce(PEER_CARD, &introduce, NOW_MS).value,
            vec![]
        );
        let ack = introduce_ack(Some(NOT_AN_ANNOUNCED_HANDLE));
        assert_eq!(
            table
                .receive_introduce_ack(PEER_CARD, &ack, WordsTaken::NONE, NOW_MS)
                .value,
            vec![]
        );
        let message = message_from(NOT_AN_ANNOUNCED_HANDLE, true);
        assert_eq!(
            table.receive_message(PEER_CARD, &message, NOW_MS).value,
            vec![]
        );
        assert_eq!(snapshot(&table, NOW_MS), vec![]);
    }

    #[test]
    fn a_message_from_a_known_card_updates_attached_and_last_seen_and_sets_it_online_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        let message = Message {
            sent_at: SENT_AFTER_DEPARTURE,
            ..message_from(SECOND_HANDLE, false)
        };
        assert_eq!(
            table.receive_message(PEER_CARD, &message, LATER_MS).value,
            vec![]
        );
        assert_eq!(
            carried(&only_peer(&table, LATER_MS)),
            Carried {
                handle: PEER_HANDLE,
                public: Some(FIRST_PUBLIC),
                attached: false,
                addr: Some(&first_addr()),
                status: Status::Online,
                last_seen: LATER_MS
            }
        );
    }

    #[test]
    fn a_message_sent_at_or_before_a_held_departure_changes_no_entry_and_one_sent_after_sets_it_online_test_4()
     {
        let mut table = table_with_peer_gone_since_now();
        let departed = snapshot(&table, LATER_MS);
        let sent_at_departure = Message {
            sent_at: DEPARTURE_SEQ,
            ..message_from(PEER_HANDLE, false)
        };
        assert_eq!(
            table
                .receive_message(PEER_CARD, &sent_at_departure, LATER_MS)
                .value,
            vec![]
        );
        assert_eq!(snapshot(&table, LATER_MS), departed);
        let sent_after = Message {
            sent_at: SENT_AFTER_DEPARTURE,
            ..message_from(PEER_HANDLE, false)
        };
        assert_eq!(
            table
                .receive_message(PEER_CARD, &sent_after, LATER_MS)
                .value,
            vec![]
        );
        assert_eq!(only_peer(&table, LATER_MS).status, Status::Online);
    }

    #[test]
    fn a_message_sent_before_the_departure_of_an_unseen_card_lists_it_gone_under_its_handle_test_4()
    {
        let mut table = PeerTable::new(OWN_CARD);
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        let sent_before = message_from(PEER_HANDLE, true);
        assert_eq!(
            table
                .receive_message(PEER_CARD, &sent_before, LATER_MS)
                .value,
            vec![]
        );
        assert_eq!(
            listed(&table, LATER_MS),
            vec![(
                PEER_CARD,
                Carried {
                    handle: PEER_HANDLE,
                    public: None,
                    attached: false,
                    addr: None,
                    status: Status::Gone { since_ms: LATER_MS },
                    last_seen: LATER_MS
                }
            )]
        );
    }

    fn publics_no_card_sends() -> Vec<Vec<u8>> {
        vec![
            public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES + 1),
            br#"["a","sequence"]"#.to_vec(),
            br#""a string""#.to_vec(),
            b"not json".to_vec(),
            Vec::new(),
        ]
    }

    #[test]
    fn an_introduce_or_ack_whose_public_is_over_the_cap_or_no_mapping_changes_nothing_spec_3_5() {
        for public in publics_no_card_sends() {
            let mut table = PeerTable::new(OWN_CARD);
            let introduced = table
                .receive_introduce(
                    FIRST_MEMBER_CARD,
                    &Introduce {
                        public: public.clone(),
                        ..introduce(Some(PEER_HANDLE))
                    },
                    NOW_MS,
                )
                .value;
            let acknowledged = table
                .receive_introduce_ack(
                    SECOND_MEMBER_CARD,
                    &IntroduceAck {
                        public: public.clone(),
                        ..introduce_ack(Some(SECOND_HANDLE))
                    },
                    WordsTaken::NONE,
                    NOW_MS,
                )
                .value;

            assert_eq!(introduced, vec![], "{} bytes", public.len());
            assert_eq!(acknowledged, vec![], "{} bytes", public.len());
            assert_eq!(snapshot(&table, NOW_MS), vec![], "{} bytes", public.len());
        }
    }

    #[test]
    fn an_introduce_or_ack_whose_public_mapping_is_exactly_at_the_cap_is_taken_spec_3_5() {
        let at_cap = public_mapping_of_bytes(SPEC_PUBLIC_CAP_BYTES);
        let mut table = PeerTable::new(OWN_CARD);

        let introduced = table
            .receive_introduce(
                FIRST_MEMBER_CARD,
                &Introduce {
                    public: at_cap.clone(),
                    ..introduce(Some(PEER_HANDLE))
                },
                NOW_MS,
            )
            .value;
        let acknowledged = table
            .receive_introduce_ack(
                SECOND_MEMBER_CARD,
                &IntroduceAck {
                    public: at_cap.clone(),
                    ..introduce_ack(Some(SECOND_HANDLE))
                },
                WordsTaken::NONE,
                NOW_MS,
            )
            .value;

        assert_eq!(introduced, introduction_effects(FIRST_MEMBER_CARD));
        assert_eq!(acknowledged, introduction_effects(SECOND_MEMBER_CARD));
        let publics: Vec<Option<Vec<u8>>> = snapshot(&table, NOW_MS)
            .into_iter()
            .map(|peer| peer.public)
            .collect();
        assert_eq!(publics, vec![Some(at_cap.clone()), Some(at_cap)]);
    }

    #[test]
    fn an_introduce_or_ack_with_a_handle_from_an_unknown_card_inserts_it_like_an_accepted_presence_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        assert_eq!(
            table
                .receive_introduce(FIRST_MEMBER_CARD, &introduce(Some(PEER_HANDLE)), NOW_MS)
                .value,
            introduction_effects(FIRST_MEMBER_CARD)
        );
        assert_eq!(
            table
                .receive_introduce_ack(
                    SECOND_MEMBER_CARD,
                    &introduce_ack(Some(SECOND_HANDLE)),
                    WordsTaken::NONE,
                    NOW_MS
                )
                .value,
            introduction_effects(SECOND_MEMBER_CARD)
        );
        let introduced_addr = second_addr();
        let expected = |handle| Carried {
            handle,
            public: Some(SECOND_PUBLIC),
            attached: true,
            addr: Some(&introduced_addr),
            status: Status::Online,
            last_seen: NOW_MS,
        };
        assert_eq!(
            listed(&table, NOW_MS),
            vec![
                (FIRST_MEMBER_CARD, expected(PEER_HANDLE)),
                (SECOND_MEMBER_CARD, expected(SECOND_HANDLE))
            ]
        );
    }

    #[test]
    fn an_introduce_or_ack_without_a_handle_refreshes_the_lookup_and_never_enters_the_table_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        let lookup_only = |card| {
            vec![
                Effect::ReplaceLookupEntry {
                    card,
                    addr: second_addr(),
                },
                Effect::DropHeldConnection(card),
            ]
        };
        assert_eq!(
            table
                .receive_introduce(THIRD_NODE_CARD, &introduce(None), NOW_MS)
                .value,
            lookup_only(THIRD_NODE_CARD)
        );
        assert_eq!(
            table
                .receive_introduce_ack(PEER_CARD, &introduce_ack(None), WordsTaken::NONE, NOW_MS)
                .value,
            lookup_only(PEER_CARD)
        );
        assert_eq!(snapshot(&table, NOW_MS), vec![]);
    }

    #[test]
    fn an_introduce_from_a_known_card_updates_it_without_the_seq_check_and_keeps_the_handle_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        assert_eq!(
            table
                .receive_introduce(
                    PEER_CARD,
                    &introduce(Some(SECOND_HANDLE)),
                    TOMBSTONE_FORGOTTEN_MS
                )
                .value,
            unheard_card_introduce_effects(PEER_CARD)
        );
        assert_eq!(
            carried(&only_peer(&table, TOMBSTONE_FORGOTTEN_MS)),
            Carried {
                handle: PEER_HANDLE,
                public: Some(SECOND_PUBLIC),
                attached: true,
                addr: Some(&second_addr()),
                status: Status::Online,
                last_seen: TOMBSTONE_FORGOTTEN_MS
            }
        );
    }

    /// A Presence of the peer that shows the second card, told after the first one and unattached, at the first address.
    fn presence_of_the_second_card() -> Presence {
        Presence {
            public: SECOND_PUBLIC.to_vec(),
            attached: false,
            ..presence(PEER_CARD, PEER_HANDLE, SECOND_SEQ)
        }
    }

    /// An Introduce of the peer composed as it showed the first card, attached, at the first address.
    fn introduce_of_the_first_card() -> Introduce {
        Introduce {
            public: FIRST_PUBLIC.to_vec(),
            addr: first_addr(),
            ..introduce(Some(PEER_HANDLE))
        }
    }

    #[test]
    fn an_introduce_composed_before_a_presence_and_taken_after_it_puts_no_old_card_back_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        accept_presence(&mut table, &presence_of_the_second_card(), NOW_MS);

        let _effects = table.receive_introduce(PEER_CARD, &introduce_of_the_first_card(), LATER_MS);

        assert_eq!(
            carried(&only_peer(&table, LATER_MS)),
            Carried {
                handle: PEER_HANDLE,
                public: Some(SECOND_PUBLIC),
                attached: false,
                addr: Some(&first_addr()),
                status: Status::Online,
                last_seen: LATER_MS,
            }
        );
    }

    /// A table that holds the first card of the peer by a Presence.
    fn table_showing_the_first_card() -> PeerTable {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
    }

    #[test]
    fn an_introduce_that_differs_from_the_presence_held_calls_for_one_introduce_back_at_a_time_spec_3_8()
     {
        let differing = [
            Introduce {
                public: SECOND_PUBLIC.to_vec(),
                ..introduce_of_the_first_card()
            },
            Introduce {
                attached: false,
                ..introduce_of_the_first_card()
            },
            Introduce {
                addr: second_addr(),
                ..introduce_of_the_first_card()
            },
        ];
        let asks = |table: &mut PeerTable, introduce: &Introduce| {
            table
                .receive_introduce(PEER_CARD, introduce, NOW_MS)
                .value
                .contains(&Effect::SendIntroduce(PEER_CARD))
        };
        assert!(!asks(
            &mut table_showing_the_first_card(),
            &introduce_of_the_first_card()
        ));
        for introduce in &differing {
            let mut table = table_showing_the_first_card();

            assert_eq!(
                table.receive_introduce(PEER_CARD, introduce, NOW_MS).value,
                [
                    Effect::ReplaceLookupEntry {
                        card: PEER_CARD,
                        addr: introduce.addr.clone()
                    },
                    Effect::DropHeldConnection(PEER_CARD),
                    Effect::SendIntroduce(PEER_CARD),
                ],
                "{introduce:?}"
            );
            for still_differing in &differing {
                assert!(!asks(&mut table, still_differing), "{still_differing:?}");
            }

            let question_ends = |table: &mut PeerTable| {
                table
                    .direct_contact_failed(
                        PEER_CARD,
                        NOW_MS,
                        FailedContactKind::Introduce,
                        table.words_taken(),
                    )
                    .value
            };
            assert_eq!(
                question_ends(&mut table),
                [
                    Effect::BroadcastUnreachable(PEER_CARD),
                    Effect::SendIntroduce(PEER_CARD),
                ],
                "{introduce:?}"
            );
            assert_eq!(
                question_ends(&mut table),
                [Effect::BroadcastUnreachable(PEER_CARD)],
                "{introduce:?}"
            );
        }
    }

    /// Has a question to the peer that left with so many words taken end in a way of its own.
    type EndsAQuestion = fn(&mut PeerTable, WordsTaken);

    /// Every way a question to the peer ends, each leaving the first card held or a departed member.
    const ENDS_OF_A_QUESTION: [(&str, EndsAQuestion); 9] = [
        ("an answer", |table, left| {
            let answer = IntroduceAck::from(introduce_of_the_first_card());
            drop(table.receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS));
        }),
        ("an answer a Presence overtook", |table, left| {
            accept_presence(table, &presence(PEER_CARD, PEER_HANDLE, SECOND_SEQ), NOW_MS);
            let answer = IntroduceAck::from(introduce_of_the_first_card());
            drop(table.receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS));
        }),
        ("an answer without a handle", |table, left| {
            drop(table.receive_introduce_ack(PEER_CARD, &introduce_ack(None), left, NOW_MS));
        }),
        ("an answer that shows no card", |table, left| {
            let answer = IntroduceAck {
                public: b"not json".to_vec(),
                ..introduce_ack(Some(PEER_HANDLE))
            };
            drop(table.receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS));
        }),
        ("a failure", |table, left| {
            let introduce = FailedContactKind::Introduce;
            drop(table.direct_contact_failed(PEER_CARD, NOW_MS, introduce, left));
        }),
        ("a failure a Presence overtook", |table, left| {
            accept_presence(table, &presence(PEER_CARD, PEER_HANDLE, SECOND_SEQ), NOW_MS);
            let introduce = FailedContactKind::Introduce;
            drop(table.direct_contact_failed(PEER_CARD, NOW_MS, introduce, left));
        }),
        ("a failure left unjudged", |table, left| {
            drop(table.introduce_failed_unjudged(PEER_CARD, left, NOW_MS));
        }),
        ("an answer after a Departure", |table, left| {
            table
                .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
                .admitted();
            let answer = IntroduceAck::from(introduce_of_the_first_card());
            drop(table.receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS));
        }),
        ("a failure after a new session", |table, left| {
            accept_presence(
                table,
                &session_presence(Some(JOINED_LATER), SECOND_SEQ),
                NOW_MS,
            );
            let introduce = FailedContactKind::Introduce;
            drop(table.direct_contact_failed(PEER_CARD, NOW_MS, introduce, left));
        }),
    ];

    #[test]
    fn however_a_question_ends_the_next_differing_introduce_calls_for_another_at_once_spec_3_8() {
        for (end, ends) in ENDS_OF_A_QUESTION {
            let mut table = table_showing_the_first_card();
            let differing = introduce(Some(PEER_HANDLE));
            drop(table.receive_introduce(PEER_CARD, &differing, NOW_MS));
            let left = table.words_taken();
            ends(&mut table, left);
            let held = session_presence(Some(JOINED_LATER), RESTART_SEQ);
            accept_presence(&mut table, &held, NOW_MS);
            let differing = Introduce {
                attached: !held.attached,
                ..introduce_of_session(Some(JOINED_LATER))
            };

            let effects = table.receive_introduce(PEER_CARD, &differing, NOW_MS).value;

            assert!(effects.contains(&Effect::SendIntroduce(PEER_CARD)), "{end}");
        }
    }

    #[test]
    fn a_differing_introduce_that_comes_while_a_question_is_out_is_asked_about_once_that_one_ended_spec_3_8()
     {
        for (end, ends) in ENDS_OF_A_QUESTION {
            let mut table = table_showing_the_first_card();
            let differing = introduce(Some(PEER_HANDLE));
            drop(table.receive_introduce(PEER_CARD, &differing, NOW_MS));
            let left = table.words_taken();
            drop(table.receive_introduce(PEER_CARD, &differing, NOW_MS));
            let question = |table: &PeerTable| only_peer(table, NOW_MS).question;
            assert!(matches!(
                question(&table),
                Question::OutBeforeTheNext { .. }
            ));

            ends(&mut table, left);

            let has_departed = only_peer(&table, NOW_MS).is_gone();
            assert_eq!(
                matches!(question(&table), Question::Out { .. }),
                !has_departed,
                "{end}"
            );
            assert_eq!(question(&table) == Question::NoneOut, has_departed, "{end}");
        }
    }

    #[test]
    fn an_answer_puts_back_no_address_that_an_introduce_named_since_its_question_left_spec_3_8() {
        let mut table = table_showing_the_first_card();
        let left = table.words_taken();
        let moved = Introduce {
            addr: second_addr(),
            ..introduce_of_the_first_card()
        };
        drop(table.receive_introduce(PEER_CARD, &moved, NOW_MS));

        let answer = IntroduceAck::from(introduce_of_the_first_card());
        let effects = table
            .receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS)
            .value;

        assert_eq!(effects, []);
        let peer = only_peer(&table, NOW_MS);
        assert_eq!(peer.addr, Some(second_addr()));
        assert!(matches!(peer.question, Question::OutBeforeTheNext { .. }));
    }

    #[test]
    fn a_card_at_the_address_its_introduce_named_is_announced_to_only_once_it_moves_on_though_an_older_answer_named_another_spec_3_8()
     {
        let mut table = table_showing_the_first_card();
        let left = table.words_taken();
        drop(table.receive_introduce(PEER_CARD, &introduce(Some(PEER_HANDLE)), NOW_MS));
        let answer = IntroduceAck::from(introduce_of_the_first_card());
        drop(table.receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS));
        let moved_on = Addr::from_endpoint_report(
            [SECOND_RELAY.to_owned()],
            [SECOND_DIRECT_AT_ANOTHER_PORT.parse().unwrap()],
        );

        let announced_to =
            [(SECOND_SEQ, second_addr()), (RESTART_SEQ, moved_on)].map(|(seq, addr)| {
                let came = Presence {
                    addr,
                    ..presence(PEER_CARD, PEER_HANDLE, seq)
                };
                table
                    .admit_presence(&came, LATER_MS)
                    .admitted()
                    .contains(&Effect::AnnounceSelf)
            });

        assert_eq!(announced_to, [false, true]);
    }

    #[test]
    fn an_answer_an_older_introduce_overtook_where_no_presence_stands_is_asked_about_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        drop(table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), NOW_MS));
        let left = table.words_taken();
        drop(table.receive_introduce(PEER_CARD, &introduce_of_the_first_card(), NOW_MS));
        let answer = introduce_ack(Some(PEER_HANDLE));

        let effects = table
            .receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS)
            .value;
        assert_eq!(effects, [Effect::SendIntroduce(PEER_CARD)]);

        let left = table.words_taken();
        drop(table.receive_introduce_ack(PEER_CARD, &answer, left, NOW_MS));
        assert_eq!(
            only_peer(&table, NOW_MS).public.as_deref(),
            Some(SECOND_PUBLIC)
        );
    }

    #[test]
    fn the_answer_to_the_introduce_that_a_differing_one_called_for_is_taken_whole_spec_3_8() {
        let mut table = table_showing_the_first_card();
        let differing = Introduce {
            public: SECOND_PUBLIC.to_vec(),
            ..introduce_of_the_first_card()
        };
        let _effects = table.receive_introduce(PEER_CARD, &differing, NOW_MS);
        let left = table.words_taken();

        let _effects = table.receive_introduce_ack(
            PEER_CARD,
            &IntroduceAck {
                attached: false,
                ..introduce_ack(Some(PEER_HANDLE))
            },
            left,
            LATER_MS,
        );

        assert_eq!(
            carried(&only_peer(&table, LATER_MS)),
            Carried {
                handle: PEER_HANDLE,
                public: Some(SECOND_PUBLIC),
                attached: false,
                addr: Some(&second_addr()),
                status: Status::Online,
                last_seen: LATER_MS,
            }
        );
    }

    #[test]
    fn an_introduce_is_taken_whole_where_no_presence_of_its_session_fills_the_entry_spec_3_8() {
        let mut known_by_a_message = PeerTable::new(OWN_CARD);
        drop(known_by_a_message.receive_message(
            PEER_CARD,
            &message_from(PEER_HANDLE, false),
            NOW_MS,
        ));
        let mut introduced_alone = PeerTable::new(OWN_CARD);
        drop(introduced_alone.receive_introduce(PEER_CARD, &introduce_of_the_first_card(), NOW_MS));
        let mut held_by_a_presence_of_another_session = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut held_by_a_presence_of_another_session,
            &session_presence(Some(JOINED_LATER), FIRST_SEQ),
            NOW_MS,
        );
        for (case, mut table) in [
            ("not listed", PeerTable::new(OWN_CARD)),
            ("known by a Message", known_by_a_message),
            ("introduced alone", introduced_alone),
            (
                "gone, its Departure aged out",
                table_with_peer_gone_since_now(),
            ),
            ("another session", held_by_a_presence_of_another_session),
        ] {
            let is_listed_first = snapshot(&table, TOMBSTONE_FORGOTTEN_MS).is_empty();

            let effects = table
                .receive_introduce(
                    PEER_CARD,
                    &introduce(Some(PEER_HANDLE)),
                    TOMBSTONE_FORGOTTEN_MS,
                )
                .value;

            assert_eq!(
                carried(&only_peer(&table, TOMBSTONE_FORGOTTEN_MS)),
                Carried {
                    handle: PEER_HANDLE,
                    public: Some(SECOND_PUBLIC),
                    attached: true,
                    addr: Some(&second_addr()),
                    status: Status::Online,
                    last_seen: TOMBSTONE_FORGOTTEN_MS,
                },
                "{case}"
            );
            assert_eq!(
                effects.contains(&Effect::SendIntroduce(PEER_CARD)),
                is_listed_first,
                "{case}"
            );
        }
    }

    /// Whether a member asks back at an Introduce that differs from what it holds.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Runs {
        ThisVersion,
        AnOlderVersionThatNeverAsksBack,
    }

    /// The place of the other one, by the place of each of two members.
    const OTHER_OF_TWO: [usize; 2] = [1, 0];

    /// The first of a member's cards, by which its later ones are counted.
    const EARLIER_CARD: u64 = 1;
    const LATER_CARD: u64 = 2;

    /// What a member says of itself as it shows its card of that count.
    fn public_of_card(count: u64) -> Vec<u8> {
        format!("{{\"role\":\"card {count}\"}}").into_bytes()
    }

    /// The Introduce of a member that shows its card of that count.
    fn introduce_showing(count: u64) -> Introduce {
        Introduce {
            public: public_of_card(count),
            ..introduce_of_the_first_card()
        }
    }

    /// One of two members, by what it holds of the other and what of its own is on its way to the other at first.
    #[derive(Debug, Clone, Copy)]
    struct OneOfTwo {
        runs: Runs,
        holds_the_other_showing: u64,
        first_introduces_itself_showing: u64,
    }

    /// What is on its way between the two, the receiver by its place among them, with the card its sender showed as it left.
    enum OnItsWay {
        Announced {
            to: usize,
            shown: u64,
        },
        Introduced {
            to: usize,
            shown: u64,
            left: WordsTaken,
        },
        Answered {
            to: usize,
            shown: u64,
            left: WordsTaken,
        },
    }

    /// Two members, what is on its way between them, and for each how many questions it asked and how many cards it was told and did not take.
    struct TwoMembers {
        members: [OneOfTwo; 2],
        shows: [u64; 2],
        tables: [PeerTable; 2],
        asked: [usize; 2],
        untaken: [usize; 2],
        on_its_way: Vec<OnItsWay>,
    }

    impl TwoMembers {
        const CARDS: [WirePublicKey; 2] = [FIRST_MEMBER_CARD, SECOND_MEMBER_CARD];

        /// The two, each showing its later card, as they stand once each has sent the other its first Introduce.
        fn met(members: [OneOfTwo; 2]) -> Self {
            let tables = [0, 1].map(|own| {
                let mut table = PeerTable::new(Self::CARDS[own]);
                let held =
                    Self::announced_by(OTHER_OF_TWO[own], members[own].holds_the_other_showing);
                accept_presence(&mut table, &held, NOW_MS);
                table
            });
            let on_its_way = [0, 1]
                .map(|from| OnItsWay::Introduced {
                    to: OTHER_OF_TWO[from],
                    shown: members[from].first_introduces_itself_showing,
                    left: tables[from].words_taken(),
                })
                .into();
            Self {
                members,
                shows: [LATER_CARD; 2],
                tables,
                asked: [0; 2],
                untaken: [0; 2],
                on_its_way,
            }
        }

        /// The Presence by which the member at the place told its card of that count, a later one under a higher seq.
        fn announced_by(own: usize, shown: u64) -> Presence {
            Presence {
                public: public_of_card(shown),
                ..presence(
                    Self::CARDS[own],
                    PEER_HANDLE,
                    FIRST_SEQ.saturating_add(shown),
                )
            }
        }

        /// What the member at the place holds of the other's card.
        fn held_by(&self, own: usize) -> Vec<u8> {
            only_peer(&self.tables[own], NOW_MS).public.unwrap()
        }

        /// Has the member at the place show its next card and tell it by a Presence.
        fn shows_its_next_card(&mut self, own: usize) {
            self.shows[own] = self.shows[own].saturating_add(1);
            self.on_its_way.push(OnItsWay::Announced {
                to: OTHER_OF_TWO[own],
                shown: self.shows[own],
            });
        }

        /// Has the question the effects hold, if any, leave the member at the place.
        fn asks(&mut self, own: usize, effects: &[Effect]) {
            let to = OTHER_OF_TWO[own];
            if self.members[own].runs == Runs::ThisVersion
                && effects.contains(&Effect::SendIntroduce(Self::CARDS[to]))
            {
                self.asked[own] = self.asked[own].saturating_add(1);
                self.on_its_way.push(OnItsWay::Introduced {
                    to,
                    shown: self.shows[own],
                    left: self.tables[own].words_taken(),
                });
            }
        }

        /// Counts the card told to the member at the place where it holds another now.
        fn count_if_untaken(&mut self, own: usize, shown: u64) {
            if self.held_by(own) != public_of_card(shown) {
                self.untaken[own] = self.untaken[own].saturating_add(1);
            }
        }

        /// Has the one of these on its way arrive, and what it calls for leave.
        fn one_arrives(&mut self, which: usize) {
            match self.on_its_way.remove(which) {
                OnItsWay::Announced { to, shown } => {
                    let announced = Self::announced_by(OTHER_OF_TWO[to], shown);
                    let _dropped_if_overtaken = self.tables[to].admit_presence(&announced, NOW_MS);
                }
                OnItsWay::Introduced { to, shown, left } => {
                    let from = OTHER_OF_TWO[to];
                    let effects = self.tables[to]
                        .receive_introduce(Self::CARDS[from], &introduce_showing(shown), NOW_MS)
                        .value;
                    self.on_its_way.push(OnItsWay::Answered {
                        to: from,
                        shown: self.shows[to],
                        left,
                    });
                    self.count_if_untaken(to, shown);
                    self.asks(to, &effects);
                }
                OnItsWay::Answered { to, shown, left } => {
                    let effects = self.tables[to]
                        .receive_introduce_ack(
                            Self::CARDS[OTHER_OF_TWO[to]],
                            &IntroduceAck::from(introduce_showing(shown)),
                            left,
                            NOW_MS,
                        )
                        .value;
                    self.count_if_untaken(to, shown);
                    self.asks(to, &effects);
                }
            }
        }

        /// Has the one of these on its way get lost where it is an Introduce or its answer, which its asker takes for a failure, judged or not, and arrive where it is a Presence.
        fn one_fails(&mut self, which: usize, is_judged: bool) {
            let (asker, left) = match self.on_its_way[which] {
                OnItsWay::Announced { .. } => return self.one_arrives(which),
                OnItsWay::Introduced { to, left, .. } => (OTHER_OF_TWO[to], left),
                OnItsWay::Answered { to, left, .. } => (to, left),
            };
            let _lost = self.on_its_way.remove(which);
            let card = Self::CARDS[OTHER_OF_TWO[asker]];
            let table = &mut self.tables[asker];
            let effects = if is_judged {
                table.direct_contact_failed(card, NOW_MS, FailedContactKind::Introduce, left)
            } else {
                table.introduce_failed_unjudged(card, left, NOW_MS)
            }
            .value;
            self.asks(asker, &effects);
        }

        /// Every end the two may come to, by each order in which what is on its way arrives, failing once an order goes on past so many arrivals.
        fn ends(members: [OneOfTwo; 2]) -> Vec<Self> {
            const MOST_ARRIVALS: usize = 20;
            let mut orders = vec![Vec::new()];
            let mut ends = Vec::new();
            while let Some(order) = orders.pop() {
                let mut two = Self::met(members);
                for which in &order {
                    two.one_arrives(*which);
                }
                if two.on_its_way.is_empty() {
                    ends.push(two);
                    continue;
                }
                assert!(order.len() < MOST_ARRIVALS, "{members:?} go on: {order:?}");
                orders.extend((0..two.on_its_way.len()).map(|next| {
                    let mut longer = order.clone();
                    longer.push(next);
                    longer
                }));
            }
            ends
        }

        /// Fails where a member of this version asked more often than it was told a card it did not take.
        #[track_caller]
        fn assert_each_word_called_for_one_question_at_most(&self) {
            for own in [0, 1] {
                assert!(
                    self.asked[own] <= self.untaken[own],
                    "{:?}: asked {:?}, untaken {:?}",
                    self.members,
                    self.asked,
                    self.untaken
                );
            }
        }
    }

    /// Every pair of what a member of that version holds of another and first tells of itself.
    fn every_member_running(runs: Runs) -> impl Iterator<Item = OneOfTwo> {
        let shown = [EARLIER_CARD, LATER_CARD];
        shown.into_iter().flat_map(move |holds_the_other_showing| {
            shown.map(|first_introduces_itself_showing| OneOfTwo {
                runs,
                holds_the_other_showing,
                first_introduces_itself_showing,
            })
        })
    }

    #[test]
    fn two_members_that_differ_about_each_other_end_with_the_card_each_shows_after_one_question_a_word_at_most_spec_3_8()
     {
        let mut most_asked = 0;
        for runs in [Runs::ThisVersion, Runs::AnOlderVersionThatNeverAsksBack] {
            for second in every_member_running(runs) {
                for first in every_member_running(Runs::ThisVersion) {
                    for end in TwoMembers::ends([first, second]) {
                        end.assert_each_word_called_for_one_question_at_most();
                        most_asked = end.asked[0].max(most_asked);
                        let told = [
                            first.holds_the_other_showing,
                            second.first_introduces_itself_showing,
                        ];
                        assert!(
                            !told.contains(&LATER_CARD)
                                || end.held_by(0) == public_of_card(LATER_CARD),
                            "{first:?}, {second:?}"
                        );
                    }
                }
            }
        }
        assert_eq!(most_asked, 3);
    }

    #[test]
    fn two_members_whose_cards_go_on_changing_ask_once_a_word_at_most_and_end_with_the_last_cards_spec_3_8()
     {
        const CASES: u64 = 4000;
        const MOST_CHANGES: NonZeroU64 = NonZeroU64::new(8).unwrap();
        const MOST_ARRIVALS_AFTER_THE_LAST_CHANGE: usize = 60;
        const CHANGE_ODDS_AGAINST: NonZeroU64 = NonZeroU64::new(3).unwrap();
        const FAILURE_ODDS_AGAINST: NonZeroU64 = NonZeroU64::new(5).unwrap();
        for case in 0..CASES {
            let mut draws = Draws::seeded(case);
            let members = [(); 2].map(|()| OneOfTwo {
                runs: Runs::ThisVersion,
                holds_the_other_showing: draws.pick(&[EARLIER_CARD, LATER_CARD]),
                first_introduces_itself_showing: draws.pick(&[EARLIER_CARD, LATER_CARD]),
            });
            let mut two = TwoMembers::met(members);
            let mut changes_left = [(); 2].map(|()| draws.below(MOST_CHANGES).saturating_add(1));
            let mut arrivals_since_the_last_change = 0_usize;
            while !two.on_its_way.is_empty() || changes_left != [0; 2] {
                let own = draws.pick(&[0, 1]);
                let changes_now = draws.below(CHANGE_ODDS_AGAINST) == 0;
                if changes_left[own] > 0 && (changes_now || two.on_its_way.is_empty()) {
                    changes_left[own] = changes_left[own].saturating_sub(1);
                    two.shows_its_next_card(own);
                    arrivals_since_the_last_change = 0;
                    continue;
                }
                let on_its_way = u64::try_from(two.on_its_way.len()).unwrap();
                let Some(on_its_way) = NonZeroU64::new(on_its_way) else {
                    continue;
                };
                let which = usize::try_from(draws.below(on_its_way)).unwrap();
                if draws.below(FAILURE_ODDS_AGAINST) == 0 {
                    two.one_fails(which, draws.pick(&[true, false]));
                } else {
                    two.one_arrives(which);
                }
                arrivals_since_the_last_change = arrivals_since_the_last_change.saturating_add(1);
                assert!(
                    arrivals_since_the_last_change < MOST_ARRIVALS_AFTER_THE_LAST_CHANGE,
                    "case {case} goes on"
                );
            }
            two.assert_each_word_called_for_one_question_at_most();
            assert_eq!(
                [two.held_by(0), two.held_by(1)],
                [two.shows[1], two.shows[0]].map(public_of_card),
                "case {case}"
            );
        }
    }

    #[test]
    fn an_introduce_while_a_held_departure_stands_refreshes_the_lookup_and_changes_no_entry_test_4()
    {
        let mut table = table_with_peer_gone_since_now();
        table
            .admit_departure(&departure(SECOND_MEMBER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        let departed = snapshot(&table, LATER_MS);
        assert_eq!(
            table
                .receive_introduce(PEER_CARD, &introduce(Some(PEER_HANDLE)), LATER_MS)
                .value,
            unheard_card_introduce_effects(PEER_CARD)
        );
        assert_eq!(
            table
                .receive_introduce(
                    SECOND_MEMBER_CARD,
                    &introduce(Some(SECOND_HANDLE)),
                    LATER_MS
                )
                .value,
            lookup_only(SECOND_MEMBER_CARD)
        );
        assert_eq!(snapshot(&table, LATER_MS), departed);
    }

    #[test]
    fn an_introduce_ack_while_a_held_departure_stands_refreshes_the_lookup_and_changes_no_entry_spec_3_8()
     {
        let mut table = table_with_peer_gone_since_now();
        table
            .admit_departure(&departure(SECOND_MEMBER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        let departed = snapshot(&table, LATER_MS);
        assert_eq!(
            table
                .receive_introduce_ack(
                    PEER_CARD,
                    &introduce_ack(Some(PEER_HANDLE)),
                    WordsTaken::NONE,
                    LATER_MS
                )
                .value,
            departed_member_ack_effects(PEER_CARD)
        );
        assert_eq!(
            table
                .receive_introduce_ack(
                    SECOND_MEMBER_CARD,
                    &introduce_ack(Some(SECOND_HANDLE)),
                    WordsTaken::NONE,
                    LATER_MS
                )
                .value,
            departed_member_ack_effects(SECOND_MEMBER_CARD)
        );
        assert_eq!(snapshot(&table, LATER_MS), departed);
    }

    #[test]
    fn an_introduce_ack_a_newer_presence_overtook_sets_the_peer_online_keeps_what_the_presence_carried_and_is_asked_about_spec_3_8()
     {
        let mut table = table_with_peer_unreachable_since_now();
        let announced = only_peer(&table, LATER_MS);

        let effects = table
            .receive_introduce_ack(
                PEER_CARD,
                &introduce_ack(Some(PEER_HANDLE)),
                WordsTaken::NONE,
                LATER_MS,
            )
            .value;

        assert_eq!(effects, [Effect::SendIntroduce(PEER_CARD)]);
        assert_eq!(
            only_peer(&table, LATER_MS),
            Peer {
                question: Question::Out {
                    called_for: table.words_taken(),
                },
                status: Status::Online,
                last_seen: LATER_MS,
                last_direct_contact_ms: Some(LATER_MS),
                last_told: LastTold {
                    here: table.words_taken(),
                    ..announced.last_told
                },
                ..announced
            }
        );
    }

    #[test]
    fn an_unreachable_report_about_a_peer_sets_it_unreachable_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_unreachable(&unreachable_report(PEER_CARD, OBSERVED_TS), LATER_MS)
            .admitted();
        assert_eq!(
            only_peer(&table, LATER_MS).status,
            Status::Unreachable { since_ms: LATER_MS }
        );
    }

    fn status_after_report(presence_seq: u64, report_ts: u64, report_received_ms: u64) -> Status {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, presence_seq),
            NOW_MS,
        );
        drop(table.admit_unreachable(
            &unreachable_report(PEER_CARD, report_ts),
            report_received_ms,
        ));
        only_peer(&table, report_received_ms).status
    }

    #[test]
    fn an_unreachable_report_older_than_the_announcement_max_age_is_dropped_spec_3_8() {
        assert_eq!(
            status_after_report(
                OLDEST_ACCEPTED_SEQ,
                OLDEST_TAKEN_REPORT_TS - 1,
                REPORT_RECEIVED_MS
            ),
            Status::Online
        );
        assert_eq!(
            status_after_report(
                OLDEST_ACCEPTED_SEQ,
                OLDEST_TAKEN_REPORT_TS,
                REPORT_RECEIVED_MS
            ),
            Status::Unreachable {
                since_ms: REPORT_RECEIVED_MS
            }
        );
    }

    #[test]
    fn an_unreachable_report_below_the_held_seq_is_dropped_spec_3_8() {
        assert_eq!(
            status_after_report(SECOND_SEQ, SECOND_SEQ - 1, LATER_MS),
            Status::Online
        );
        assert_eq!(
            status_after_report(SECOND_SEQ, SECOND_SEQ, LATER_MS),
            Status::Unreachable { since_ms: LATER_MS }
        );
    }

    fn status_after_contact_then_report(
        contact: impl Fn(&mut PeerTable, u64),
        contact_ms: u64,
    ) -> Status {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        contact(&mut table, contact_ms);
        drop(table.admit_unreachable(&unreachable_report(PEER_CARD, OBSERVED_TS), LATER_MS));
        only_peer(&table, LATER_MS).status
    }

    #[test]
    fn a_direct_contact_more_recent_than_the_report_keeps_the_peer_and_a_presence_is_no_direct_contact_spec_3_8()
     {
        let by_message = |table: &mut PeerTable, at_ms| {
            assert_eq!(
                table
                    .receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), at_ms)
                    .value,
                vec![]
            );
        };
        let by_introduce = |table: &mut PeerTable, at_ms| {
            assert_ne!(
                table
                    .receive_introduce(PEER_CARD, &introduce(Some(PEER_HANDLE)), at_ms)
                    .value,
                vec![]
            );
        };
        let by_presence = |table: &mut PeerTable, at_ms| {
            accept_presence(
                table,
                &presence(PEER_CARD, PEER_HANDLE, SEQ_BEFORE_OBSERVATION),
                at_ms,
            );
        };
        assert_eq!(
            status_after_contact_then_report(by_message, OBSERVED_TS + 1),
            Status::Online
        );
        assert_eq!(
            status_after_contact_then_report(by_introduce, OBSERVED_TS + 1),
            Status::Online
        );
        assert_eq!(
            status_after_contact_then_report(by_message, OBSERVED_TS),
            Status::Unreachable { since_ms: LATER_MS }
        );
        assert_eq!(
            status_after_contact_then_report(by_presence, OBSERVED_TS + 1),
            Status::Unreachable { since_ms: LATER_MS }
        );
    }

    #[test]
    fn a_neighbor_up_calls_for_an_introduce_unless_it_is_an_online_entry_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        accept_presence(
            &mut table,
            &presence(FIRST_MEMBER_CARD, REQUESTED_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        accept_presence(
            &mut table,
            &presence(SECOND_MEMBER_CARD, SECOND_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_unreachable(
                &unreachable_report(FIRST_MEMBER_CARD, OBSERVED_TS),
                LATER_MS,
            )
            .admitted();
        table
            .admit_departure(&departure(SECOND_MEMBER_CARD, DEPARTURE_SEQ), LATER_MS)
            .admitted();
        assert_eq!(table.neighbor_up(PEER_CARD, LATER_MS), vec![]);
        for not_online in [FIRST_MEMBER_CARD, SECOND_MEMBER_CARD, THIRD_NODE_CARD] {
            assert_eq!(
                table.neighbor_up(not_online, LATER_MS),
                vec![Effect::SendIntroduce(not_online)]
            );
        }
    }

    #[test]
    fn a_neighbor_down_calls_for_a_probe_only_when_it_is_in_the_table_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        assert_eq!(
            table.neighbor_down(PEER_CARD, LATER_MS).value,
            vec![Effect::SendProbe(PEER_CARD)]
        );
        assert_eq!(table.neighbor_down(THIRD_NODE_CARD, LATER_MS).value, vec![]);
    }

    #[test]
    fn a_failed_probe_or_send_sets_the_peer_unreachable_and_calls_for_an_unreachable_broadcast_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        assert_eq!(
            table
                .direct_contact_failed(
                    PEER_CARD,
                    LATER_MS,
                    FailedContactKind::Probe,
                    table.words_taken()
                )
                .value,
            vec![Effect::BroadcastUnreachable(PEER_CARD)]
        );
        assert_eq!(
            only_peer(&table, LATER_MS).status,
            Status::Unreachable { since_ms: LATER_MS }
        );
        assert_eq!(
            table
                .direct_contact_failed(
                    THIRD_NODE_CARD,
                    LATER_MS,
                    FailedContactKind::Send,
                    table.words_taken()
                )
                .value,
            vec![]
        );
        assert_eq!(only_peer(&table, LATER_MS).card, PEER_CARD);
    }

    /// Has the table take a word of the peer, each of a kind of its own.
    type TakesAWord = fn(&mut PeerTable);

    /// Every kind of word by which the peer tells that it is here.
    const WORDS_OF_THE_PEER: [(&str, TakesAWord); 6] = [
        ("Presence", |table| {
            accept_presence(table, &presence_of_the_second_card(), NOW_MS);
        }),
        ("Message", |table| {
            drop(table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), NOW_MS));
        }),
        ("Introduce", |table| {
            drop(table.receive_introduce(PEER_CARD, &introduce_of_the_first_card(), NOW_MS));
        }),
        ("IntroduceAck", |table| {
            drop(table.receive_introduce_ack(
                PEER_CARD,
                &introduce_ack(Some(PEER_HANDLE)),
                table.words_taken(),
                NOW_MS,
            ));
        }),
        ("answer to a Probe", |table| {
            drop(table.direct_contact_succeeded(PEER_CARD, NOW_MS, ContactSucceeded::Probe));
        }),
        ("acknowledged send", |table| {
            drop(table.direct_contact_succeeded(PEER_CARD, NOW_MS, ContactSucceeded::Send));
        }),
    ];

    #[test]
    fn a_request_that_left_before_the_newest_word_of_its_card_says_nothing_by_its_failure_and_one_that_left_after_does_spec_3_8()
     {
        for failed in [
            FailedContactKind::Introduce,
            FailedContactKind::Probe,
            FailedContactKind::Send,
        ] {
            for (word, takes_it) in WORDS_OF_THE_PEER {
                let mut table = table_showing_the_first_card();
                let left_before = table.words_taken();
                takes_it(&mut table);
                let told = only_peer(&table, NOW_MS);

                let late = table.direct_contact_failed(PEER_CARD, LATER_MS, failed, left_before);

                assert_eq!(late.value, [], "{failed:?} after {word}");
                assert_eq!(only_peer(&table, LATER_MS), told, "{failed:?} after {word}");

                let left_after = table.words_taken();
                let timely = table.direct_contact_failed(PEER_CARD, LATER_MS, failed, left_after);

                assert_eq!(
                    timely.value,
                    [Effect::BroadcastUnreachable(PEER_CARD)],
                    "{failed:?} after {word}"
                );
                assert_eq!(
                    only_peer(&table, LATER_MS).status,
                    Status::Unreachable { since_ms: LATER_MS }
                );
            }
        }
    }

    /// A table whose card was told of as unreachable and then spoke by a Presence of the seq.
    fn table_whose_card_outlived_a_report(seq: u64) -> PeerTable {
        let mut table = table_showing_the_first_card();
        table
            .admit_unreachable(&unreachable_report(PEER_CARD, NOW_MS), NOW_MS)
            .admitted();
        accept_presence(&mut table, &presence(PEER_CARD, PEER_HANDLE, seq), NOW_MS);
        table
    }

    /// What a request of the kind that leaves now and fails calls for.
    fn failure_calls_for(table: &mut PeerTable, failed: FailedContactKind) -> Vec<Effect> {
        let words_taken = table.words_taken();
        table
            .direct_contact_failed(PEER_CARD, LATER_MS, failed, words_taken)
            .value
    }

    #[test]
    fn a_dead_member_4_a_failed_probe_of_one_that_outlived_a_report_asks_everybody_first_and_tells_of_it_once_it_stays_silent()
     {
        let mut table = table_whose_card_outlived_a_report(LATER_MS);

        for _probe in 0..3 {
            assert_eq!(
                failure_calls_for(&mut table, FailedContactKind::Probe),
                [Effect::RequestPresence, Effect::AnnounceSelf]
            );
            assert_eq!(only_peer(&table, LATER_MS).status, Status::Online);
        }
        table.everybody_is_asked();
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, LATER_MS + 1),
            LATER_MS,
        );
        assert_eq!(
            failure_calls_for(&mut table, FailedContactKind::Probe),
            [Effect::RequestPresence, Effect::AnnounceSelf]
        );
        table.everybody_is_asked();

        assert_eq!(
            failure_calls_for(&mut table, FailedContactKind::Probe),
            [Effect::BroadcastUnreachable(PEER_CARD)]
        );
        assert_eq!(
            only_peer(&table, LATER_MS).status,
            Status::Unreachable { since_ms: LATER_MS }
        );
    }

    #[test]
    fn a_dead_member_4_a_failed_send_or_introduce_and_a_probe_after_a_direct_contact_are_told_at_once()
     {
        for failed in [FailedContactKind::Send, FailedContactKind::Introduce] {
            let mut table = table_whose_card_outlived_a_report(LATER_MS);
            assert_eq!(
                failure_calls_for(&mut table, failed),
                [Effect::BroadcastUnreachable(PEER_CARD)],
                "{failed:?}"
            );
        }
        for contact in [ContactSucceeded::Probe, ContactSucceeded::Send] {
            let mut table = table_whose_card_outlived_a_report(LATER_MS);
            drop(table.direct_contact_succeeded(PEER_CARD, LATER_MS, contact));
            assert_eq!(
                failure_calls_for(&mut table, FailedContactKind::Probe),
                [Effect::BroadcastUnreachable(PEER_CARD)],
                "{contact:?}"
            );
        }
    }

    #[test]
    fn a_dead_member_5_every_word_of_a_card_and_each_answer_to_a_request_ends_its_silence() {
        for (word, takes_it) in WORDS_OF_THE_PEER {
            let mut table = table_showing_the_first_card();
            let since = table.words_taken();
            assert!(table.is_here_and_silent_since(PEER_CARD, since, NOW_MS));

            takes_it(&mut table);

            assert!(
                !table.is_here_and_silent_since(PEER_CARD, since, NOW_MS),
                "{word}"
            );
        }
    }

    /// How long the held session of a key tells nothing before the word of an earlier one makes the node ask which of them lives.
    const SPEC_SILENT_BESIDE_ANOTHER_FOR: Duration = Duration::from_millis(2500);
    const SPEC_SILENT_BESIDE_ANOTHER_FOR_MS: u64 = 2500;

    /// A table that holds the later session of the peer's key by a Presence of now.
    fn table_holding_the_later_session() -> PeerTable {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_LATER), NOW_MS),
            NOW_MS,
        );
        table
    }

    /// Whether a Presence of the session that joined then, sent and refused at the time, makes the node ask which one lives.
    fn asks_who_lives_at(table: &mut PeerTable, joined_ms: Option<u64>, now_ms: u64) -> bool {
        let refused = session_presence(joined_ms, now_ms);
        assert_eq!(
            table.admit_presence(&refused, now_ms).dropped_by(),
            PayloadDropRule::NotNewerThanHeld
        );
        let asked = table
            .ask_who_lives(&refused, SPEC_SILENT_BESIDE_ANOTHER_FOR, now_ms)
            .value;
        assert!(
            asked.is_empty() || asked == [Effect::SendIntroduce(PEER_CARD)],
            "{asked:?}"
        );
        !asked.is_empty()
    }

    /// The answer of the session that joined then to an Introduce of this node.
    fn answer_of_session(joined_ms: Option<u64>) -> IntroduceAck {
        IntroduceAck {
            public: public_of_session(joined_ms),
            addr: addr_of_session(joined_ms),
            ..introduce_ack(Some(PEER_HANDLE))
        }
    }

    #[test]
    fn a_dead_member_8_the_word_of_an_earlier_session_asks_who_lives_one_question_at_a_time_and_the_answer_is_taken_whole()
     {
        for earlier in [None, Some(JOINED_FIRST)] {
            let mut table = table_holding_the_later_session();
            let silent_ms = NOW_MS + SPEC_SILENT_BESIDE_ANOTHER_FOR_MS;

            assert!(!asks_who_lives_at(&mut table, earlier, silent_ms - 1));
            assert!(asks_who_lives_at(&mut table, earlier, silent_ms));
            assert!(!asks_who_lives_at(&mut table, earlier, silent_ms + 1));
            assert_eq!(
                held_session(&table),
                (Some(addr_of_session(Some(JOINED_LATER))), Status::Online)
            );
            let left = table.words_taken();
            let next = table
                .receive_introduce_ack(PEER_CARD, &answer_of_session(earlier), left, silent_ms)
                .value;

            assert!(
                !next.contains(&Effect::SendIntroduce(PEER_CARD)),
                "{next:?}"
            );
            let held = only_peer(&table, silent_ms);
            assert_eq!(held.addr, Some(addr_of_session(earlier)), "{earlier:?}");
            assert_eq!(held.attached, answer_of_session(earlier).attached);
            accept_presence(
                &mut table,
                &session_presence(earlier, silent_ms + 2),
                silent_ms + 2,
            );
        }
    }

    /// What the peer's card says to the table once so many words were taken.
    type SaidAfter = fn(&mut PeerTable, WordsTaken);

    #[test]
    fn a_dead_member_8_only_a_word_that_carries_its_join_breaks_the_silence_of_the_held_session() {
        const TOLD_MS: u64 = NOW_MS + SPEC_SILENT_BESIDE_ANOTHER_FOR_MS - 1;
        let left = table_holding_the_later_session().words_taken();
        let of_the_held: [(&str, SaidAfter, bool); 5] = [
            (
                "an answered Probe",
                |table, _left| {
                    drop(table.direct_contact_succeeded(
                        PEER_CARD,
                        TOLD_MS,
                        ContactSucceeded::Probe,
                    ));
                },
                true,
            ),
            (
                "a Message",
                |table, _left| {
                    drop(table.receive_message(
                        PEER_CARD,
                        &message_from(PEER_HANDLE, true),
                        TOLD_MS,
                    ));
                },
                true,
            ),
            (
                "a Presence",
                |table, _left| {
                    accept_presence(
                        table,
                        &session_presence(Some(JOINED_LATER), TOLD_MS),
                        TOLD_MS,
                    );
                },
                false,
            ),
            (
                "an Introduce",
                |table, _left| {
                    let introduce = introduce_of_session(Some(JOINED_LATER));
                    drop(table.receive_introduce(PEER_CARD, &introduce, TOLD_MS));
                },
                false,
            ),
            (
                "an IntroduceAck",
                |table, left| {
                    drop(table.receive_introduce_ack(
                        PEER_CARD,
                        &answer_of_session(Some(JOINED_LATER)),
                        left,
                        TOLD_MS,
                    ));
                },
                false,
            ),
        ];
        for (word, says, still_silent) in of_the_held {
            let mut table = table_holding_the_later_session();
            says(&mut table, left);

            assert_eq!(
                asks_who_lives_at(&mut table, Some(JOINED_FIRST), TOLD_MS + 1),
                still_silent,
                "{word}"
            );
        }
    }

    #[test]
    fn a_dead_member_8_a_refused_word_of_the_held_session_or_about_one_that_left_asks_nobody() {
        let mut table = table_holding_the_later_session();
        let silent_ms = NOW_MS + SPEC_SILENT_BESIDE_ANOTHER_FOR_MS;
        let played_again = session_presence(Some(JOINED_LATER), NOW_MS);

        assert_eq!(
            table
                .ask_who_lives(&played_again, SPEC_SILENT_BESIDE_ANOTHER_FOR, silent_ms)
                .value,
            vec![]
        );
        table
            .admit_departure(&departure(PEER_CARD, silent_ms + 1), silent_ms)
            .admitted();
        assert!(!asks_who_lives_at(
            &mut table,
            Some(JOINED_FIRST),
            silent_ms
        ));
    }

    const CASES_OF_TWO_LIVING_SESSIONS: u64 = 500;
    const WORDS_OF_TWO_LIVING_SESSIONS: usize = 60;
    /// The most milliseconds from one word of two living sessions to the next.
    const MOST_BETWEEN_TWO_WORDS_MS: NonZeroU64 = NonZeroU64::new(4000).unwrap();

    #[test]
    fn a_dead_member_8_while_both_live_the_row_goes_to_the_earlier_at_most_once_for_each_presence_of_the_later()
     {
        for case in 0..CASES_OF_TWO_LIVING_SESSIONS {
            let mut draws = Draws::seeded(case);
            let mut table = table_holding_the_later_session();
            let mut now_ms = NOW_MS;
            let mut left = None;
            let mut goes_to_the_earlier = 0;
            let mut presences_of_the_later = 1;
            for _word in 0..WORDS_OF_TWO_LIVING_SESSIONS {
                now_ms += 1 + draws.below(MOST_BETWEEN_TWO_WORDS_MS);
                let held_before = only_peer(&table, now_ms).addr;
                match (left, draws.pick(&[true, false]), draws.pick(&[true, false])) {
                    (Some(words_taken), true, later_answers) => {
                        let answers = if later_answers {
                            JOINED_LATER
                        } else {
                            JOINED_FIRST
                        };
                        let effects = table
                            .receive_introduce_ack(
                                PEER_CARD,
                                &answer_of_session(Some(answers)),
                                words_taken,
                                now_ms,
                            )
                            .value;
                        left = effects
                            .contains(&Effect::SendIntroduce(PEER_CARD))
                            .then(|| table.words_taken());
                    }
                    (_, _, true) => {
                        accept_presence(
                            &mut table,
                            &session_presence(Some(JOINED_LATER), now_ms),
                            now_ms,
                        );
                        presences_of_the_later += 1;
                    }
                    (_, _, false) => {
                        let presence = session_presence(Some(JOINED_FIRST), now_ms);
                        if table.admit_presence(&presence, now_ms).value.is_err() {
                            let asked = table
                                .ask_who_lives(&presence, SPEC_SILENT_BESIDE_ANOTHER_FOR, now_ms)
                                .value;
                            if !asked.is_empty() {
                                assert_eq!(left, None, "case {case}: a second question left");
                                left = Some(table.words_taken());
                            }
                        }
                    }
                }
                let held = only_peer(&table, now_ms).addr;
                goes_to_the_earlier += usize::from(
                    held != held_before && held == Some(addr_of_session(Some(JOINED_FIRST))),
                );
                assert!(goes_to_the_earlier <= presences_of_the_later, "case {case}");
            }
        }
    }

    #[test]
    fn a_word_of_another_card_leaves_the_failure_of_a_request_standing_spec_3_8() {
        let mut table = table_showing_the_first_card();
        let left = table.words_taken();
        accept_presence(
            &mut table,
            &presence(SECOND_MEMBER_CARD, SECOND_HANDLE, FIRST_SEQ),
            NOW_MS,
        );

        let failed =
            table.direct_contact_failed(PEER_CARD, LATER_MS, FailedContactKind::Probe, left);

        assert_eq!(failed.value, [Effect::BroadcastUnreachable(PEER_CARD)]);
    }

    #[test]
    fn the_failure_of_an_earlier_introduce_ends_no_wait_for_the_answer_to_a_later_one_spec_3_8() {
        let mut table = table_showing_the_first_card();
        let left_before = table.words_taken();
        let differing = introduce(Some(PEER_HANDLE));
        drop(table.receive_introduce(PEER_CARD, &differing, NOW_MS));

        drop(table.direct_contact_failed(
            PEER_CARD,
            NOW_MS,
            FailedContactKind::Introduce,
            left_before,
        ));

        assert_eq!(
            table.receive_introduce(PEER_CARD, &differing, NOW_MS).value,
            lookup_only(PEER_CARD)
        );
    }

    #[test]
    fn a_member_is_asked_one_question_at_a_time_though_a_probe_of_it_or_a_send_to_it_fails_spec_3_8()
     {
        for failed in [FailedContactKind::Probe, FailedContactKind::Send] {
            let mut table = table_showing_the_first_card();
            let differing = introduce(Some(PEER_HANDLE));
            let fails = |table: &mut PeerTable, contact| {
                let left = table.words_taken();
                table
                    .direct_contact_failed(PEER_CARD, NOW_MS, contact, left)
                    .value
            };
            assert_eq!(
                table.receive_introduce(PEER_CARD, &differing, NOW_MS).value,
                introduction_effects(PEER_CARD)
            );
            drop(fails(&mut table, failed));

            assert_eq!(
                table.receive_introduce(PEER_CARD, &differing, NOW_MS).value,
                lookup_only(PEER_CARD),
                "{failed:?}"
            );
            assert_eq!(
                fails(&mut table, failed),
                [Effect::BroadcastUnreachable(PEER_CARD)],
                "{failed:?}"
            );
            assert_eq!(
                fails(&mut table, FailedContactKind::Introduce),
                [
                    Effect::BroadcastUnreachable(PEER_CARD),
                    Effect::SendIntroduce(PEER_CARD),
                ],
                "{failed:?}"
            );
        }
    }

    #[test]
    fn an_introduce_ack_tells_no_attached_flag_where_a_message_told_one_since_its_introduce_left_spec_3_8()
     {
        let mut table = table_showing_the_first_card();
        let left = table.words_taken();
        drop(table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, false), NOW_MS));

        drop(table.receive_introduce_ack(
            PEER_CARD,
            &introduce_ack(Some(PEER_HANDLE)),
            left,
            NOW_MS,
        ));

        let peer = only_peer(&table, NOW_MS);
        assert_eq!(peer.public.as_deref(), Some(SECOND_PUBLIC));
        assert_eq!(peer.addr, Some(second_addr()));
        assert!(!peer.attached);
    }

    #[test]
    fn an_introduce_ack_of_the_session_before_changes_nothing_once_the_next_one_introduced_itself_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &session_presence(Some(JOINED_FIRST), FIRST_SEQ),
            NOW_MS,
        );
        let left = table.words_taken();
        let of_the_next = introduce_of_session(Some(JOINED_LATER));
        drop(table.receive_introduce(PEER_CARD, &of_the_next, NOW_MS));

        let effects = table
            .receive_introduce_ack(
                PEER_CARD,
                &IntroduceAck::from(introduce_of_session(Some(JOINED_FIRST))),
                left,
                NOW_MS,
            )
            .value;

        assert_eq!(effects, []);
        assert_eq!(
            held_session(&table),
            (Some(addr_of_session(Some(JOINED_LATER))), Status::Online)
        );
    }

    #[test]
    fn of_two_introduces_that_await_their_answers_the_one_that_left_later_is_taken_in_either_order_spec_3_8()
     {
        for later_answered_first in [false, true] {
            let mut table = table_showing_the_first_card();
            let left_earlier = table.words_taken();
            drop(table.receive_introduce(PEER_CARD, &introduce(Some(PEER_HANDLE)), NOW_MS));
            let left_later = table.words_taken();
            let earlier = IntroduceAck {
                attached: false,
                ..IntroduceAck::from(introduce_of_the_first_card())
            };
            let mut answers = [
                (left_earlier, earlier),
                (left_later, introduce_ack(Some(PEER_HANDLE))),
            ];
            if later_answered_first {
                answers.reverse();
            }

            for (left, ack) in answers {
                drop(table.receive_introduce_ack(PEER_CARD, &ack, left, NOW_MS));
            }

            let peer = only_peer(&table, NOW_MS);
            assert_eq!(peer.public.as_deref(), Some(SECOND_PUBLIC));
            assert_eq!(peer.addr, Some(second_addr()));
            assert!(peer.attached);
        }
    }

    #[test]
    fn a_successful_direct_contact_sets_the_peer_online_and_outweighs_an_older_report_spec_3_8() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        assert_eq!(
            table
                .direct_contact_failed(
                    PEER_CARD,
                    NOW_MS,
                    FailedContactKind::Send,
                    table.words_taken()
                )
                .value,
            vec![Effect::BroadcastUnreachable(PEER_CARD)]
        );
        drop(table.direct_contact_succeeded(PEER_CARD, OBSERVED_TS + 1, ContactSucceeded::Probe));
        assert_eq!(only_peer(&table, OBSERVED_TS + 1).status, Status::Online);
        assert_eq!(
            table
                .admit_unreachable(&unreachable_report(PEER_CARD, OBSERVED_TS), LATER_MS)
                .dropped_by(),
            PayloadDropRule::ReportBeforeDirectContact
        );
        assert_eq!(only_peer(&table, LATER_MS).status, Status::Online);
        drop(table.direct_contact_succeeded(THIRD_NODE_CARD, LATER_MS, ContactSucceeded::Send));
        assert_eq!(only_peer(&table, LATER_MS).card, PEER_CARD);
    }

    #[test]
    fn observability_decision_9_a_report_observed_before_the_last_direct_contact_is_dropped_by_that_rule_spec_3_8()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        drop(table.direct_contact_succeeded(PEER_CARD, OBSERVED_TS + 1, ContactSucceeded::Send));

        assert_eq!(
            table
                .admit_unreachable(&unreachable_report(PEER_CARD, OBSERVED_TS), LATER_MS)
                .value,
            Err(PayloadDropRule::ReportBeforeDirectContact)
        );
        assert_eq!(
            table
                .admit_unreachable(&unreachable_report(PEER_CARD, OBSERVED_TS + 1), LATER_MS)
                .value,
            Ok(())
        );
    }

    #[test]
    fn a_message_sets_a_gone_entry_online_once_its_departure_ages_out_whatever_its_sent_at_spec_3_8()
     {
        let sent_with_the_departure = Message {
            sent_at: DEPARTURE_SEQ,
            ..message_from(PEER_HANDLE, true)
        };
        let mut while_held = table_with_peer_gone_since_now();
        let mut once_aged_out = table_with_peer_gone_since_now();

        let while_held_effects = while_held
            .receive_message(PEER_CARD, &sent_with_the_departure, TOMBSTONE_LAST_KEPT_MS)
            .value;
        let once_aged_out_effects = once_aged_out
            .receive_message(PEER_CARD, &sent_with_the_departure, TOMBSTONE_FORGOTTEN_MS)
            .value;

        assert_eq!(while_held_effects, vec![]);
        assert_eq!(once_aged_out_effects, vec![]);
        assert_eq!(
            only_peer(&while_held, TOMBSTONE_LAST_KEPT_MS).status,
            Status::Gone { since_ms: NOW_MS }
        );
        assert_eq!(
            only_peer(&once_aged_out, TOMBSTONE_FORGOTTEN_MS).status,
            Status::Online
        );
    }

    fn table_with_peer_gone_since_now() -> PeerTable {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();
        table
    }

    #[test]
    fn a_message_or_departure_after_the_gone_entry_retention_meets_the_entry_removed_spec_3_8() {
        let mut table = table_with_peer_gone_since_now();
        assert_eq!(
            table
                .receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), GONE_REMOVED_MS)
                .value,
            vec![Effect::SendIntroduce(PEER_CARD)]
        );
        let mut table = table_with_peer_gone_since_now();
        table
            .admit_departure(&departure(PEER_CARD, GONE_REMOVED_MS), GONE_REMOVED_MS)
            .admitted();
        assert_eq!(snapshot(&table, GONE_REMOVED_MS), vec![]);
    }

    fn assert_still_gone_then_removed(table: &PeerTable) {
        assert_eq!(
            only_peer(table, GONE_LAST_KEPT_MS).status,
            Status::Gone { since_ms: NOW_MS }
        );
        assert_eq!(snapshot(table, GONE_REMOVED_MS), vec![]);
    }

    #[test]
    fn a_failed_contact_leaves_a_gone_entry_gone_without_a_broadcast_until_its_removal_spec_3_8() {
        let mut table = table_with_peer_gone_since_now();
        assert_eq!(
            table
                .direct_contact_failed(
                    PEER_CARD,
                    LATER_MS,
                    FailedContactKind::Probe,
                    table.words_taken()
                )
                .value,
            vec![]
        );
        assert_still_gone_then_removed(&table);
    }

    #[test]
    fn an_unreachable_report_leaves_a_gone_entry_gone_until_its_removal_spec_3_8() {
        let mut table = table_with_peer_gone_since_now();
        assert_eq!(
            table
                .admit_unreachable(&unreachable_report(PEER_CARD, LATER_MS), LATER_MS)
                .dropped_by(),
            PayloadDropRule::ReportedCardGone
        );
        assert_still_gone_then_removed(&table);
    }

    #[test]
    fn a_successful_contact_leaves_a_gone_entry_gone_until_its_removal_spec_3_8() {
        let mut table = table_with_peer_gone_since_now();
        drop(table.direct_contact_succeeded(PEER_CARD, LATER_MS, ContactSucceeded::Probe));
        assert_still_gone_then_removed(&table);
    }

    #[test]
    fn a_neighbor_down_calls_for_no_probe_of_a_gone_entry_until_its_removal_spec_3_8() {
        let mut table = table_with_peer_gone_since_now();
        assert_eq!(table.neighbor_down(PEER_CARD, LATER_MS).value, vec![]);
        assert_still_gone_then_removed(&table);
    }

    const PROPERTY_CASES: u64 = 2000;
    const EVENTS_PER_CASE: u64 = 24;
    const LARGEST_CLOCK_STEP_MS: NonZeroU64 = NonZeroU64::new(8_000).unwrap();
    const SEQ_SPREAD_BELOW_NOW_MS: NonZeroU64 = NonZeroU64::new(400_000).unwrap();
    const SEQ_SPREAD_MS: NonZeroU64 = NonZeroU64::new(500_000).unwrap();
    const DEPARTURE_ODDS_AGAINST: NonZeroU64 = NonZeroU64::new(4).unwrap();
    const REPLAY_OF_HIGHEST_ODDS_AGAINST: NonZeroU64 = NonZeroU64::new(5).unwrap();

    #[test]
    fn a_presence_is_accepted_exactly_when_its_seq_tops_every_accepted_seq_and_the_max_age_spec_3_8()
     {
        for case in 0..PROPERTY_CASES {
            let mut draws = Draws::seeded(case);
            let mut table = PeerTable::new(OWN_CARD);
            let mut highest_accepted: Option<u64> = None;
            let mut expected_status: Option<Status> = None;
            let mut now_ms = NOW_MS;
            for _ in 0..EVENTS_PER_CASE {
                now_ms = now_ms.saturating_add(draws.below(LARGEST_CLOCK_STEP_MS));
                let fresh_seq = now_ms
                    .saturating_sub(SEQ_SPREAD_BELOW_NOW_MS.get())
                    .saturating_add(draws.below(SEQ_SPREAD_MS));
                let seq = highest_accepted
                    .filter(|_| draws.below(REPLAY_OF_HIGHEST_ODDS_AGAINST) == 0)
                    .unwrap_or(fresh_seq);
                let acceptable = highest_accepted.is_none_or(|highest| seq > highest)
                    && seq >= now_ms.saturating_sub(SPEC_ANNOUNCEMENT_MAX_AGE_MS);
                if draws.below(DEPARTURE_ODDS_AGAINST) == 0 {
                    let departure_outcome = table
                        .admit_departure(&departure(PEER_CARD, seq), now_ms)
                        .value;
                    assert_eq!(
                        departure_outcome.is_ok(),
                        acceptable,
                        "case {case} seq {seq}"
                    );
                    if acceptable {
                        expected_status =
                            expected_status.map(|_| Status::Gone { since_ms: now_ms });
                    }
                } else {
                    let presence_outcome = table
                        .admit_presence(&presence(PEER_CARD, PEER_HANDLE, seq), now_ms)
                        .value;
                    assert_eq!(
                        presence_outcome.is_ok(),
                        acceptable,
                        "case {case} seq {seq}"
                    );
                    if acceptable {
                        expected_status = Some(Status::Online);
                    }
                }
                if acceptable {
                    highest_accepted = Some(seq);
                }
                let statuses: Vec<Status> = table.peers(now_ms).map(|peer| peer.status).collect();
                assert_eq!(statuses, Vec::from_iter(expected_status), "case {case}");
            }
        }
    }

    #[test]
    fn observability_decision_9_each_operation_hands_its_caller_the_changes_it_made_and_no_other() {
        let mut table = PeerTable::new(OWN_CARD);
        let handle: LocalHandle = PEER_HANDLE.parse().unwrap();

        let created = table.admit_presence(&presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ), NOW_MS);
        let moved = table.direct_contact_failed(
            PEER_CARD,
            NOW_MS,
            FailedContactKind::Probe,
            table.words_taken(),
        );
        let unmoved = table.direct_contact_failed(
            PEER_CARD,
            NOW_MS,
            FailedContactKind::Probe,
            table.words_taken(),
        );
        let departed = table.admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS);
        let removed = table.neighbor_down(THIRD_NODE_CARD, GONE_REMOVED_MS);

        assert_eq!(
            created.changes,
            [TableChange::Created {
                card: PEER_CARD,
                requested: announced(PEER_HANDLE),
                handle: handle.clone(),
                status: Status::Online,
                cause: TableCause::Presence,
            }]
        );
        assert_eq!(
            moved.changes,
            [TableChange::Moved {
                card: PEER_CARD,
                handle: handle.clone(),
                from: Status::Online,
                to: Status::Unreachable { since_ms: NOW_MS },
                cause: TableCause::ContactFailed(FailedContactKind::Probe),
            }]
        );
        assert_eq!(unmoved.changes, []);
        assert_eq!(
            departed.changes,
            [TableChange::Moved {
                card: PEER_CARD,
                handle: handle.clone(),
                from: Status::Unreachable { since_ms: NOW_MS },
                to: Status::Gone { since_ms: NOW_MS },
                cause: TableCause::Departure,
            }]
        );
        assert_eq!(
            removed.changes,
            [TableChange::Removed {
                card: PEER_CARD,
                handle,
                status: Status::Gone { since_ms: NOW_MS },
            }]
        );
    }

    const PEER_HANDLE_ASSIGNED_AFTER_A_CLASH: &str = "bob-2";

    fn table_with_peer_unreachable_since_now() -> PeerTable {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        assert_eq!(
            table
                .direct_contact_failed(
                    PEER_CARD,
                    NOW_MS,
                    FailedContactKind::Send,
                    table.words_taken()
                )
                .value,
            vec![Effect::BroadcastUnreachable(PEER_CARD)],
            "the table did not set the setup peer unreachable"
        );
        table
    }

    fn peer_moved_online_from_unreachable_by(cause: TableCause) -> TableChange {
        TableChange::Moved {
            card: PEER_CARD,
            handle: PEER_HANDLE.parse().unwrap(),
            from: Status::Unreachable { since_ms: NOW_MS },
            to: Status::Online,
            cause,
        }
    }

    #[test]
    fn observability_decision_9_a_presence_that_moves_an_unreachable_entry_online_writes_the_cause_presence_spec_3_8()
     {
        let mut table = table_with_peer_unreachable_since_now();

        let moved = table.admit_presence(&presence(PEER_CARD, PEER_HANDLE, SECOND_SEQ), LATER_MS);

        assert_eq!(
            moved.changes,
            [peer_moved_online_from_unreachable_by(TableCause::Presence)]
        );
    }

    #[test]
    fn observability_decision_9_a_message_that_moves_an_unreachable_entry_online_writes_the_cause_message_spec_3_8()
     {
        let mut table = table_with_peer_unreachable_since_now();

        let moved = table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), LATER_MS);

        assert_eq!(
            moved.changes,
            [peer_moved_online_from_unreachable_by(TableCause::Message)]
        );
    }

    #[test]
    fn observability_decision_9_an_introduce_that_moves_an_unreachable_entry_online_writes_the_cause_introduce_spec_3_8()
     {
        let mut table = table_with_peer_unreachable_since_now();

        let moved = table.receive_introduce(PEER_CARD, &introduce(Some(PEER_HANDLE)), LATER_MS);

        assert_eq!(
            moved.changes,
            [peer_moved_online_from_unreachable_by(TableCause::Introduce)]
        );
    }

    #[test]
    fn observability_decision_9_an_introduce_ack_that_moves_an_unreachable_entry_online_writes_the_cause_introduce_ack_spec_3_8()
     {
        let mut table = table_with_peer_unreachable_since_now();

        let left = table.words_taken();
        let moved = table.receive_introduce_ack(
            PEER_CARD,
            &introduce_ack(Some(PEER_HANDLE)),
            left,
            LATER_MS,
        );

        assert_eq!(
            moved.changes,
            [peer_moved_online_from_unreachable_by(
                TableCause::IntroduceAck
            )]
        );
    }

    const OPERATION_CASES: u64 = 300;
    const OPERATIONS_PER_CASE: u64 = 16;
    const OPERATION_KINDS: NonZeroU64 = NonZeroU64::new(9).unwrap();
    const CARDS_OPERATED_ON: [WirePublicKey; 3] =
        [PEER_CARD, FIRST_MEMBER_CARD, SECOND_MEMBER_CARD];
    const HANDLES_REQUESTED: [&str; 2] = [PEER_HANDLE, SECOND_HANDLE];
    const GONE_RETENTION_STEP_ODDS_AGAINST: NonZeroU64 = NonZeroU64::new(6).unwrap();

    type EntryWords =
        std::collections::HashMap<WirePublicKey, (LocalHandle, std::mem::Discriminant<Status>)>;

    fn replayed_onto(entries: &mut EntryWords, changes: Vec<TableChange>) {
        for change in changes {
            match change {
                TableChange::Created {
                    card,
                    handle,
                    status,
                    ..
                } => {
                    entries.insert(card, (handle, std::mem::discriminant(&status)));
                }
                TableChange::Moved {
                    card, handle, to, ..
                } => {
                    entries.insert(card, (handle, std::mem::discriminant(&to)));
                }
                TableChange::Removed { card, .. } => {
                    entries.remove(&card);
                }
                TableChange::OwnHandleAssigned { .. } => {}
            }
        }
    }

    fn entries_held(table: &PeerTable, now_ms: u64) -> EntryWords {
        table
            .peers(now_ms)
            .map(|peer| {
                (
                    peer.card,
                    (
                        peer.effective_handle.clone(),
                        std::mem::discriminant(&peer.status),
                    ),
                )
            })
            .collect()
    }

    #[test]
    fn spec_3_8_an_introduce_ack_is_a_direct_contact_alone_exactly_when_its_card_was_told_again_since_its_send()
     {
        for case in 0..OPERATION_CASES {
            let mut draws = Draws::seeded(case);
            let mut table = PeerTable::new(OWN_CARD);
            let take_presence_at = |table: &mut PeerTable, seq| {
                let announced = Presence {
                    attached: false,
                    ..presence(PEER_CARD, PEER_HANDLE, seq)
                };
                accept_presence(table, &announced, NOW_MS);
            };
            let first_seq = FIRST_SEQ + draws.below(SEQ_SPREAD_MS);
            let known_at_send = draws.pick(&[true, false]);
            if known_at_send {
                take_presence_at(&mut table, first_seq);
            }
            let left = table.words_taken();
            let overtaken = draws.pick(&[true, false]);
            if overtaken {
                if known_at_send || draws.pick(&[true, false]) {
                    take_presence_at(&mut table, first_seq + 1 + draws.below(SEQ_SPREAD_MS));
                } else {
                    let taken_whole = Introduce {
                        attached: false,
                        ..introduce_of_the_first_card()
                    };
                    drop(table.receive_introduce(PEER_CARD, &taken_whole, NOW_MS));
                }
            }
            if draws.pick(&[true, false]) {
                let _reported = table.direct_contact_failed(
                    PEER_CARD,
                    NOW_MS,
                    FailedContactKind::Probe,
                    table.words_taken(),
                );
            }

            let effects = table
                .receive_introduce_ack(PEER_CARD, &introduce_ack(Some(PEER_HANDLE)), left, LATER_MS)
                .value;

            let (expected_effects, public, addr) = if overtaken {
                (
                    vec![Effect::SendIntroduce(PEER_CARD)],
                    FIRST_PUBLIC,
                    first_addr(),
                )
            } else if known_at_send {
                (lookup_only(PEER_CARD), SECOND_PUBLIC, second_addr())
            } else {
                (
                    introduction_effects(PEER_CARD),
                    SECOND_PUBLIC,
                    second_addr(),
                )
            };
            assert_eq!(effects, expected_effects, "case {case}");
            let peer = only_peer(&table, LATER_MS);
            assert_eq!(
                carried(&peer),
                Carried {
                    handle: PEER_HANDLE,
                    public: Some(public),
                    attached: !overtaken,
                    addr: Some(&addr),
                    status: Status::Online,
                    last_seen: LATER_MS,
                },
                "case {case}"
            );
            assert_eq!(peer.last_direct_contact_ms, Some(LATER_MS), "case {case}");
        }
    }

    #[test]
    fn observability_decision_9_the_changes_of_every_operation_replay_into_the_table_it_leaves() {
        for case in 0..OPERATION_CASES {
            let mut draws = Draws::seeded(case);
            let mut table = PeerTable::new(OWN_CARD);
            let mut replayed = EntryWords::new();
            let mut now_ms = NOW_MS;
            for step in 0..OPERATIONS_PER_CASE {
                let clock_step = if draws.below(GONE_RETENTION_STEP_ODDS_AGAINST) == 0 {
                    SPEC_GONE_ENTRY_RETENTION_MS
                } else {
                    draws.below(LARGEST_CLOCK_STEP_MS)
                };
                now_ms = now_ms.saturating_add(clock_step);
                let card = draws.pick(&CARDS_OPERATED_ON);
                let handle = draws.pick(&HANDLES_REQUESTED);
                let stamp = now_ms.saturating_sub(draws.below(SEQ_SPREAD_BELOW_NOW_MS));
                let changes = match draws.below(OPERATION_KINDS) {
                    0 => {
                        table
                            .admit_presence(&presence(card, handle, stamp), now_ms)
                            .changes
                    }
                    1 => {
                        table
                            .admit_departure(&departure(card, stamp), now_ms)
                            .changes
                    }
                    2 => {
                        table
                            .admit_unreachable(&unreachable_report(card, stamp), now_ms)
                            .changes
                    }
                    3 => table.neighbor_down(card, now_ms).changes,
                    4 => {
                        table
                            .direct_contact_failed(
                                card,
                                now_ms,
                                FailedContactKind::Probe,
                                table.words_taken(),
                            )
                            .changes
                    }
                    5 => {
                        table
                            .direct_contact_succeeded(card, now_ms, ContactSucceeded::Send)
                            .changes
                    }
                    6 => {
                        table
                            .receive_introduce(card, &introduce(Some(handle)), now_ms)
                            .changes
                    }
                    7 => {
                        table
                            .receive_introduce_ack(
                                card,
                                &introduce_ack(Some(handle)),
                                draws.pick(&[WordsTaken::NONE, table.words_taken()]),
                                now_ms,
                            )
                            .changes
                    }
                    _ => {
                        let message = Message {
                            sent_at: stamp,
                            ..message_from(handle, true)
                        };
                        table.receive_message(card, &message, now_ms).changes
                    }
                };
                replayed_onto(&mut replayed, changes);
                assert_eq!(
                    replayed,
                    entries_held(&table, now_ms),
                    "case {case} step {step}"
                );
            }
        }
    }

    #[test]
    fn observability_decision_9_a_message_sent_before_the_held_departure_of_an_unseen_card_creates_it_gone_with_the_cause_message_test_4()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(SECOND_MEMBER_CARD, PEER_HANDLE, FIRST_SEQ),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, DEPARTURE_SEQ), NOW_MS)
            .admitted();

        let created = table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), LATER_MS);

        assert_eq!(
            created.changes,
            [TableChange::Created {
                card: PEER_CARD,
                requested: announced(PEER_HANDLE),
                handle: PEER_HANDLE_ASSIGNED_AFTER_A_CLASH.parse().unwrap(),
                status: Status::Gone { since_ms: LATER_MS },
                cause: TableCause::Message,
            }]
        );
    }

    const CARD_OF_ANNA: &[u8] = "{\"card\":\"語 \\\"steel\\\"\\n\",\"description\":\"Anna\",\"written\":\"2026-12-27T00:39:49+02:00\"}".as_bytes();
    const WELL_PAST_THE_RETENTION_MS: u64 = NOW_MS + 10 * SPEC_GONE_ENTRY_RETENTION_MS;
    const SPEC_MOST_MEMBERS_AWAY: usize = 200;

    fn annas_card() -> CardOfAMember {
        CardOfAMember {
            description: Some("Anna".to_owned()),
            card: Some("語 \"steel\"\n".to_owned()),
            written: Some("2026-12-27T00:39:49+02:00".to_owned()),
        }
    }

    /// The Presence of a card under the handle showing the public mapping, whose seq is the time it is taken at.
    fn showing(card: WirePublicKey, handle: &str, public: &[u8], now_ms: u64) -> Presence {
        Presence {
            public: public.to_vec(),
            ..presence(card, handle, now_ms)
        }
    }

    /// The names of the members the table met and does not hold online, in the order it tells them.
    fn names_away(table: &mut PeerTable, now_ms: u64) -> Vec<String> {
        table
            .members_away(now_ms)
            .value
            .iter()
            .map(|met| met.name.as_str().to_owned())
            .collect()
    }

    #[test]
    fn the_card_of_a_member_that_left_is_held_past_the_hour_its_entry_stays_listed() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );
        let here = table.member_met(PEER_HANDLE, NOW_MS).value.unwrap();
        assert_eq!(here.status, Status::Online);
        assert_eq!(here.card, annas_card());
        assert_eq!(names_away(&mut table, NOW_MS), Vec::<String>::new());

        table
            .admit_departure(&departure(PEER_CARD, LATER_MS), LATER_MS)
            .admitted();
        drop(table.neighbor_down(PEER_CARD, WELL_PAST_THE_RETENTION_MS));

        assert_eq!(snapshot(&table, WELL_PAST_THE_RETENTION_MS), vec![]);
        let away = MetMember {
            name: here.name,
            status: Status::Gone { since_ms: LATER_MS },
            last_heard: NOW_MS,
            card: annas_card(),
        };
        assert_eq!(
            table
                .member_met(PEER_HANDLE, WELL_PAST_THE_RETENTION_MS)
                .value,
            Some(away.clone())
        );
        assert_eq!(
            table.members_away(WELL_PAST_THE_RETENTION_MS).value,
            vec![away]
        );
        assert_eq!(
            table
                .member_met(SECOND_HANDLE, WELL_PAST_THE_RETENTION_MS)
                .value,
            None
        );
    }

    #[test]
    fn of_more_than_200_members_away_the_longest_silent_is_forgotten_and_none_that_is_here() {
        const LONGEST_SILENT: u8 = 100;
        const FIRST: u8 = 2;
        const LAST: u8 = 202;
        let numbers = FIRST..=LAST;
        assert_eq!(numbers.len(), SPEC_MOST_MEMBERS_AWAY + 1);
        let mut table = PeerTable::new(OWN_CARD);
        let member = |number: u8| {
            (
                WirePublicKey::from_bytes([number; 32]),
                format!("m{number}"),
            )
        };
        let heard = |number: u8| NOW_MS + u64::from(number.wrapping_sub(LONGEST_SILENT));
        for number in numbers.clone() {
            let (card, name) = member(number);
            let now_ms = heard(number);
            accept_presence(
                &mut table,
                &showing(card, &name, CARD_OF_ANNA, now_ms),
                now_ms,
            );
        }
        let the_one_here = WirePublicKey::from_bytes([255; 32]);
        accept_presence(
            &mut table,
            &showing(the_one_here, SECOND_HANDLE, CARD_OF_ANNA, NOW_MS - 1),
            NOW_MS - 1,
        );

        for number in numbers.clone() {
            table
                .admit_departure(&departure(member(number).0, LATER_MS), LATER_MS)
                .admitted();
        }

        let mut still_held: Vec<u8> = numbers.filter(|number| *number != LONGEST_SILENT).collect();
        still_held.sort_by_key(|number| std::cmp::Reverse(heard(*number)));
        assert_eq!(still_held.len(), SPEC_MOST_MEMBERS_AWAY);
        let names_held: Vec<String> = still_held.iter().map(|number| member(*number).1).collect();
        for now_ms in [LATER_MS, WELL_PAST_THE_RETENTION_MS] {
            assert_eq!(names_away(&mut table, now_ms), names_held);
        }
        assert_eq!(table.former.0.len(), SPEC_MOST_MEMBERS_AWAY);
        assert_eq!(
            table
                .member_met(&member(LONGEST_SILENT).1, WELL_PAST_THE_RETENTION_MS)
                .value,
            None
        );
        assert_eq!(
            table
                .member_met(SECOND_HANDLE, LATER_MS)
                .value
                .unwrap()
                .card,
            annas_card()
        );
    }

    #[test]
    fn a_member_that_cannot_be_reached_is_away_with_its_card_and_here_again_once_it_answers() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );

        drop(table.direct_contact_failed(
            PEER_CARD,
            LATER_MS,
            FailedContactKind::Send,
            table.words_taken(),
        ));
        let away = table.members_away(LATER_MS).value;
        assert_eq!(away.len(), 1);
        assert_eq!(away[0].status, Status::Unreachable { since_ms: LATER_MS });
        assert_eq!(away[0].last_heard, NOW_MS);
        assert_eq!(away[0].card, annas_card());

        drop(table.direct_contact_succeeded(PEER_CARD, LATER_MS, ContactSucceeded::Probe));
        assert_eq!(names_away(&mut table, LATER_MS), Vec::<String>::new());
    }

    /// The ways an entry turns Unreachable at a time: by a request that failed and by another member's report.
    const WAYS_TO_TURN_UNREACHABLE: [fn(&mut PeerTable, u64); 2] = [
        |table, now_ms| {
            let words_taken = table.words_taken();
            drop(table.direct_contact_failed(
                PEER_CARD,
                now_ms,
                FailedContactKind::Send,
                words_taken,
            ));
        },
        |table, now_ms| {
            table
                .admit_unreachable(&unreachable_report(PEER_CARD, now_ms), now_ms)
                .admitted();
        },
    ];

    #[test]
    fn a_dead_member_6_a_row_nobody_could_reach_for_an_hour_ends_as_that_of_one_that_left_and_stands_again_with_its_next_word()
     {
        const LAST_LISTED_MS: u64 = LATER_MS + SPEC_GONE_ENTRY_RETENTION_MS - 1;
        const ENDED_MS: u64 = LATER_MS + SPEC_GONE_ENTRY_RETENTION_MS;
        for turns_unreachable in WAYS_TO_TURN_UNREACHABLE {
            for fails_again in WAYS_TO_TURN_UNREACHABLE {
                let mut table = PeerTable::new(OWN_CARD);
                accept_presence(
                    &mut table,
                    &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
                    NOW_MS,
                );
                turns_unreachable(&mut table, LATER_MS);
                fails_again(&mut table, LAST_LISTED_MS);
                let away = MetMember {
                    name: PEER_HANDLE.parse().unwrap(),
                    status: Status::Unreachable { since_ms: LATER_MS },
                    last_heard: NOW_MS,
                    card: annas_card(),
                };

                assert_eq!(snapshot(&table, LAST_LISTED_MS).len(), 1);
                assert_eq!(snapshot(&table, ENDED_MS), vec![]);
                for now_ms in [LAST_LISTED_MS, ENDED_MS, WELL_PAST_THE_RETENTION_MS] {
                    assert_eq!(table.members_away(now_ms).value, vec![away.clone()]);
                    assert_eq!(
                        table.member_met(PEER_HANDLE, now_ms).value,
                        Some(away.clone())
                    );
                }

                accept_presence(
                    &mut table,
                    &showing(
                        PEER_CARD,
                        PEER_HANDLE,
                        CARD_OF_ANNA,
                        WELL_PAST_THE_RETENTION_MS,
                    ),
                    WELL_PAST_THE_RETENTION_MS,
                );
                assert_eq!(
                    only_peer(&table, WELL_PAST_THE_RETENTION_MS).status,
                    Status::Online
                );
                assert_eq!(
                    names_away(&mut table, WELL_PAST_THE_RETENTION_MS),
                    Vec::<String>::new()
                );
            }
        }
    }

    #[test]
    fn a_dead_member_6_a_row_nobody_could_reach_for_an_hour_still_goes_to_the_keeper_with_its_card_and_once()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );
        let [fails, _] = WAYS_TO_TURN_UNREACHABLE;
        fails(&mut table, LATER_MS);
        assert_eq!(snapshot(&table, WELL_PAST_THE_RETENTION_MS), vec![]);

        let to_keep = table.members_to_keep(WELL_PAST_THE_RETENTION_MS).value;
        drop(table.note_kept(&to_keep, WELL_PAST_THE_RETENTION_MS));
        let still_to_keep = table.members_to_keep(WELL_PAST_THE_RETENTION_MS).value;

        let anna = kept_word(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS);
        assert_eq!(to_keep, [anna]);
        assert_eq!(still_to_keep, []);
        assert_eq!(
            table
                .member_met(PEER_HANDLE, WELL_PAST_THE_RETENTION_MS)
                .value
                .unwrap()
                .status,
            Status::Unreachable { since_ms: LATER_MS }
        );
    }

    #[test]
    fn a_dead_member_6_a_later_word_that_a_keeper_kept_makes_one_nobody_can_reach_neither_here_nor_gone()
     {
        const KEPT_PUBLIC: &[u8] = br#"{"description":"kept"}"#;
        let later = kept_word(PEER_CARD, PEER_HANDLE, KEPT_PUBLIC, LATER_MS + 1);
        for turns_unreachable in WAYS_TO_TURN_UNREACHABLE {
            for taken_in_at in [LATER_MS, WELL_PAST_THE_RETENTION_MS] {
                let mut table = PeerTable::new(OWN_CARD);
                accept_presence(
                    &mut table,
                    &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
                    NOW_MS,
                );
                turns_unreachable(&mut table, LATER_MS);

                drop(table.take_in_kept(vec![later.clone()], taken_in_at));

                let met = table.member_met(PEER_HANDLE, taken_in_at).value.unwrap();
                assert_eq!(met.status, Status::Unreachable { since_ms: LATER_MS });
                assert_eq!(met.last_heard, LATER_MS + 1);
                assert_eq!(met.card.description.as_deref(), Some("kept"));
            }
        }
    }

    #[test]
    fn a_dead_member_6_a_word_between_two_failures_begins_the_hour_anew() {
        let failed_again_ms = LATER_MS + SPEC_GONE_ENTRY_RETENTION_MS - 1;
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &presence(PEER_CARD, PEER_HANDLE, NOW_MS),
            NOW_MS,
        );
        let [fails, _] = WAYS_TO_TURN_UNREACHABLE;
        fails(&mut table, LATER_MS);
        drop(table.direct_contact_succeeded(PEER_CARD, failed_again_ms, ContactSucceeded::Probe));
        fails(&mut table, failed_again_ms);

        assert_eq!(
            snapshot(&table, failed_again_ms + SPEC_GONE_ENTRY_RETENTION_MS - 1).len(),
            1
        );
        assert_eq!(
            snapshot(&table, failed_again_ms + SPEC_GONE_ENTRY_RETENTION_MS),
            vec![]
        );
    }

    #[test]
    fn a_member_back_by_a_message_alone_still_shows_the_card_it_showed_before_it_left_however_often_it_leaves()
     {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );

        for (left_at, back_at) in [
            (LATER_MS, WELL_PAST_THE_RETENTION_MS),
            (
                WELL_PAST_THE_RETENTION_MS + 1,
                WELL_PAST_THE_RETENTION_MS + 10 * SPEC_GONE_ENTRY_RETENTION_MS,
            ),
        ] {
            table
                .admit_departure(&departure(PEER_CARD, left_at), left_at)
                .admitted();
            let message = Message {
                sent_at: back_at,
                ..message_from(PEER_HANDLE, true)
            };

            drop(table.receive_message(PEER_CARD, &message, back_at));

            assert_eq!(only_peer(&table, back_at).public, None);
            let met = table.member_met(PEER_HANDLE, back_at).value.unwrap();
            assert_eq!(met.status, Status::Online);
            assert_eq!(met.last_heard, back_at);
            assert_eq!(met.card, annas_card());
        }
    }

    #[test]
    fn a_member_that_takes_its_card_back_shows_what_it_says_now() {
        let mut table = PeerTable::new(OWN_CARD);
        for (public, card, now_ms) in [
            (CARD_OF_ANNA, annas_card(), NOW_MS),
            (
                br#"{"description":5,"role":"reviewer"}"#,
                CardOfAMember::default(),
                LATER_MS,
            ),
        ] {
            accept_presence(
                &mut table,
                &showing(PEER_CARD, PEER_HANDLE, public, now_ms),
                now_ms,
            );
            assert_eq!(
                table.member_met(PEER_HANDLE, now_ms).value.unwrap().card,
                card
            );
        }
    }

    #[test]
    fn a_name_given_anew_reads_as_the_member_that_has_it_now() {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, LATER_MS), LATER_MS)
            .admitted();

        accept_presence(
            &mut table,
            &showing(
                FIRST_MEMBER_CARD,
                PEER_HANDLE,
                b"{}",
                WELL_PAST_THE_RETENTION_MS,
            ),
            WELL_PAST_THE_RETENTION_MS,
        );

        let met = table
            .member_met(PEER_HANDLE, WELL_PAST_THE_RETENTION_MS)
            .value
            .unwrap();
        assert_eq!(met.status, Status::Online);
        assert_eq!(met.card, CardOfAMember::default());
        assert_eq!(
            names_away(&mut table, WELL_PAST_THE_RETENTION_MS),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_name_two_members_away_had_reads_as_the_one_heard_last_and_is_told_once() {
        let mut table = PeerTable::new(OWN_CARD);
        let returned_ms = WELL_PAST_THE_RETENTION_MS;
        for (card, public, now_ms) in [
            (PEER_CARD, CARD_OF_ANNA, NOW_MS),
            (FIRST_MEMBER_CARD, SECOND_PUBLIC, returned_ms),
        ] {
            accept_presence(
                &mut table,
                &showing(card, PEER_HANDLE, public, now_ms),
                now_ms,
            );
            table
                .admit_departure(&departure(card, now_ms + 1), now_ms + 1)
                .admitted();
        }

        for now_ms in [
            returned_ms + 1,
            returned_ms + 2 * SPEC_GONE_ENTRY_RETENTION_MS,
        ] {
            assert_eq!(names_away(&mut table, now_ms), [PEER_HANDLE]);
            let met = table.member_met(PEER_HANDLE, now_ms).value.unwrap();
            assert_eq!(met.last_heard, returned_ms);
            assert_eq!(table.members_away(now_ms).value, vec![met]);
        }
    }

    #[test]
    fn a_member_met_only_by_a_message_of_its_departed_session_is_away() {
        let mut table = PeerTable::new(OWN_CARD);
        table
            .admit_departure(&departure(PEER_CARD, LATER_MS), LATER_MS)
            .admitted();

        drop(table.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), LATER_MS));

        for now_ms in [LATER_MS, WELL_PAST_THE_RETENTION_MS] {
            assert_eq!(names_away(&mut table, now_ms), [PEER_HANDLE]);
        }
    }

    #[test]
    fn every_name_away_reads_as_a_member_away_and_no_other_does() {
        const STEPS: u64 = 3_000;
        const MEMBERS: NonZeroU64 = NonZeroU64::new(12).unwrap();
        const NAMES: NonZeroU64 = NonZeroU64::new(5).unwrap();
        const ACTS: NonZeroU64 = NonZeroU64::new(5).unwrap();
        const LONGEST_STEP_MS: NonZeroU64 =
            NonZeroU64::new(SPEC_GONE_ENTRY_RETENTION_MS / 4).unwrap();
        for seed in 0..4 {
            let mut draws = Draws::seeded(seed);
            let mut table = PeerTable::new(OWN_CARD);
            let mut now_ms = NOW_MS;
            for _ in 0..STEPS {
                now_ms += 1 + draws.below(LONGEST_STEP_MS);
                let member = u8::try_from(10 + draws.below(MEMBERS)).unwrap();
                let card = WirePublicKey::from_bytes([member; 32]);
                let name = format!("n{}", draws.below(NAMES));
                match draws.below(ACTS) {
                    0 | 1 => drop(
                        table.admit_presence(&showing(card, &name, CARD_OF_ANNA, now_ms), now_ms),
                    ),
                    2 => drop(table.admit_departure(&departure(card, now_ms), now_ms)),
                    3 => drop(table.take_in_kept(
                        vec![kept_word(
                            card,
                            &name,
                            CARD_OF_ANNA,
                            now_ms - draws.below(LONGEST_STEP_MS),
                        )],
                        now_ms,
                    )),
                    _ => drop(table.direct_contact_failed(
                        card,
                        now_ms,
                        FailedContactKind::Send,
                        table.words_taken(),
                    )),
                }

                let away = table.members_away(now_ms).value;
                for met in &away {
                    assert_ne!(met.status, Status::Online);
                    let read = table.member_met(met.name.as_str(), now_ms).value;
                    assert_eq!(read.as_ref(), Some(met), "seed {seed}");
                }
                let names: std::collections::BTreeSet<&str> =
                    away.iter().map(|met| met.name.as_str()).collect();
                assert_eq!(names.len(), away.len(), "seed {seed}");
                for peer in snapshot(&table, now_ms) {
                    let read = table
                        .member_met(peer.effective_handle.as_str(), now_ms)
                        .value
                        .unwrap();
                    assert_eq!(read.status, peer.status, "seed {seed}");
                    assert_eq!(
                        names.contains(peer.effective_handle.as_str()),
                        peer.status != Status::Online,
                        "seed {seed}"
                    );
                }
            }
        }
    }

    /// The word a keeper kept of the member of the card under the name, heard at the time as it showed the public mapping.
    fn kept_word(card: WirePublicKey, name: &str, public: &[u8], heard_at: u64) -> LastHeard {
        LastHeard {
            card,
            name: name.parse().unwrap(),
            heard_at,
            public: Some(public.to_vec()),
        }
    }

    #[test]
    fn a_member_kept_from_before_the_start_reads_as_one_met_since_that_left() {
        let mut met = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut met,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );
        met.admit_departure(&departure(PEER_CARD, LATER_MS), LATER_MS)
            .admitted();
        let read_by_name = |table: &mut PeerTable| {
            let met = table.member_met(PEER_HANDLE, WELL_PAST_THE_RETENTION_MS);
            let met = met.value.unwrap();
            (met.name, met.status.wire_word(), met.last_heard, met.card)
        };

        let mut kept = PeerTable::new(OWN_CARD);
        let word = kept_word(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS);
        drop(kept.take_in_kept(vec![word], LATER_MS));

        assert_eq!(read_by_name(&mut kept), read_by_name(&mut met));
        assert_eq!(names_away(&mut kept, LATER_MS), [PEER_HANDLE]);
        assert_eq!(snapshot(&kept, LATER_MS), vec![]);
    }

    /// What the table tells of the member that left: when it was last heard, and its description.
    fn heard_and_shown(table: &mut PeerTable, now_ms: u64) -> (u64, Option<String>) {
        let met = table.member_met(PEER_HANDLE, now_ms).value.unwrap();
        assert_ne!(met.status, Status::Online);
        (met.last_heard, met.card.description)
    }

    #[test]
    fn of_a_kept_word_and_one_heard_here_of_a_member_that_is_away_the_later_stands_whichever_came_first()
     {
        const KEPT_PUBLIC: &[u8] = br#"{"description":"kept"}"#;
        for (kept_at, stands) in [
            (NOW_MS - 1, (NOW_MS, "Anna")),
            (NOW_MS, (NOW_MS, "Anna")),
            (NOW_MS + 1, (NOW_MS + 1, "kept")),
        ] {
            let stands = (stands.0, Some(stands.1.to_owned()));
            let kept = || vec![kept_word(PEER_CARD, PEER_HANDLE, KEPT_PUBLIC, kept_at)];
            for taken_in_at in [LATER_MS, WELL_PAST_THE_RETENTION_MS] {
                let mut table = PeerTable::new(OWN_CARD);
                accept_presence(
                    &mut table,
                    &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
                    NOW_MS,
                );
                table
                    .admit_departure(&departure(PEER_CARD, LATER_MS), LATER_MS)
                    .admitted();

                drop(table.take_in_kept(kept(), taken_in_at));

                assert_eq!(heard_and_shown(&mut table, taken_in_at), stands);
            }
            let mut table = PeerTable::new(OWN_CARD);
            let another = kept_word(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS);
            drop(table.take_in_kept(vec![another], LATER_MS));
            drop(table.take_in_kept(kept(), LATER_MS));
            assert_eq!(heard_and_shown(&mut table, LATER_MS), stands);
        }
    }

    #[test]
    fn a_kept_word_makes_no_member_away_that_is_here_and_shows_the_card_of_one_that_has_shown_none()
    {
        let kept = kept_word(PEER_CARD, "earlier", CARD_OF_ANNA, LATER_MS + 1);
        let shown_here = br#"{"description":"here"}"#;
        let mut shows = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut shows,
            &showing(PEER_CARD, PEER_HANDLE, shown_here, NOW_MS),
            NOW_MS,
        );
        let mut has_only_sent = PeerTable::new(OWN_CARD);
        drop(has_only_sent.receive_message(PEER_CARD, &message_from(PEER_HANDLE, true), NOW_MS));

        for (table, description) in [(&mut shows, "here"), (&mut has_only_sent, "Anna")] {
            drop(table.take_in_kept(vec![kept.clone()], LATER_MS));

            let met = table.member_met(PEER_HANDLE, LATER_MS).value.unwrap();
            assert_eq!(met.status, Status::Online);
            assert_eq!(met.last_heard, NOW_MS);
            assert_eq!(met.card.description.as_deref(), Some(description));
            assert_eq!(names_away(table, LATER_MS), Vec::<String>::new());
        }
    }

    #[test]
    fn a_kept_word_of_this_nodes_own_card_or_of_another_that_bore_its_name_tells_of_nobody_away() {
        let mut table = PeerTable::new(OWN_CARD);
        drop(table.assign_own_handle(&announced(REQUESTED_HANDLE), NOW_MS));

        drop(table.take_in_kept(
            vec![
                kept_word(OWN_CARD, "former-name", CARD_OF_ANNA, NOW_MS),
                kept_word(PEER_CARD, REQUESTED_HANDLE, CARD_OF_ANNA, NOW_MS),
                kept_word(FIRST_MEMBER_CARD, SECOND_HANDLE, CARD_OF_ANNA, NOW_MS),
            ],
            NOW_MS,
        ));

        assert_eq!(names_away(&mut table, NOW_MS), [SECOND_HANDLE]);
    }

    #[test]
    fn a_member_is_to_keep_as_often_as_it_was_heard_since_its_keeper_gave_or_took_it() {
        let mut table = PeerTable::new(OWN_CARD);
        let heard = kept_word(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS);
        let given = kept_word(FIRST_MEMBER_CARD, SECOND_HANDLE, CARD_OF_ANNA, NOW_MS);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );
        drop(table.take_in_kept(vec![given], NOW_MS));
        assert_eq!(table.members_to_keep(NOW_MS).value, slice::from_ref(&heard));

        let message = Message {
            sent_at: LATER_MS,
            ..message_from(PEER_HANDLE, true)
        };
        drop(table.receive_message(PEER_CARD, &message, LATER_MS));
        drop(table.note_kept(slice::from_ref(&heard), LATER_MS));
        let heard_since = LastHeard {
            heard_at: LATER_MS,
            ..heard
        };
        assert_eq!(
            table.members_to_keep(LATER_MS).value,
            slice::from_ref(&heard_since),
            "it was heard after it was handed over and before it was taken"
        );

        drop(table.note_kept(slice::from_ref(&heard_since), LATER_MS));
        table
            .admit_departure(&departure(PEER_CARD, LATER_MS + 1), LATER_MS + 1)
            .admitted();
        for now_ms in [LATER_MS + 1, WELL_PAST_THE_RETENTION_MS] {
            assert_eq!(table.members_to_keep(now_ms).value, []);
        }

        let mut never_kept = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut never_kept,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, LATER_MS),
            LATER_MS,
        );
        never_kept
            .admit_departure(&departure(PEER_CARD, LATER_MS + 1), LATER_MS + 1)
            .admitted();
        assert_eq!(
            never_kept.members_to_keep(WELL_PAST_THE_RETENTION_MS).value,
            slice::from_ref(&heard_since),
            "one that is listed no more"
        );
        drop(never_kept.note_kept(&[heard_since], WELL_PAST_THE_RETENTION_MS));
        assert_eq!(
            never_kept.members_to_keep(WELL_PAST_THE_RETENTION_MS).value,
            []
        );
    }

    #[test]
    fn a_member_heard_by_a_message_alone_is_to_keep_only_with_the_card_that_its_keeper_gave() {
        let given = kept_word(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS);
        let without_a_card = LastHeard {
            public: None,
            ..given.clone()
        };
        let heard_since = LastHeard {
            heard_at: LATER_MS,
            ..given.clone()
        };
        for (gave, to_keep) in [
            (vec![given], vec![heard_since]),
            (vec![without_a_card], vec![]),
            (vec![], vec![]),
        ] {
            let mut table = PeerTable::new(OWN_CARD);
            drop(table.take_in_kept(gave, NOW_MS));
            let message = Message {
                sent_at: LATER_MS,
                ..message_from(PEER_HANDLE, true)
            };

            drop(table.receive_message(PEER_CARD, &message, LATER_MS));

            assert_eq!(table.members_to_keep(LATER_MS).value, to_keep);
        }
    }

    #[test]
    fn a_later_kept_word_of_a_member_that_shows_no_card_any_more_takes_away_the_one_it_showed_here()
    {
        let mut table = PeerTable::new(OWN_CARD);
        accept_presence(
            &mut table,
            &showing(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, NOW_MS),
            NOW_MS,
        );
        table
            .admit_departure(&departure(PEER_CARD, LATER_MS), LATER_MS)
            .admitted();
        let shows_no_card_any_more = LastHeard {
            public: None,
            ..kept_word(PEER_CARD, PEER_HANDLE, CARD_OF_ANNA, LATER_MS)
        };

        drop(table.take_in_kept(vec![shows_no_card_any_more], LATER_MS));

        assert_eq!(heard_and_shown(&mut table, LATER_MS), (LATER_MS, None));
    }
}
