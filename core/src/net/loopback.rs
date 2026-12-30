//! Where a member of a network without a host listens: a UDP port of 127.0.0.1 that follows from its card, so every other session of its machine can work the port out.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;

use iroh::PublicKey;

/// The context the ports are derived under, which no other derivation of the program uses.
const PORT_DERIVATION_CONTEXT: &str = "estafette loopback port v1";
/// The lowest port a card derives.
const LOWEST_PORT: u16 = 20_000;
/// How many ports a card's are drawn from, all of them below the ports macOS and Linux hand out by themselves.
const PORTS_DRAWN_FROM: NonZeroU16 = NonZeroU16::new(12_000).unwrap();
/// The byte that sets each port of one card apart, in the order its session tries them.
const PORT_COUNTERS: [u8; 3] = [0, 1, 2];
/// How many ports a card derives.
pub(super) const PORTS_OF_A_CARD: usize = PORT_COUNTERS.len();

/// The socket of 127.0.0.1 that asks the operating system for any free port.
pub(super) const ANY_LOOPBACK_SOCKET: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

/// A UDP port of 127.0.0.1 that a card derives, never one a user chose or the operating system picked.
#[derive(Clone, Copy)]
pub struct LoopbackPort(u16);

impl LoopbackPort {
    /// The port the card derives with the counter.
    fn derived_from(card: &PublicKey, counter: u8) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(PORT_DERIVATION_CONTEXT);
        hasher.update(card.as_bytes());
        hasher.update(&[counter]);
        let [first, second, ..] = *hasher.finalize().as_bytes();
        let drawn = u16::from_le_bytes([first, second]) % PORTS_DRAWN_FROM;
        Self(LOWEST_PORT.saturating_add(drawn))
    }

    /// The socket of this machine at the port.
    #[must_use]
    pub fn socket(self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.0))
    }
}

/// The ports a member holding the card may listen at, in the order its session tries them.
#[must_use]
pub fn loopback_ports_of(card: &PublicKey) -> [LoopbackPort; PORTS_OF_A_CARD] {
    PORT_COUNTERS.map(|counter| LoopbackPort::derived_from(card, counter))
}

/// The address on this machine a member holding the card is dialed at in a network without a host: 127.0.0.1 at each UDP port its session may have bound.
#[cfg(test)]
pub(crate) fn loopback_address_of(card: PublicKey) -> iroh::EndpointAddr {
    iroh::EndpointAddr::from_parts(
        card,
        loopback_ports_of(&card).map(|port| iroh::TransportAddr::Ip(port.socket())),
    )
}

#[cfg(test)]
mod tests {
    use iroh::SecretKey;

    use super::*;
    use crate::crypto::KEY_LEN;
    use crate::port_for_one_test::PORTS_NOBODY_ELSE_HANDS_OUT;
    use crate::seeded_draws::Draws;

    const _: () = assert!(PORTS_NOBODY_ELSE_HANDS_OUT.end <= LOWEST_PORT);

    /// Two public keys of RFC 8032, section 7.1, each with the ports a BLAKE3 written apart from the `blake3` crate, and checked against the published BLAKE3 vectors, works out for it.
    const PORTS_WORKED_OUT_APART: [(&str, [u16; 3]); 2] = [
        (
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            [21817, 28184, 30507],
        ),
        (
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            [26253, 26330, 23316],
        ),
    ];

    /// The sockets of 127.0.0.1 at the ports, in the order an address lists its sockets.
    fn loopback_sockets(mut ports: [u16; 3]) -> Vec<SocketAddr> {
        ports.sort_unstable();
        ports
            .map(|port| SocketAddr::from(([127, 0, 0, 1], port)))
            .to_vec()
    }

    #[test]
    fn network_on_one_machine_decision_2_a_card_is_dialed_on_127_0_0_1_at_the_three_ports_its_key_derives()
     {
        for (key, ports) in PORTS_WORKED_OUT_APART {
            let card: PublicKey = key.parse().unwrap();

            let address = loopback_address_of(card);

            assert_eq!(address.id, card);
            assert_eq!(
                address.ip_addrs().copied().collect::<Vec<_>>(),
                loopback_sockets(ports),
                "{key}"
            );
            assert_eq!(address.relay_urls().count(), 0, "{key}");
        }
    }

    #[test]
    fn network_on_one_machine_decision_2_a_session_tries_the_ports_of_its_card_in_the_order_their_counters_count()
     {
        for (key, ports) in PORTS_WORKED_OUT_APART {
            let card: PublicKey = key.parse().unwrap();

            assert_eq!(
                loopback_ports_of(&card).map(|port| port.socket().port()),
                ports,
                "{key}"
            );
        }
    }

    #[test]
    fn network_on_one_machine_decision_2_every_port_of_every_card_is_from_20000_through_31999() {
        const SEEDED_CARDS: u64 = 4000;
        const CARDS_ENOUGH_TO_COME_NEAR_BOTH_ENDS_WITHIN: u16 = 50;
        let mut derived = Vec::new();
        for seed in 0..SEEDED_CARDS {
            let mut draws = Draws::seeded(seed);
            let card = SecretKey::from_bytes(&[(); KEY_LEN].map(|()| draws.byte())).public();
            derived.extend(loopback_address_of(card).ip_addrs().map(SocketAddr::port));
        }

        let lowest = derived.iter().copied().min().unwrap();
        let highest = derived.iter().copied().max().unwrap();

        assert!((20_000..20_000 + CARDS_ENOUGH_TO_COME_NEAR_BOTH_ENDS_WITHIN).contains(&lowest));
        assert!((32_000 - CARDS_ENOUGH_TO_COME_NEAR_BOTH_ENDS_WITHIN..32_000).contains(&highest));
    }
}
