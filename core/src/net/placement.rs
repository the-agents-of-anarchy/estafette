//! Where a node's endpoint is bound and what it announces: the UDP port and the addresses its user chose for it, if any, and why an endpoint was not bound there.

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::str::FromStr;

use iroh::endpoint::{BindError, Builder, InvalidSocketAddr};

use crate::wire::{MAX_DIRECT_ADDRS_PER_ADDR, is_link_local_v6};

/// Where a node's endpoint is bound and what it announces, as its user chose it; the default leaves every port to the operating system and announces what the endpoint finds by itself.
#[derive(Debug, Clone, Default)]
pub struct EndpointPlacement {
    pub udp_port: Option<NonZeroU16>,
    pub announced: AnnouncedAddresses,
}

/// An address a node announces as given: an IP address and a port a peer can dial, whether or not anything answers there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnnouncedAddress(SocketAddr);

/// Why a text is no address a node can announce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressNotAnnounced {
    NotAnIpAddressAndPort,
    Unspecified,
    LinkLocalIpv6,
    PortZero,
}

impl fmt::Display for AddressNotAnnounced {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NotAnIpAddressAndPort => {
                "an announced address is an IP address and a port, such as 203.0.113.7:4242 or [2001:db8::7]:4242, never a host name"
            }
            Self::Unspecified => "no peer can dial an unspecified address",
            Self::LinkLocalIpv6 => {
                "no peer can dial a link-local IPv6 address, whose interface an announcement does not carry"
            }
            Self::PortZero => "no peer can dial port 0",
        })
    }
}

impl std::error::Error for AddressNotAnnounced {}

impl FromStr for AnnouncedAddress {
    type Err = AddressNotAnnounced;

    fn from_str(text: &str) -> Result<Self, AddressNotAnnounced> {
        let address: SocketAddr = text
            .parse()
            .map_err(|_unparsed| AddressNotAnnounced::NotAnIpAddressAndPort)?;
        if address.ip().to_canonical().is_unspecified() {
            Err(AddressNotAnnounced::Unspecified)
        } else if is_link_local_v6(&address) {
            Err(AddressNotAnnounced::LinkLocalIpv6)
        } else if address.port() == 0 {
            Err(AddressNotAnnounced::PortZero)
        } else {
            Ok(Self(address))
        }
    }
}

/// The addresses a node announces in the order given, no more than one wire address carries.
#[derive(Debug, Clone, Default)]
pub struct AnnouncedAddresses(Vec<SocketAddr>);

/// More announced addresses than one wire address carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyAnnounced {
    given: usize,
}

impl fmt::Display for TooManyAnnounced {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a member announces at most {MAX_DIRECT_ADDRS_PER_ADDR} addresses, and {} were given",
            self.given
        )
    }
}

impl TryFrom<Vec<AnnouncedAddress>> for AnnouncedAddresses {
    type Error = TooManyAnnounced;

    fn try_from(given: Vec<AnnouncedAddress>) -> Result<Self, TooManyAnnounced> {
        if given.len() > MAX_DIRECT_ADDRS_PER_ADDR {
            return Err(TooManyAnnounced { given: given.len() });
        }
        Ok(Self(given.into_iter().map(|address| address.0).collect()))
    }
}

impl AnnouncedAddresses {
    /// Every announced address, in the order given, then each address found that is not among them.
    pub(super) fn before(&self, found: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
        let mut addresses = self.0.clone();
        addresses.extend(
            found
                .into_iter()
                .filter(|address| !self.0.contains(address)),
        );
        addresses
    }
}

/// A UDP port another process holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldPort(pub NonZeroU16);

impl fmt::Display for HeldPort {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "another process holds UDP port {}", self.0)
    }
}

/// Why an endpoint was not bound: its chosen port is held, or iroh refused the bind for another reason.
#[derive(Debug)]
pub enum EndpointNotBound {
    PortHeld(HeldPort),
    AddressRefused(InvalidSocketAddr),
    Refused(BindError),
}

impl fmt::Display for EndpointNotBound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortHeld(held) => held.fmt(formatter),
            Self::AddressRefused(source) => source.fmt(formatter),
            Self::Refused(source) => source.fmt(formatter),
        }
    }
}

impl EndpointPlacement {
    /// The builder told each announced address and bound to the chosen port on IPv4 and, where this machine has it, on IPv6, both of them required, or to any port when none is chosen.
    pub(super) fn place(&self, builder: Builder) -> Result<Builder, EndpointNotBound> {
        let builder = self
            .announced
            .0
            .iter()
            .fold(builder, |builder, address| builder.external_addr(*address));
        let Some(port) = self.udp_port else {
            return Ok(builder);
        };
        let on_ipv4 = builder.bind_addr((Ipv4Addr::UNSPECIFIED, port.get()));
        if machine_has_ipv6() {
            on_ipv4.and_then(|builder| builder.bind_addr((Ipv6Addr::UNSPECIFIED, port.get())))
        } else {
            on_ipv4
        }
        .map_err(EndpointNotBound::AddressRefused)
    }

    /// Why the bind iroh refused failed: the chosen port is held, or whatever iroh says.
    pub(super) fn not_bound(&self, refusal: BindError) -> EndpointNotBound {
        match (self.udp_port, &refusal) {
            (Some(port), BindError::Sockets { source, .. })
                if source.kind() == io::ErrorKind::AddrInUse =>
            {
                EndpointNotBound::PortHeld(HeldPort(port))
            }
            _ => EndpointNotBound::Refused(refusal),
        }
    }
}

/// Whether this machine has IPv6, learned by binding any free port on it and releasing it at once.
fn machine_has_ipv6() -> bool {
    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).is_ok()
}
