//! How the port of a card's session is found on this machine beside programs that hold the card's other ports.

use std::net::SocketAddr;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, TransportAddr};

use super::endpoint::DIRECT_ALPN;
use super::loopback::{ANY_LOOPBACK_SOCKET, PORTS_OF_A_CARD, loopback_ports_of};
use super::placement::{EndpointNotBound, bind_on_loopback_socket};
use crate::stream_items::{FuturesUnordered, StreamExt, join_all};

/// An endpoint for each port of a card, none of which ever dials another port of that card: iroh sends the first flight of a dial to every address its endpoint was told for the card, and the first answer, under whatever key, ends or makes the dial.
#[derive(Clone)]
pub(super) struct SessionFinder {
    one_for_each_port: [Endpoint; PORTS_OF_A_CARD],
}

impl SessionFinder {
    /// Binds the endpoints on 127.0.0.1, each under a random key that belongs to no card.
    ///
    /// # Errors
    /// `EndpointNotBound` when no socket can be bound.
    pub(super) async fn bind() -> Result<Self, EndpointNotBound> {
        Ok(Self {
            one_for_each_port: [
                bind_without_a_card().await?,
                bind_without_a_card().await?,
                bind_without_a_card().await?,
            ],
        })
    }

    /// The first socket of this machine to answer as the card, none once every port of the card gave another answer or none.
    pub(super) async fn socket_answering_as(&self, card: PublicKey) -> Option<SocketAddr> {
        let mut asked: FuturesUnordered<_> = self
            .one_for_each_port
            .iter()
            .zip(loopback_ports_of(&card))
            .map(|(endpoint, port)| socket_if_answering_as(card, port.socket(), endpoint))
            .collect();
        while let Some(answered) = asked.next().await {
            if answered.is_some() {
                return answered;
            }
        }
        None
    }

    /// Closes the endpoints.
    pub(super) async fn close(&self) {
        join_all(self.one_for_each_port.iter().map(Endpoint::close)).await;
    }
}

/// The socket, when what listens there proves the card's key to the endpoint.
async fn socket_if_answering_as(
    card: PublicKey,
    socket: SocketAddr,
    endpoint: &Endpoint,
) -> Option<SocketAddr> {
    endpoint
        .connect(
            EndpointAddr::from_parts(card, [TransportAddr::Ip(socket)]),
            DIRECT_ALPN,
        )
        .await
        .is_ok()
        .then_some(socket)
}

/// Binds an endpoint on 127.0.0.1 that belongs to no card and accepts no connection.
async fn bind_without_a_card() -> Result<Endpoint, EndpointNotBound> {
    bind_on_loopback_socket(
        Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        ANY_LOOPBACK_SOCKET,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    impl SessionFinder {
        /// Whether every endpoint has finished its close.
        pub(in crate::net) fn is_closed(&self) -> bool {
            self.one_for_each_port.iter().all(Endpoint::is_closed)
        }

        /// The socket each endpoint dials from.
        pub(in crate::net) fn sockets(&self) -> impl Iterator<Item = SocketAddr> {
            self.one_for_each_port
                .iter()
                .flat_map(Endpoint::bound_sockets)
        }
    }
}
