//! Implementation of the HyParView membership protocol
//!
//! The implementation is based on [this paper][paper] by Joao Leitao, Jose Pereira, Luıs Rodrigues
//! and the [example implementation][impl] by Bartosz Sypytkowski
//!
//! [paper]: https://asc.di.fct.unl.pt/~jleitao/pdf/dsn07-leitao.pdf
//! [impl]: https://gist.github.com/Horusiath/84fac596101b197da0546d1697580d99

use std::collections::{HashMap, HashSet};

use derive_more::{From, Sub};
use n0_future::time::Duration;
use rand::{rngs::ThreadRng, Rng};
use serde::{Deserialize, Serialize};
use tracing::debug;

use super::{util::IndexSet, PeerData, PeerIdentity, PeerInfo, IO};

/// The longest wait before the peers that refused us are asked again.
const LONGEST_WAIT_AFTER_REFUSALS: Duration = Duration::from_secs(60);

/// The shortest wait before the peers that refused us are asked again, by whose end every request made before it has timed out.
fn first_wait_after_refusals(config: &Config) -> Duration {
    config.neighbor_request_timeout * 2
}

/// The longest wait for a peer to answer our last word to it, past which a dial that finds nobody has failed too.
const LONGEST_WAIT_FOR_AN_ANSWER: Duration = Duration::from_secs(60);

/// Input event for HyParView
#[derive(Debug)]
pub enum InEvent<PI> {
    /// A [`Message`] was received from a peer.
    RecvMessage(PI, Message<PI>),
    /// A timer has expired.
    TimerExpired(Timer<PI>),
    /// A peer was disconnected on the IO layer.
    PeerDisconnected(PI),
    /// A peer wrote a gossip message, as one does that lists us.
    ListedBy(PI),
    /// Send a join request to a peer.
    RequestJoin(PI),
    /// Update the peer data that is transmitted on join requests.
    UpdatePeerData(PeerData),
    /// Quit the swarm, informing peers about us leaving.
    Quit,
}

/// Output event for HyParView
#[derive(Debug)]
pub enum OutEvent<PI> {
    /// Ask the IO layer to send a [`Message`] to peer `PI`.
    SendMessage(PI, Message<PI>),
    /// Schedule a [`Timer`].
    ScheduleTimer(Duration, Timer<PI>),
    /// Emit an [`Event`] to the application.
    EmitEvent(Event<PI>),
    /// New [`PeerData`] was received for peer `PI`.
    PeerData(PI, PeerData),
}

/// Event emitted by the [`State`] to the application.
#[derive(Clone, Debug)]
pub enum Event<PI> {
    /// A peer was added to our set of active connections.
    NeighborUp(PI),
    /// A peer was removed from our set of active connections.
    NeighborDown(PI),
}

/// Kinds of timers HyParView needs to schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Timer<PI> {
    DoShuffle,
    AskRefusedPeersAgain,
    /// The peer has had its time to answer the word of that number.
    AnswerOverdue {
        peer: PI,
        number: u64,
    },
}

/// Messages that we can send and receive from peers within the topic.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum Message<PI> {
    /// Sent to a peer if you want to join the swarm
    Join(Option<PeerData>),
    /// When receiving Join, ForwardJoin is forwarded to the peer's ActiveView to introduce the
    /// new member.
    ForwardJoin(ForwardJoin<PI>),
    /// A shuffle request is sent occasionally to re-shuffle the PassiveView with contacts from
    /// other peers.
    Shuffle(Shuffle<PI>),
    /// Peers reply to [`Message::Shuffle`] requests with a random peers from their active and
    /// passive views.
    ShuffleReply(ShuffleReply<PI>),
    /// Request to add sender to an active view of recipient. If [`Neighbor::priority`] is
    /// [`Priority::High`], the request cannot be denied.
    Neighbor(Neighbor),
    /// Request to disconnect from a peer.
    /// If [`Disconnect::alive`] is true, the other peer is not shutting down, so it should be
    /// added to the passive set.
    Disconnect(Disconnect),
}

/// The time-to-live for this message.
///
/// Each time a message is forwarded, the `Ttl` is decreased by 1. If the `Ttl` reaches 0, it
/// should not be forwarded further.
#[derive(From, Sub, Eq, PartialEq, Clone, Debug, Copy, Serialize, Deserialize)]
pub struct Ttl(pub u16);
impl Ttl {
    pub fn expired(&self) -> bool {
        *self == Ttl(0)
    }
    pub fn next(&self) -> Ttl {
        Ttl(self.0.saturating_sub(1))
    }
}

/// A message informing other peers that a new peer joined the swarm for this topic.
///
/// Will be forwarded in a random walk until `ttl` reaches 0.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ForwardJoin<PI> {
    /// The peer that newly joined the swarm
    peer: PeerInfo<PI>,
    /// The time-to-live for this message
    ttl: Ttl,
}

/// Shuffle messages are sent occasionally to shuffle our passive view with peers from other peer's
/// active and passive views.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Shuffle<PI> {
    /// The peer that initiated the shuffle request.
    origin: PI,
    /// A random subset of the active and passive peers of the `origin` peer.
    nodes: Vec<PeerInfo<PI>>,
    /// The time-to-live for this message.
    ttl: Ttl,
}

/// Once a shuffle messages reaches a [`Ttl`] of 0, a peer replies with a `ShuffleReply`.
///
/// The reply is sent to the peer that initiated the shuffle and contains a subset of the active
/// and passive views of the peer at the end of the random walk.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ShuffleReply<PI> {
    /// A random subset of the active and passive peers of the peer sending the `ShuffleReply`.
    nodes: Vec<PeerInfo<PI>>,
}

/// The priority of a `Join` message
///
/// This is `High` if the sender does not have any active peers, and `Low` otherwise.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum Priority {
    /// High priority join that may not be denied.
    ///
    /// A peer may only send high priority joins if it doesn't have any active peers at the moment.
    High,
    /// Low priority join that can be denied.
    Low,
}

/// A neighbor message is sent after adding a peer to our active view to inform them that we are
/// now neighbors.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Neighbor {
    /// The priority of the `Join` or `ForwardJoin` message that triggered this neighbor request.
    priority: Priority,
    /// The user data of the peer sending this message.
    data: Option<PeerData>,
}

/// Message sent when leaving the swarm or closing down to inform peers about us being gone.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Disconnect {
    /// Whether we are actually shutting down or closing the connection only because our limits are
    /// reached.
    alive: bool,
    /// Obsolete field (kept in the struct to maintain wire compatibility).
    _respond: bool,
}

