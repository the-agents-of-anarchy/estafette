//! The ports of a card in a network without a host as a test sets them: a stranger's program behind one, the card's session behind another, and every dial that reaches both answered by the stranger alone, as by a program that always answers first.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;

use iroh::PublicKey;
use tokio::sync::watch;
use tokio::task::JoinSet;

use super::loopback::{PORTS_OF_A_CARD, loopback_ports_of};
use crate::datagram_sender::came_from_one_of;
use crate::node::LARGEST_DATAGRAM_BYTES;
use crate::test_waits::{LOOPBACK_ANY_PORT, OrFailTheTest, answered_within};

/// The bit of a QUIC packet's first byte that a long header sets, which every packet of a dial not yet answered has (RFC 8999, section 5.1).
const LONG_HEADER: u8 = 0x80;
/// The place in a QUIC packet with a long header of its first connection id, the destination's, which a byte that counts its bytes precedes, as one precedes the source's after it (RFC 8999, section 5.1).
const CONNECTION_IDS_AT: usize = 5;
/// How long the test waits for the stranger to have heard as many dials as it names.
const STRANGER_HEARS_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether the datagram, of which the first byte is enough, belongs to a dial not yet answered and not to a connection that stands.
pub fn is_of_a_dial(datagram: &[u8]) -> bool {
    datagram
        .first()
        .is_some_and(|first| first & LONG_HEADER != 0)
}

/// The dialer's own connection id, which tells the dial a datagram belongs to from every other until the connection is open, none for a datagram of an open one.
pub fn dial_of(datagram: &[u8]) -> Option<Vec<u8>> {
    if !is_of_a_dial(datagram) {
        return None;
    }
    let (_destination, after_the_destination) =
        leading_connection_id(&datagram[CONNECTION_IDS_AT..]);
    let (source, _rest) = leading_connection_id(after_the_destination);
    Some(source.to_vec())
}

/// The connection id at the start of the bytes, after the byte that counts its own, and what follows it.
fn leading_connection_id(bytes: &[u8]) -> (&[u8], &[u8]) {
    let (length, id_first) = bytes.split_first().unwrap();
    id_first.split_at(usize::from(*length))
}

/// Every port of one card, held so that its session binds another one, each answering nothing until the ports are contested.
pub struct HeldPorts([UdpSocket; PORTS_OF_A_CARD]);

impl HeldPorts {
    /// Holds the ports of the card.
    pub fn of(card: &PublicKey) -> Self {
        Self(loopback_ports_of(card).map(|port| {
            let held = UdpSocket::bind(port.socket()).unwrap();
            held.set_nonblocking(true).unwrap();
            held
        }))
    }

    /// Puts the stranger's program behind one port and the card's session behind another, each port counted from 0 in the order a session tries them, the third still answering nothing.
    pub fn contested(
        &self,
        (strangers_port, stranger): (usize, SocketAddr),
        (sessions_port, session): (usize, SocketAddr),
    ) -> ContestedPorts {
        let (heard, dials_the_stranger_heard) = watch::channel(BTreeMap::new());
        let mut passing = JoinSet::new();
        passing.spawn(pass_on(
            Front::between(&self.0[strangers_port], stranger),
            Front::between(&self.0[sessions_port], session),
            heard,
        ));
        ContestedPorts {
            dials_the_stranger_heard,
            _passing: passing,
        }
    }
}

/// The ports of a card once a stranger and its session stand behind two of them, until this is dropped.
pub struct ContestedPorts {
    dials_the_stranger_heard: watch::Receiver<BTreeMap<Vec<u8>, SocketAddr>>,
    _passing: JoinSet<()>,
}

impl ContestedPorts {
    /// Waits until the stranger has heard that many dials from the sockets, whatever any other process sends to its port.
    pub async fn stranger_heard(&self, dials: usize, from: &[SocketAddr]) {
        answered_within(
            STRANGER_HEARS_WITHIN,
            &format!("{dials} dials heard by the stranger"),
            self.dials_the_stranger_heard.clone().wait_for(|heard| {
                let from_the_sockets = heard
                    .values()
                    .filter(|dialer| came_from_one_of(from, **dialer));
                from_the_sockets.count() >= dials
            }),
        )
        .await
        .or_fail_the_test()
        .unwrap();
    }
}

/// One held port and the program behind it, which hears each dialer from a socket of that dialer's own.
struct Front {
    held: UdpSocket,
    wakes: Arc<tokio::net::UdpSocket>,
    behind: SocketAddr,
    toward_the_program: HashMap<SocketAddr, UdpSocket>,
    answering: JoinSet<()>,
}

impl Front {
    /// The held port before the program.
    fn between(held: &UdpSocket, behind: SocketAddr) -> Self {
        Self {
            held: held.try_clone().unwrap(),
            wakes: Arc::new(tokio::net::UdpSocket::from_std(held.try_clone().unwrap()).unwrap()),
            behind,
            toward_the_program: HashMap::new(),
            answering: JoinSet::new(),
        }
    }

    /// The next datagram that has reached the port, none when none waits there now, whether or not the runtime has seen it come.
    fn next_waiting(&self) -> Option<(Vec<u8>, SocketAddr)> {
        let mut datagram = [0; LARGEST_DATAGRAM_BYTES];
        let (bytes, dialer) = self
            .held
            .recv_from(&mut datagram)
            .or_else(|_nothing| self.wakes.try_recv_from(&mut datagram))
            .ok()?;
        Some((datagram[..bytes].to_vec(), dialer))
    }

    /// Hands the program the dialer's datagram, and from the first one on the dialer the program's answers.
    fn pass(&mut self, datagram: &[u8], dialer: SocketAddr) {
        let behind = self.behind;
        let toward_the_program = self.toward_the_program.entry(dialer).or_insert_with(|| {
            let own = UdpSocket::bind(LOOPBACK_ANY_PORT).unwrap();
            own.set_nonblocking(true).unwrap();
            let answers = tokio::net::UdpSocket::from_std(own.try_clone().unwrap()).unwrap();
            let back = Arc::clone(&self.wakes);
            self.answering.spawn(async move {
                let mut answer = [0; LARGEST_DATAGRAM_BYTES];
                loop {
                    let (bytes, _program) = answers.recv_from(&mut answer).await.unwrap();
                    back.send_to(&answer[..bytes], dialer).await.unwrap();
                }
            });
            own
        });
        toward_the_program.send_to(datagram, behind).unwrap();
    }
}

/// Passes on what reaches either port, but to the session nothing of a dial that reached the stranger too: the session hears a dial from its second datagram on, a second after the first, when the stranger has long heard every dial that goes to both.
async fn pass_on(
    mut to_the_stranger: Front,
    mut to_the_session: Front,
    heard_by_the_stranger: watch::Sender<BTreeMap<Vec<u8>, SocketAddr>>,
) {
    let mut dials_whose_first_datagram_was_held_back = BTreeSet::new();
    loop {
        tokio::select! {
            woken = to_the_stranger.wakes.readable() => woken.unwrap(),
            woken = to_the_session.wakes.readable() => woken.unwrap(),
        }
        while let Some((datagram, dialer)) = to_the_stranger.next_waiting() {
            heard_by_the_stranger.send_modify(|heard| {
                if let Some(dial) = dial_of(&datagram) {
                    heard.entry(dial).or_insert(dialer);
                }
            });
            to_the_stranger.pass(&datagram, dialer);
        }
        while let Some((datagram, dialer)) = to_the_session.next_waiting() {
            let is_kept_from_the_session = dial_of(&datagram).is_some_and(|dial| {
                heard_by_the_stranger.borrow().contains_key(&dial)
                    || dials_whose_first_datagram_was_held_back.insert(dial)
            });
            if !is_kept_from_the_session {
                to_the_session.pass(&datagram, dialer);
            }
        }
    }
}