/// Configuration for the swarm membership layer
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Number of peers to which active connections are maintained
    pub active_view_capacity: usize,
    /// Number of peers for which contact information is remembered,
    /// but to which we are not actively connected to.
    pub passive_view_capacity: usize,
    /// Number of hops a `ForwardJoin` message is propagated until the new peer's info
    /// is added to a peer's active view.
    pub active_random_walk_length: Ttl,
    /// Number of hops a `ForwardJoin` message is propagated until the new peer's info
    /// is added to a peer's passive view.
    pub passive_random_walk_length: Ttl,
    /// Number of hops a `Shuffle` message is propagated until a peer replies to it.
    pub shuffle_random_walk_length: Ttl,
    /// Number of active peers to be included in a `Shuffle` request.
    pub shuffle_active_view_count: usize,
    /// Number of passive peers to be included in a `Shuffle` request.
    pub shuffle_passive_view_count: usize,
    /// Interval duration for shuffle requests
    pub shuffle_interval: Duration,
    /// Timeout after which a `Neighbor` request is considered failed
    pub neighbor_request_timeout: Duration,
}
impl Default for Config {
    /// Default values for the HyParView layer
    fn default() -> Self {
        Self {
            // From the paper (p9)
            active_view_capacity: 5,
            // From the paper (p9)
            passive_view_capacity: 30,
            // From the paper (p9)
            active_random_walk_length: Ttl(6),
            // From the paper (p9)
            passive_random_walk_length: Ttl(3),
            // From the paper (p9)
            shuffle_random_walk_length: Ttl(6),
            // From the paper (p9)
            shuffle_active_view_count: 3,
            // From the paper (p9)
            shuffle_passive_view_count: 4,
            // Wild guess
            shuffle_interval: Duration::from_secs(60),
            // Wild guess
            neighbor_request_timeout: Duration::from_millis(500),
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Stats {
    total_connections: usize,
}

/// What we last wrote to a peer of our standing with it, kept until the peer answers or has had its time to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastWord {
    /// We asked to join the swarm through the peer, which is no neighbor.
    Join,
    /// We asked the peer, which is no neighbor, to be one.
    Request {
        /// Whether we had just been told of its join, and did not pick it in a search.
        of_newcomer: bool,
    },
    /// We took the peer as a neighbor as it joined through us, and it is to answer that it took us too.
    Welcome,
    /// We told a neighbor, once more or because it asked, that it is one.
    Confirmation,
    /// We told the peer that it is no neighbor, and what it wrote before it read that may still come.
    Farewell {
        /// Whether its answer to our welcome is among that.
        answer_due: bool,
    },
}

/// A last word, and its number, which no other has within one stay in the topic.
#[derive(Debug)]
struct Written {
    word: LastWord,
    number: u64,
}

/// The state of the HyParView protocol
#[derive(Debug)]
pub struct State<PI, RG = ThreadRng> {
    /// Our peer identity
    me: PI,
    /// Our opaque user data to transmit to peers on join messages
    me_data: Option<PeerData>,
    /// The active view, i.e. peers we are connected to
    pub(crate) active_view: IndexSet<PI>,
    /// The passive view, i.e. peers we know about but are not connected to at the moment
    pub(crate) passive_view: IndexSet<PI>,
    /// Protocol configuration (cannot change at runtime)
    config: Config,
    /// Whether a shuffle timer is currently scheduled
    shuffle_scheduled: bool,
    /// Random number generator
    rng: RG,
    /// Statistics
    pub(crate) stats: Stats,
    /// Our last word to each peer that may still answer it
    last_words: HashMap<PI, Written>,
    /// How many last words were written so far
    words_written: u64,
    /// The opaque user peer data we received for other peers
    peer_data: HashMap<PI, PeerData>,
    /// List of peers that are disconnecting, but which we want to keep in the passive set once the connection closes
    alive_disconnect_peers: HashSet<PI>,
    /// The peers whose active view was full when we asked them, which no request of low priority goes to until all are asked again
    refused: HashSet<PI>,
    /// Whether the timer that has the refused peers asked again is scheduled
    refused_peers_timer_scheduled: bool,
    /// The wait before the refused peers are next asked again, doubled after each that brought no neighbor
    wait_after_refusals: Duration,
}

impl<PI, RG> State<PI, RG>
where
    PI: PeerIdentity,
    RG: Rng,
{
    pub fn new(me: PI, me_data: Option<PeerData>, config: Config, rng: RG) -> Self {
        Self {
            me,
            me_data,
            active_view: IndexSet::new(),
            passive_view: IndexSet::new(),
            wait_after_refusals: first_wait_after_refusals(&config),
            config,
            shuffle_scheduled: false,
            rng,
            stats: Stats::default(),
            last_words: Default::default(),
            words_written: 0,
            peer_data: Default::default(),
            alive_disconnect_peers: Default::default(),
            refused: Default::default(),
            refused_peers_timer_scheduled: false,
        }
    }

    pub fn handle(&mut self, event: InEvent<PI>, io: &mut impl IO<PI>) {
        match event {
            InEvent::RecvMessage(from, message) => self.handle_message(from, message, io),
            InEvent::TimerExpired(timer) => match timer {
                Timer::DoShuffle => self.handle_shuffle_timer(io),
                Timer::AskRefusedPeersAgain => self.ask_refused_peers_again(io),
                Timer::AnswerOverdue { peer, number } => self.on_answer_overdue(peer, number, io),
            },
            InEvent::PeerDisconnected(peer) => self.handle_connection_closed(peer, io),
            InEvent::ListedBy(peer) => self.on_listed_by(peer, io),
            InEvent::RequestJoin(peer) => self.handle_join(peer, io),
            InEvent::UpdatePeerData(data) => {
                self.me_data = Some(data);
            }
            InEvent::Quit => self.handle_quit(io),
        }

        // this will only happen on the first call
        if !self.shuffle_scheduled {
            io.push(OutEvent::ScheduleTimer(
                self.config.shuffle_interval,
                Timer::DoShuffle,
            ));
            self.shuffle_scheduled = true;
        }
    }

    fn handle_message(&mut self, from: PI, message: Message<PI>, io: &mut impl IO<PI>) {
        let is_disconnect = matches!(message, Message::Disconnect(Disconnect { .. }));
        if !is_disconnect && !self.active_view.contains(&from) {
            self.stats.total_connections += 1;
        }
        match message {
            Message::Join(data) => self.on_join(from, data, io),
            Message::ForwardJoin(details) => self.on_forward_join(from, details, io),
            Message::Shuffle(details) => self.on_shuffle(from, details, io),
            Message::ShuffleReply(details) => self.on_shuffle_reply(details, io),
            Message::Neighbor(details) => self.on_neighbor(from, details, io),
            Message::Disconnect(details) => self.on_disconnect(from, details, io),
        }
    }

    /// Whether the peer is a neighbor, or asked for an answer still to come.
    pub(crate) fn is_neighbor_or_asked(&self, peer: &PI) -> bool {
        self.active_view.contains(peer)
            || matches!(
                self.last_word_to(peer),
                Some(LastWord::Join | LastWord::Request { .. })
            )
    }

    fn last_word_to(&self, peer: &PI) -> Option<LastWord> {
        self.last_words.get(peer).map(|written| written.word)
    }

    /// Forgets our last word to the peer, which was answered or is to be answered no more, and returns it.
    fn end_last_word_to(&mut self, peer: &PI) -> Option<LastWord> {
        self.last_words.remove(peer).map(|written| written.word)
    }

    /// How long a peer has to answer the word.
    fn time_to_answer(&self, word: LastWord) -> Duration {
        match word {
            LastWord::Request { of_newcomer: false } | LastWord::Farewell { .. } => {
                self.config.neighbor_request_timeout
            }
            LastWord::Join
            | LastWord::Request { of_newcomer: true }
            | LastWord::Welcome
            | LastWord::Confirmation => LONGEST_WAIT_FOR_AN_ANSWER,
        }
    }

    /// Keeps the word as our last to the peer, until it answers or its time to is over.
    fn wait_for_an_answer(&mut self, peer: PI, word: LastWord, io: &mut impl IO<PI>) {
        self.words_written += 1;
        let number = self.words_written;
        self.last_words.insert(peer, Written { word, number });
        io.push(OutEvent::ScheduleTimer(
            self.time_to_answer(word),
            Timer::AnswerOverdue { peer, number },
        ));
    }

    /// Ends the word of the number, if it is still our last to the peer, and searches on where it had asked for something.
    fn on_answer_overdue(&mut self, peer: PI, number: u64, io: &mut impl IO<PI>) {
        let is_last = |written: &Written| written.number == number;
        if !self.last_words.get(&peer).is_some_and(is_last) {
            return;
        }
        match self.end_last_word_to(&peer) {
            Some(LastWord::Request { .. }) => {
                self.passive_view.remove(&peer);
                self.refill_active_from_passive(&[], io);
            }
            Some(LastWord::Join) => self.refill_active_from_passive(&[], io),
            Some(LastWord::Welcome | LastWord::Confirmation | LastWord::Farewell { .. }) | None => {
            }
        }
    }

    fn handle_join(&mut self, peer: PI, io: &mut impl IO<PI>) {
        io.push(OutEvent::SendMessage(
            peer,
            Message::Join(self.me_data.clone()),
        ));
        self.wait_for_an_answer(peer, LastWord::Join, io);
    }

    /// Makes the peer our neighbor too where we have room, and tells it that it is none where we have not, unless we just told it so.
    fn on_listed_by(&mut self, peer: PI, io: &mut impl IO<PI>) {
        let was_told = matches!(self.last_word_to(&peer), Some(LastWord::Farewell { .. }));
        if self.active_view.contains(&peer) || was_told {
            return;
        }
        if self.active_is_full() {
            self.send_disconnect(peer, true, io);
        } else {
            let priority = self.priority_of_a_request();
            self.add_active_unchecked(peer, priority, Some(LastWord::Confirmation), io);
        }
    }

    /// We received a disconnect message.
    fn on_disconnect(&mut self, peer: PI, details: Disconnect, io: &mut impl IO<PI>) {
        let asked = matches!(self.end_last_word_to(&peer), Some(LastWord::Request { .. }));
        if self.active_view.contains(&peer) {
            self.remove_active(
                &peer,
                RemovalReason::DisconnectReceived {
                    is_alive: details.alive,
                },
                io,
            );
        } else if details.alive && self.passive_view.contains(&peer) {
            self.alive_disconnect_peers.insert(peer);
            if asked {
                self.refused.insert(peer);
                if self
                    .passive_view
                    .iter()
                    .all(|known| self.refused.contains(known))
                {
                    self.wait_to_ask_refused_peers_again(io);
                }
            }
        }
    }

    /// Takes in that the connection to the peer closed or could not be made.
    fn handle_connection_closed(&mut self, peer: PI, io: &mut impl IO<PI>) {
        let ended = self.end_last_word_to(&peer);
        if self.active_view.contains(&peer) {
            self.remove_active(&peer, RemovalReason::ConnectionClosed, io);
            return;
        }
        if !self.alive_disconnect_peers.remove(&peer) {
            self.passive_view.remove(&peer);
            self.peer_data.remove(&peer);
        }
        if let Some(LastWord::Join | LastWord::Request { of_newcomer: true }) = ended {
            self.refill_active_from_passive(&[], io);
        }
    }

    fn handle_quit(&mut self, io: &mut impl IO<PI>) {
        for peer in self.active_view.clone().into_iter() {
            self.active_view.remove(&peer);
            self.send_disconnect(peer, false, io);
        }
    }

    fn send_disconnect(&mut self, peer: PI, alive: bool, io: &mut impl IO<PI>) {
        let answer_due = self.last_word_to(&peer) == Some(LastWord::Welcome);
        let farewell = LastWord::Farewell { answer_due };
        self.wait_for_an_answer(peer, farewell, io);
        // Before disconnecting, send a `ShuffleReply` with some of our nodes to
        // prevent the other node from running out of connections. This is especially
        // relevant if the other node just joined the swarm.
        self.send_shuffle_reply(
            peer,
            self.config.shuffle_active_view_count + self.config.shuffle_passive_view_count,
            io,
        );
        let message = Message::Disconnect(Disconnect {
            alive,
            _respond: false,
        });
        io.push(OutEvent::SendMessage(peer, message));
    }

    fn on_join(&mut self, peer: PI, data: Option<PeerData>, io: &mut impl IO<PI>) {
        // "A node that receives a join request will start by adding the new
        // node to its active view, even if it has to drop a random node from it. (6)"
        let welcome = Some(LastWord::Welcome);
        self.add_active(peer, data.clone(), Priority::High, welcome, io);

        // "The contact node c will then send to all other nodes in its active view a ForwardJoin
        // request containing the new node identifier. Associated to the join procedure,
        // there are two configuration parameters, named Active Random Walk Length (ARWL),
        // that specifies the maximum number of hops a ForwardJoin request is propagated,
        // and Passive Random Walk Length (PRWL), that specifies at which point in the walk the node
        // is inserted in a passive view. To use these parameters, the ForwardJoin request carries
        // a “time to live” field that is initially set to ARWL and decreased at every hop. (7)"
        let ttl = self.config.active_random_walk_length;
        let peer_info = PeerInfo { id: peer, data };
        for node in self.active_view.iter_without(&peer) {
            let message = Message::ForwardJoin(ForwardJoin {
                peer: peer_info.clone(),
                ttl,
            });
            io.push(OutEvent::SendMessage(*node, message));
        }
    }

    fn on_forward_join(&mut self, sender: PI, message: ForwardJoin<PI>, io: &mut impl IO<PI>) {
        let peer_id = message.peer.id;
        // If the peer is already in our active view, we renew our neighbor relationship.
        if self.active_view.contains(&peer_id) {
            self.insert_peer_info(message.peer, io);
            if self.last_word_to(&peer_id).is_none() {
                self.send_neighbor(peer_id, Priority::High, LastWord::Confirmation, io);
            }
        }
        // "i) If the time to live is equal to zero or if the number of nodes in p’s active view is equal to one,
        // it will add the new node to its active view (7)"
        else if message.ttl.expired() || self.active_view.len() <= 1 {
            self.insert_peer_info(message.peer, io);
            // Modification from paper: Instead of adding the peer directly to our active view,
            // we only send the Neighbor message. We will add the peer to our active view once we receive a
            // reply from our neighbor.
            // This prevents us adding unreachable peers to our active view.
            if !matches!(self.last_word_to(&peer_id), Some(LastWord::Request { .. })) {
                let request = LastWord::Request { of_newcomer: true };
                self.send_neighbor(peer_id, Priority::High, request, io);
            }
        } else {
            // "ii) If the time to live is equal to PRWL, p will insert the new node into its passive view"
            if message.ttl == self.config.passive_random_walk_length {
                self.add_passive(peer_id, message.peer.data.clone(), io);
            }
            // "iii) The time to live field is decremented."
            // "iv) If, at this point, n has not been inserted
            // in p’s active view, p will forward the request to a random node in its active view
            // (different from the one from which the request was received)."
            if !matches!(self.last_word_to(&peer_id), Some(LastWord::Request { .. })) {
                match self
                    .active_view
                    .pick_random_without(&[&sender], &mut self.rng)
                {
                    None => {
                        unreachable!("if the peer was not added, there are at least two peers in our active view.");
                    }
                    Some(next) => {
                        let message = Message::ForwardJoin(ForwardJoin {
                            peer: message.peer,
                            ttl: message.ttl.next(),
                        });
                        io.push(OutEvent::SendMessage(*next, message));
                    }
                }
            }
        }
    }

    /// Handle a [`Message::Neighbor`], the answer to a welcome that we have taken back since counting as a request of low priority, so that both of us learn how it ends.
    fn on_neighbor(&mut self, from: PI, details: Neighbor, io: &mut impl IO<PI>) {
        let confirmation = Some(LastWord::Confirmation);
        let (priority, reply) = match self.end_last_word_to(&from) {
            Some(LastWord::Request { .. } | LastWord::Welcome | LastWord::Confirmation) => {
                (details.priority, None)
            }
            Some(LastWord::Farewell { answer_due: true }) => (Priority::Low, confirmation),
            Some(LastWord::Farewell { answer_due: false } | LastWord::Join) | None => {
                (details.priority, confirmation)
            }
        };
        // "A node q that receives a high priority neighbor request will always accept the request, even
        // if it has to drop a random member from its active view (again, the member that is dropped will
        // receive a Disconnect notification). If a node q receives a low priority Neighbor request, it will
        // only accept the request if it has a free slot in its active view, otherwise it will refuse the request."
        if !self.add_active(from, details.data, priority, reply, io) {
            self.send_disconnect(from, true, io);
        }
    }

    /// Get the peer [`PeerInfo`] for a peer.
    fn peer_info(&self, id: &PI) -> PeerInfo<PI> {
        let data = self.peer_data.get(id).cloned();
        PeerInfo { id: *id, data }
    }

    fn insert_peer_info(&mut self, peer_info: PeerInfo<PI>, io: &mut impl IO<PI>) {
        if let Some(data) = peer_info.data {
            let old = self.peer_data.remove(&peer_info.id);
            let same = matches!(old, Some(old) if old == data);
            if !same && !data.0.is_empty() {
                io.push(OutEvent::PeerData(peer_info.id, data.clone()));
            }
            self.peer_data.insert(peer_info.id, data);
        }
    }

    /// Handle a [`Message::Shuffle`]
    ///
    /// > A node q that receives a Shuffle request will first decrease its time to live. If the time
    /// > to live of the message is greater than zero and the number of nodes in q’s active view is
    /// > greater than 1, the node will select a random node from its active view, different from the
    /// > one he received this shuffle message from, and simply forwards the Shuffle request.
    /// > Otherwise, node q accepts the Shuffle request and send back (p.8)
    fn on_shuffle(&mut self, from: PI, shuffle: Shuffle<PI>, io: &mut impl IO<PI>) {
        if shuffle.ttl.expired() || self.active_view.len() <= 1 {
            let len = shuffle.nodes.len();
            for node in shuffle.nodes {
                self.add_passive(node.id, node.data, io);
            }
            self.send_shuffle_reply(shuffle.origin, len, io);
        } else if let Some(node) = self
            .active_view
            .pick_random_without(&[&shuffle.origin, &from], &mut self.rng)
        {
            let message = Message::Shuffle(Shuffle {
                origin: shuffle.origin,
                nodes: shuffle.nodes,
                ttl: shuffle.ttl.next(),
            });
            io.push(OutEvent::SendMessage(*node, message));
        }
    }

    fn send_shuffle_reply(&mut self, to: PI, len: usize, io: &mut impl IO<PI>) {
        let mut nodes = self.passive_view.shuffled_and_capped(len, &mut self.rng);
        // If we don't have enough passive nodes for the expected length, we fill with
        // active nodes.
        if nodes.len() < len {
            nodes.extend(
                self.active_view
                    .shuffled_and_capped(len - nodes.len(), &mut self.rng),
            );
        }
        let nodes = nodes.into_iter().map(|id| self.peer_info(&id));
        let message = Message::ShuffleReply(ShuffleReply {
            nodes: nodes.collect(),
        });
        io.push(OutEvent::SendMessage(to, message));
    }

    fn on_shuffle_reply(&mut self, message: ShuffleReply<PI>, io: &mut impl IO<PI>) {
        for node in message.nodes {
            self.add_passive(node.id, node.data, io);
        }
        self.refill_active_from_passive(&[], io);
    }

    fn handle_shuffle_timer(&mut self, io: &mut impl IO<PI>) {
        if let Some(node) = self.active_view.pick_random(&mut self.rng) {
            let active = self.active_view.shuffled_without_and_capped(
                &[node],
                self.config.shuffle_active_view_count,
                &mut self.rng,
            );
            let passive = self.passive_view.shuffled_without_and_capped(
                &[node],
                self.config.shuffle_passive_view_count,
                &mut self.rng,
            );
            let nodes = active
                .iter()
                .chain(passive.iter())
                .map(|id| self.peer_info(id));
            let me = PeerInfo {
                id: self.me,
                data: self.me_data.clone(),
            };
            let nodes = nodes.chain([me]);
            let message = Shuffle {
                origin: self.me,
                nodes: nodes.collect(),
                ttl: self.config.shuffle_random_walk_length,
            };
            io.push(OutEvent::SendMessage(*node, Message::Shuffle(message)));
        }
        io.push(OutEvent::ScheduleTimer(
            self.config.shuffle_interval,
            Timer::DoShuffle,
        ));
    }

    fn passive_is_full(&self) -> bool {
        self.passive_view.len() >= self.config.passive_view_capacity
    }

    fn active_is_full(&self) -> bool {
        self.active_view.len() >= self.config.active_view_capacity
    }

    /// Add a peer to the passive view.
    ///
    /// If the passive view is full, it will first remove a random peer and then insert the new peer.
    /// If a peer is currently in the active view it will not be added.
    fn add_passive(&mut self, peer: PI, data: Option<PeerData>, io: &mut impl IO<PI>) {
        self.insert_peer_info((peer, data).into(), io);
        if self.active_view.contains(&peer) || self.passive_view.contains(&peer) || peer == self.me
        {
            return;
        }
        if self.passive_is_full() {
            self.passive_view.remove_random(&mut self.rng);
        }
        self.passive_view.insert(peer);
    }

    /// Remove a peer from the active view.
    ///
    /// If `reason` is [`RemovalReason::Random`], a [`Disconnect`] message will be sent to the peer.
    fn remove_active(&mut self, peer: &PI, reason: RemovalReason, io: &mut impl IO<PI>) {
        if let Some(idx) = self.active_view.get_index_of(peer) {
            let removed_peer = self.remove_active_by_index(idx, reason, io).unwrap();
            self.refused.clear();
            self.refill_active_from_passive(&[&removed_peer], io);
        }
    }

    fn refill_active_from_passive(&mut self, skip_peers: &[&PI], io: &mut impl IO<PI>) {
        let requested: Vec<PI> = self
            .last_words
            .iter()
            .filter(|(_, written)| matches!(written.word, LastWord::Request { .. }))
            .map(|(peer, _)| *peer)
            .collect();
        if self.active_view.len() + requested.len() >= self.config.active_view_capacity {
            return;
        }
        // "When a node p suspects that one of the nodes present in its active view has failed
        // (by either disconnecting or blocking), it selects a random node q from its passive view and
        // attempts to establish a TCP connection with q. If the connection fails to establish,
        // node q is considered failed and removed from p’s passive view; another node q′ is selected
        // at random and a new attempt is made. The procedure is repeated until a connection is established
        // with success." (p7)
        let mut skip_peers = skip_peers.to_vec();
        skip_peers.extend(requested.iter());
        if self.priority_of_a_request() == Priority::Low {
            skip_peers.extend(self.refused.iter());
        }

        if let Some(node) = self
            .passive_view
            .pick_random_without(&skip_peers, &mut self.rng)
            .copied()
        {
            self.ask_to_be_a_neighbor(node, io);
        } else if !self.refused.is_empty() {
            self.wait_to_ask_refused_peers_again(io);
        }
    }

    /// The priority of what we ask, high as we have no neighbor.
    fn priority_of_a_request(&self) -> Priority {
        match self.active_view.is_empty() {
            true => Priority::High,
            false => Priority::Low,
        }
    }

    /// Asks the peer to be our neighbor, and another once it has not answered in time.
    fn ask_to_be_a_neighbor(&mut self, peer: PI, io: &mut impl IO<PI>) {
        let priority = self.priority_of_a_request();
        let request = LastWord::Request { of_newcomer: false };
        self.send_neighbor(peer, priority, request, io);
    }

    /// Schedules the timer that has the refused peers asked again, unless it is.
    fn wait_to_ask_refused_peers_again(&mut self, io: &mut impl IO<PI>) {
        if self.refused_peers_timer_scheduled {
            return;
        }
        self.refused_peers_timer_scheduled = true;
        io.push(OutEvent::ScheduleTimer(
            self.wait_after_refusals,
            Timer::AskRefusedPeersAgain,
        ));
        self.wait_after_refusals = (self.wait_after_refusals * 2)
            .min(LONGEST_WAIT_AFTER_REFUSALS)
            .max(first_wait_after_refusals(&self.config));
    }

    /// Asks the passive peers anew, those that refused us included.
    fn ask_refused_peers_again(&mut self, io: &mut impl IO<PI>) {
        self.refused_peers_timer_scheduled = false;
        self.refused.clear();
        self.refill_active_from_passive(&[], io);
    }

    fn remove_active_by_index(
        &mut self,
        peer_index: usize,
        reason: RemovalReason,
        io: &mut impl IO<PI>,
    ) -> Option<PI> {
        if let Some(peer) = self.active_view.remove_index(peer_index) {
            io.push(OutEvent::EmitEvent(Event::NeighborDown(peer)));

            match reason {
                RemovalReason::Random => self.send_disconnect(peer, true, io),
                RemovalReason::DisconnectReceived { is_alive: _ }
                | RemovalReason::ConnectionClosed => {}
            }

            let keep_as_passive = match reason {
                // keep alive if previously marked as alive.
                RemovalReason::ConnectionClosed => self.alive_disconnect_peers.remove(&peer),
                // keep alive if other peer said to be still alive.
                RemovalReason::DisconnectReceived { is_alive } => is_alive,
                // keep alive (only we are removing for now)
                RemovalReason::Random => true,
            };

            if keep_as_passive {
                let data = self.peer_data.remove(&peer);
                self.add_passive(peer, data, io);
                // mark peer as alive, so it doesn't get removed from the passive view if the conn closes.
                if !matches!(reason, RemovalReason::ConnectionClosed) {
                    self.alive_disconnect_peers.insert(peer);
                }
            }
            debug!(other = ?peer, "removed from active view, reason: {reason:?}");
            Some(peer)
        } else {
            None
        }
    }

    /// Remove a random peer from the active view.
    fn free_random_slot_in_active_view(&mut self, io: &mut impl IO<PI>) {
        if let Some(index) = self.active_view.pick_random_index(&mut self.rng) {
            self.remove_active_by_index(index, RemovalReason::Random, io);
        }
    }

    /// Add a peer to the active view.
    ///
    /// If the active view is currently full, a random peer will be removed first.
    /// Sends a Neighbor message to the peer. If high_priority is true, the peer
    /// may not deny the Neighbor request.
    fn add_active(
        &mut self,
        peer: PI,
        data: Option<PeerData>,
        priority: Priority,
        reply: Option<LastWord>,
        io: &mut impl IO<PI>,
    ) -> bool {
        if peer == self.me {
            return false;
        }
        self.insert_peer_info((peer, data).into(), io);
        if self.active_view.contains(&peer) {
            if let Some(word) = reply {
                self.send_neighbor(peer, priority, word, io);
            }
            return true;
        }
        match (priority, self.active_is_full()) {
            (Priority::High, is_full) => {
                if is_full {
                    self.free_random_slot_in_active_view(io);
                }
                self.add_active_unchecked(peer, Priority::High, reply, io);
                true
            }
            (Priority::Low, false) => {
                self.add_active_unchecked(peer, Priority::Low, reply, io);
                true
            }
            (Priority::Low, true) => false,
        }
    }

    fn add_active_unchecked(
        &mut self,
        peer: PI,
        priority: Priority,
        reply: Option<LastWord>,
        io: &mut impl IO<PI>,
    ) {
        self.passive_view.remove(&peer);
        if self.active_view.insert(peer) {
            self.wait_after_refusals = first_wait_after_refusals(&self.config);
            debug!(other = ?peer, "add to active view");
            io.push(OutEvent::EmitEvent(Event::NeighborUp(peer)));
            if let Some(word) = reply {
                self.send_neighbor(peer, priority, word, io);
            }
        }
    }

    /// Sends a Neighbor message to the peer, whose answer makes of it what the word says.
    fn send_neighbor(
        &mut self,
        peer: PI,
        priority: Priority,
        word: LastWord,
        io: &mut impl IO<PI>,
    ) {
        let message = Message::Neighbor(Neighbor {
            priority,
            data: self.me_data.clone(),
        });
        io.push(OutEvent::SendMessage(peer, message));
        self.wait_for_an_answer(peer, word, io);
    }
}

#[derive(Debug)]
enum RemovalReason {
    /// A peer is removed because the connection was closed ungracefully.
    ConnectionClosed,
    /// A peer is removed because we received a disconnect message.
    DisconnectReceived { is_alive: bool },
    /// A peer is removed after random selection to make room for a newly joined peer.
    Random,
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};

    use rand::{rngs::ChaCha12Rng, SeedableRng};

    use super::*;
    use crate::proto::topic;

    const ASKER: u32 = 0;
    const SEEDS: u64 = 50;
    const MESSAGE_TAKES: Duration = Duration::from_millis(15);
    const MOST_ASKS_OF_ONE_PEER_IN_THE_FIRST_MINUTE: usize = 7;
    const MOST_ASKINGS_IN_TEN_MINUTES: usize = 17;
    const FULL_PEERS: std::ops::Range<u32> = 5..10;

    /// The first wait after refusals under the default config.
    fn first_wait() -> Duration {
        first_wait_after_refusals(&Config::default())
    }

    /// A member of a swarm whose other members are full, on a clock that moves from event to event.
    struct ShortMember {
        state: State<u32, ChaCha12Rng>,
        due: BTreeMap<(Duration, usize), InEvent<u32>>,
        events: usize,
        now: Duration,
        full: std::ops::Range<u32>,
        /// The passive peers that have room for the member.
        with_room: HashSet<u32>,
        /// The passive peers that answer nothing.
        silent: HashSet<u32>,
        asked: Vec<(Duration, u32, Priority)>,
    }

    impl ShortMember {
        /// A member that has the neighbors and knows the full peers besides them.
        fn new(seed: u64, neighbors: std::ops::Range<u32>, full: std::ops::Range<u32>) -> Self {
            Self::with_config(Config::default(), seed, neighbors, full)
        }

        /// The same member under that config.
        fn with_config(
            config: Config,
            seed: u64,
            neighbors: std::ops::Range<u32>,
            full: std::ops::Range<u32>,
        ) -> Self {
            let rng = ChaCha12Rng::seed_from_u64(seed);
            let mut state = State::new(ASKER, None, config, rng);
            for neighbor in neighbors {
                state.active_view.insert(neighbor);
            }
            for peer in full.clone() {
                state.passive_view.insert(peer);
            }
            Self {
                state,
                due: BTreeMap::new(),
                events: 0,
                now: Duration::ZERO,
                full,
                with_room: HashSet::new(),
                silent: HashSet::new(),
                asked: Vec::new(),
            }
        }

        /// Has the member take in the event at that time.
        fn at(&mut self, due: Duration, event: InEvent<u32>) {
            self.events += 1;
            self.due.insert((due, self.events), event);
        }

        /// Takes in the event now, and has every peer answer what the member sends.
        fn takes(&mut self, event: InEvent<u32>) {
            let mut out = VecDeque::new();
            self.state.handle(event, &mut out);
            for event in out {
                match event {
                    topic::OutEvent::SendMessage(peer, topic::Message::Swarm(message)) => {
                        self.peer_answers(peer, message)
                    }
                    topic::OutEvent::ScheduleTimer(delay, topic::Timer::Swarm(timer)) => {
                        self.at(self.now + delay, InEvent::TimerExpired(timer))
                    }
                    _ => {}
                }
            }
        }

        /// Answers a shuffle with the full peers, and a request as a peer that is full does, naming the others, or as one that has room.
        fn peer_answers(&mut self, peer: u32, message: Message<u32>) {
            let back = self.now + MESSAGE_TAKES * 2;
            if let Message::Shuffle(_) = message {
                let nodes = self.full.clone().map(|id| PeerInfo { id, data: None });
                let nodes = nodes.collect();
                let reply = Message::ShuffleReply(ShuffleReply { nodes });
                self.at(back, InEvent::RecvMessage(peer, reply));
                return;
            }
            let Message::Neighbor(Neighbor { priority, .. }) = message else {
                return;
            };
            self.asked.push((self.now, peer, priority.clone()));
            if self.silent.contains(&peer) {
                return;
            }
            if priority == Priority::High || self.with_room.contains(&peer) {
                let accepts = Message::Neighbor(Neighbor {
                    priority,
                    data: None,
                });
                self.at(back, InEvent::RecvMessage(peer, accepts));
                return;
            }
            let others = self.full.clone().filter(|other| *other != peer);
            let nodes = others.map(|id| PeerInfo { id, data: None }).collect();
            for message in [
                Message::ShuffleReply(ShuffleReply { nodes }),
                Message::Disconnect(Disconnect {
                    alive: true,
                    _respond: false,
                }),
            ] {
                self.at(back, InEvent::RecvMessage(peer, message));
            }
        }

        /// Runs every event due up to the time.
        fn runs_until(&mut self, end: Duration) {
            while let Some(first) = self.due.first_entry().filter(|due| due.key().0 <= end) {
                let ((now, _), event) = first.remove_entry();
                self.now = now;
                self.takes(event);
            }
            self.now = end;
        }

        /// Loses the neighbor, whose connection closed.
        fn loses(&mut self, neighbor: u32) {
            self.takes(InEvent::PeerDisconnected(neighbor));
        }
    }

    const HOST: u32 = 0;
    const GUEST: u32 = 99;
    /// As many as a member may have neighbors.
    const DEAD_NEWCOMERS: std::ops::Range<u32> = 100..105;

    /// The request, or the answer to one, that a peer without a neighbor writes.
    fn neighbor_of_high_priority() -> Message<u32> {
        Message::Neighbor(Neighbor {
            priority: Priority::High,
            data: None,
        })
    }

    /// What the member writes to the guest as it takes in the message from the peer.
    fn written_to_the_guest(
        host: &mut State<u32, ChaCha12Rng>,
        from: u32,
        message: Message<u32>,
    ) -> Vec<Message<u32>> {
        written_to_the_guest_at(host, InEvent::RecvMessage(from, message))
    }

    /// What the member writes to the guest as it takes in the event.
    fn written_to_the_guest_at(
        host: &mut State<u32, ChaCha12Rng>,
        event: InEvent<u32>,
    ) -> Vec<Message<u32>> {
        let mut out = VecDeque::new();
        host.handle(event, &mut out);
        out.into_iter()
            .filter_map(|event| match event {
                topic::OutEvent::SendMessage(GUEST, topic::Message::Swarm(message)) => {
                    Some(message)
                }
                _ => None,
            })
            .collect()
    }

    /// A member with that many neighbors.
    fn member_with_neighbors(neighbors: u32, seed: u64) -> State<u32, ChaCha12Rng> {
        let rng = ChaCha12Rng::seed_from_u64(seed);
        let mut member = State::new(HOST, None, Config::default(), rng);
        for neighbor in 1..=neighbors {
            member.active_view.insert(neighbor);
        }
        member
    }

    /// A member with four neighbors, and the guest that has just joined through it.
    fn host_of_a_guest(seed: u64) -> State<u32, ChaCha12Rng> {
        let mut host = member_with_neighbors(4, seed);
        let welcome = written_to_the_guest(&mut host, GUEST, Message::Join(None));
        assert_eq!(welcome, vec![neighbor_of_high_priority()]);
        host
    }

    /// The guest's join at the end of its way through the swarm.
    fn forwarded_join_of_the_guest() -> Message<u32> {
        forwarded_join_of(GUEST)
    }

    /// The newcomer's join at the end of its way through the swarm.
    fn forwarded_join_of(newcomer: u32) -> Message<u32> {
        Message::ForwardJoin(ForwardJoin {
            peer: PeerInfo {
                id: newcomer,
                data: None,
            },
            ttl: Ttl(0),
        })
    }

    /// Has newcomers join until the member drops the guest for one of them.
    fn drop_the_guest(host: &mut State<u32, ChaCha12Rng>) {
        for newcomer in 100.. {
            let written = written_to_the_guest(host, newcomer, Message::Join(None));
            if !host.active_view.contains(&GUEST) {
                assert!(matches!(written.last(), Some(Message::Disconnect(_))));
                return;
            }
        }
    }

    #[test]
    fn a_dropped_member_that_asks_with_high_priority_is_taken_by_the_one_that_dropped_it() {
        for seed in 0..SEEDS {
            let mut host = host_of_a_guest(seed);
            written_to_the_guest(&mut host, GUEST, neighbor_of_high_priority());
            let renewal = written_to_the_guest(&mut host, 1, forwarded_join_of_the_guest());
            assert_eq!(renewal, vec![neighbor_of_high_priority()]);
            drop_the_guest(&mut host);

            let answer = written_to_the_guest(&mut host, GUEST, neighbor_of_high_priority());

            assert!(host.active_view.contains(&GUEST), "seed {seed}");
            assert_eq!(answer, vec![neighbor_of_high_priority()], "seed {seed}");
        }
    }

    #[test]
    fn an_answer_that_comes_after_its_peer_was_dropped_takes_the_place_of_no_neighbor() {
        for seed in 0..SEEDS {
            let mut host = host_of_a_guest(seed);
            drop_the_guest(&mut host);
            let neighbors = host.active_view.clone();

            let late = written_to_the_guest(&mut host, GUEST, neighbor_of_high_priority());

            assert!(matches!(late.last(), Some(Message::Disconnect(_))));
            assert_eq!(host.active_view, neighbors, "seed {seed}");

            written_to_the_guest(&mut host, GUEST, neighbor_of_high_priority());

            assert!(host.active_view.contains(&GUEST), "seed {seed}");
        }
    }

    #[test]
    fn a_member_with_room_has_one_that_lists_it_as_a_neighbor_too_and_tells_it_so() {
        for (neighbors, priority) in [(0, Priority::High), (4, Priority::Low)] {
            let mut member = member_with_neighbors(neighbors, 0);

            let told = written_to_the_guest_at(&mut member, InEvent::ListedBy(GUEST));

            let confirmation = Message::Neighbor(Neighbor {
                priority,
                data: None,
            });
            assert_eq!(told, vec![confirmation], "with {neighbors} neighbors");
            assert!(member.active_view.contains(&GUEST));
        }
    }

    #[test]
    fn a_member_whose_request_was_not_answered_has_the_peer_that_lists_it_as_a_neighbor() {
        for unanswered in [
            InEvent::RequestJoin(GUEST),
            InEvent::RecvMessage(1, forwarded_join_of_the_guest()),
        ] {
            let mut member = member_with_neighbors(0, 0);
            written_to_the_guest_at(&mut member, unanswered);
            assert!(!member.active_view.contains(&GUEST));

            written_to_the_guest_at(&mut member, InEvent::ListedBy(GUEST));

            assert!(member.active_view.contains(&GUEST));
        }
    }

    #[test]
    fn a_full_member_tells_one_that_wrongly_lists_it_once_that_it_is_no_neighbor() {
        let mut member = member_with_neighbors(5, 0);

        let told = written_to_the_guest_at(&mut member, InEvent::ListedBy(GUEST));

        assert!(matches!(told.last(), Some(Message::Disconnect(_))));

        let told_again = written_to_the_guest_at(&mut member, InEvent::ListedBy(GUEST));

        assert_eq!(told_again, vec![]);
    }

    #[test]
    fn a_member_writes_nothing_to_a_neighbor_that_lists_it() {
        let mut member = host_of_a_guest(0);

        let written = written_to_the_guest_at(&mut member, InEvent::ListedBy(GUEST));

        assert_eq!(written, vec![]);
    }

    /// Has the member take in the event, and returns the timer it schedules for an answer.
    fn timer_of_the_answer(
        member: &mut State<u32, ChaCha12Rng>,
        event: InEvent<u32>,
    ) -> InEvent<u32> {
        let mut out = VecDeque::new();
        member.handle(event, &mut out);
        let timer = out.into_iter().find_map(|event| match event {
            topic::OutEvent::ScheduleTimer(_, topic::Timer::Swarm(timer))
                if matches!(timer, Timer::AnswerOverdue { .. }) =>
            {
                Some(timer)
            }
            _ => None,
        });
        InEvent::TimerExpired(timer.expect("a timer for the answer"))
    }

    #[test]
    fn the_time_of_a_request_ends_that_request_and_no_later_one_to_the_same_peer() {
        let mut member = member_with_neighbors(0, 0);
        let first = timer_of_the_answer(&mut member, InEvent::RequestJoin(GUEST));
        written_to_the_guest_at(&mut member, InEvent::PeerDisconnected(GUEST));
        assert!(!member.is_neighbor_or_asked(&GUEST));
        let second = timer_of_the_answer(&mut member, InEvent::RequestJoin(GUEST));

        written_to_the_guest_at(&mut member, first);

        assert!(member.is_neighbor_or_asked(&GUEST));

        written_to_the_guest_at(&mut member, second);

        assert!(!member.is_neighbor_or_asked(&GUEST));
    }

    #[test]
    fn a_peer_that_goes_on_to_list_a_full_member_is_told_again_once_it_had_time_to_read_the_first_word(
    ) {
        let mut member = member_with_neighbors(5, 0);
        let time_is_over = timer_of_the_answer(&mut member, InEvent::ListedBy(GUEST));
        written_to_the_guest_at(&mut member, time_is_over);

        let told_again = written_to_the_guest_at(&mut member, InEvent::ListedBy(GUEST));

        assert!(matches!(told_again.last(), Some(Message::Disconnect(_))));
    }

    #[test]
    fn a_member_whose_neighbors_owe_no_answer_looks_for_another_as_one_of_them_goes() {
        let mut member = member_with_neighbors(0, 0);
        for neighbor in 1..5 {
            written_to_the_guest_at(&mut member, InEvent::ListedBy(neighbor));
        }
        member.passive_view.insert(GUEST);

        let asked = written_to_the_guest_at(&mut member, InEvent::PeerDisconnected(1));

        assert!(matches!(asked[..], [Message::Neighbor(_)]), "{asked:?}");
    }

    #[test]
    fn a_member_whose_join_is_never_answered_asks_a_peer_it_knows() {
        let mut member = member_with_neighbors(0, 0);
        let overdue = timer_of_the_answer(&mut member, InEvent::RequestJoin(1));
        member.passive_view.insert(GUEST);

        let asked = written_to_the_guest_at(&mut member, overdue);

        assert_eq!(asked, vec![neighbor_of_high_priority()]);
    }

    #[test]
    fn a_member_whose_join_reaches_nobody_asks_a_peer_it_knows_at_once() {
        let mut member = member_with_neighbors(0, 0);
        member.passive_view.insert(GUEST);
        written_to_the_guest_at(&mut member, InEvent::RequestJoin(1));

        let asked = written_to_the_guest_at(&mut member, InEvent::PeerDisconnected(1));

        assert_eq!(asked, vec![neighbor_of_high_priority()]);
    }

    #[test]
    fn a_member_whose_neighbor_named_dead_newcomers_and_went_asks_a_peer_it_knows_at_the_first_it_does_not_reach(
    ) {
        let mut member = member_with_neighbors(1, 0);
        member.passive_view.insert(GUEST);
        for newcomer in DEAD_NEWCOMERS {
            written_to_the_guest(&mut member, 1, forwarded_join_of(newcomer));
        }
        let asked = written_to_the_guest_at(&mut member, InEvent::PeerDisconnected(1));
        assert_eq!(asked, vec![]);

        let unreached = InEvent::PeerDisconnected(DEAD_NEWCOMERS.start);
        let asked = written_to_the_guest_at(&mut member, unreached);

        assert_eq!(asked, vec![neighbor_of_high_priority()]);
    }

    #[test]
    fn a_member_whose_search_does_not_reach_the_peer_it_picked_asks_no_other_at_once() {
        let mut member = member_with_neighbors(1, 0);
        member.passive_view.insert(2);
        written_to_the_guest_at(&mut member, InEvent::PeerDisconnected(1));
        assert!(member.is_neighbor_or_asked(&2));
        member.passive_view.insert(GUEST);

        let asked = written_to_the_guest_at(&mut member, InEvent::PeerDisconnected(2));

        assert_eq!(asked, vec![]);
    }

    #[test]
    fn a_short_member_asks_full_peers_a_few_times_a_minute() {
        for seed in 0..SEEDS {
            for full in 1..=6 {
                let mut member = ShortMember::new(seed, 1..5, 5..5 + full);
                member.loses(1);

                member.runs_until(Duration::from_secs(60));

                for peer in 5..5 + full {
                    let asks = member.asked.iter().filter(|(_, to, _)| *to == peer).count();
                    assert!(
                        asks <= MOST_ASKS_OF_ONE_PEER_IN_THE_FIRST_MINUTE,
                        "peer {peer} of {full} full ones was asked {asks} times in a minute"
                    );
                }
            }
        }
    }

    #[test]
    fn a_short_member_asks_every_full_peer_before_it_waits() {
        for seed in 0..SEEDS {
            let mut member = ShortMember::new(seed, 1..5, 5..10);
            member.loses(1);

            member.runs_until(first_wait());

            let asked: HashSet<u32> = member.asked.iter().map(|(_, to, _)| *to).collect();
            assert_eq!(asked, HashSet::from_iter(5..10));
        }
    }

    #[test]
    fn a_short_member_finds_the_peer_that_got_room_with_its_next_asking() {
        for seed in 0..SEEDS {
            for room_after in [1500, 5000, 30_000].map(Duration::from_millis) {
                let mut member = ShortMember::new(seed, 1..5, 5..10);
                member.loses(1);
                member.runs_until(room_after);
                member.with_room.insert(7);

                member.runs_until(room_after * 2 + first_wait() * 2);

                assert!(
                    member.state.active_view.contains(&7),
                    "room after {room_after:?} was not found"
                );
            }
        }
    }

    #[test]
    fn a_member_refused_for_long_finds_a_free_place_within_the_longest_wait() {
        let refused_for = LONGEST_WAIT_AFTER_REFUSALS * 10;
        for seed in 0..SEEDS {
            let mut member = ShortMember::new(seed, 1..5, 5..10);
            member.loses(1);
            member.runs_until(refused_for);
            assert!(!member.state.active_view.contains(&7));
            member.with_room.insert(7);

            member.runs_until(refused_for + LONGEST_WAIT_AFTER_REFUSALS + MESSAGE_TAKES * 10);

            assert!(
                member.state.active_view.contains(&7),
                "seed {seed}: the place free after {refused_for:?} was not found within {LONGEST_WAIT_AFTER_REFUSALS:?}"
            );
        }
    }

    #[test]
    fn a_member_refused_by_its_last_candidate_finds_the_place_it_frees_within_one_wait() {
        for seed in 0..SEEDS {
            for neighbors_left in [3, 4] {
                let mut member = ShortMember::new(seed, 1..2 + neighbors_left, 6..7);
                member.loses(1);
                member.runs_until(first_wait() / 2);
                member.with_room.insert(6);

                member.runs_until(first_wait() + MESSAGE_TAKES * 10);

                assert!(
                    member.state.active_view.contains(&6),
                    "seed {seed}, {neighbors_left} neighbors left"
                );
            }
        }
    }

    #[test]
    fn a_member_with_four_neighbors_asks_one_of_its_candidates_and_no_more_at_a_refusal() {
        for seed in 0..SEEDS {
            let mut member = ShortMember::new(seed, 1..6, 6..11);
            member.loses(1);

            member.runs_until(first_wait() * 10);

            assert_eq!(member.asked.len(), 1, "seed {seed}");
        }
    }

    #[test]
    fn every_wait_after_refusals_outlasts_the_request_timeout_of_every_config() {
        for timeout_in_ms in [100, 500, 1000, 7000, 90_000] {
            let neighbor_request_timeout = Duration::from_millis(timeout_in_ms);
            let config = Config {
                neighbor_request_timeout,
                ..Config::default()
            };
            let mut member = ShortMember::with_config(config, 0, 1..5, 6..7);
            member.loses(1);

            member.runs_until(neighbor_request_timeout * 1000);

            let asked_at: Vec<_> = member.asked.iter().map(|(at, _, _)| *at).collect();
            assert!(
                asked_at.len() > 2,
                "{asked_at:?} at {neighbor_request_timeout:?}"
            );
            for asked in asked_at.windows(2) {
                let waited = asked[1] - asked[0] - MESSAGE_TAKES * 2;
                assert!(
                    waited > neighbor_request_timeout,
                    "asked again after {waited:?} at a timeout of {neighbor_request_timeout:?}"
                );
            }
        }
    }

    #[test]
    fn news_of_members_brings_a_short_member_that_waits_no_more_askings() {
        for seed in 0..SEEDS {
            let mut member = ShortMember::new(seed, 1..5, FULL_PEERS);
            member.loses(1);
            member.runs_until(first_wait() / 2);
            for _ in 0..50 {
                let news = Message::ShuffleReply(ShuffleReply { nodes: Vec::new() });
                member.takes(InEvent::RecvMessage(2, news));
            }

            member.runs_until(LONGEST_WAIT_AFTER_REFUSALS * 10);

            let askings = member.asked.len() / FULL_PEERS.count();
            assert!(
                askings <= MOST_ASKINGS_IN_TEN_MINUTES,
                "the full peers were asked {askings} times in ten minutes"
            );
        }
    }

    #[test]
    fn a_member_that_loses_a_neighbor_right_after_a_gain_waits_as_short_as_at_first() {
        for timeout_in_ms in [500, 2000] {
            let config = Config {
                neighbor_request_timeout: Duration::from_millis(timeout_in_ms),
                ..Config::default()
            };
            let first_wait = first_wait_after_refusals(&config);
            for seed in 0..SEEDS {
                let mut member = ShortMember::with_config(config.clone(), seed, 1..5, 5..10);
                member.loses(1);
                member.runs_until(LONGEST_WAIT_AFTER_REFUSALS * 3);
                member.with_room.insert(7);
                while !member.state.active_view.contains(&7) {
                    assert!(member.now < LONGEST_WAIT_AFTER_REFUSALS * 5, "no gain");
                    member.runs_until(member.now + MESSAGE_TAKES);
                }

                let lost_at = member.now;
                member.loses(2);
                member.runs_until(lost_at + first_wait + MESSAGE_TAKES * 10);

                let last_asked = member.asked.last().unwrap().0;
                assert!(
                    last_asked >= lost_at + first_wait,
                    "seed {seed}: no asking after a wait of {first_wait:?}, the last {:?} after the loss",
                    last_asked - lost_at
                );
            }
        }
    }

    #[test]
    fn a_short_member_that_waits_takes_a_peer_that_asks_it() {
        let mut member = ShortMember::new(0, 1..5, 5..10);
        member.loses(1);
        member.runs_until(first_wait() / 2);

        let asks = Message::Neighbor(Neighbor {
            priority: Priority::Low,
            data: None,
        });
        member.takes(InEvent::RecvMessage(7, asks));

        assert!(member.state.active_view.contains(&7));
    }

    #[test]
    fn a_member_that_loses_a_neighbor_asks_those_that_refused_at_once() {
        for seed in 0..SEEDS {
            let mut member = ShortMember::new(seed, 1..5, 5..10);
            member.loses(1);
            member.runs_until(first_wait() / 2);
            member.asked.clear();

            member.loses(2);

            assert_eq!(member.asked.len(), 1);
        }
    }

    #[test]
    fn a_member_alone_asks_the_one_that_refused_with_high_priority() {
        for seed in 0..SEEDS {
            let mut member = ShortMember::new(seed, 1..3, 5..7);
            member.silent.insert(6);
            member.loses(1);
            member.loses(2);

            member.runs_until(Config::default().neighbor_request_timeout + MESSAGE_TAKES * 2);

            assert!(member.state.active_view.contains(&5), "seed {seed}");
        }
    }
}
