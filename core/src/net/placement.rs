//! Where a node's endpoint is bound, what it announces and how it goes out: the UDP port and the addresses its user chose for it, if any, its way to its relays, and why an endpoint was not bound there.

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::str::FromStr;
use std::sync::Arc;

use iroh::endpoint::{BindError, Builder, InvalidSocketAddr};

use super::way_to_relays::WayToRelays;
use crate::wire::{MAX_DIRECT_ADDRS_PER_ADDR, is_link_local_v6};

/// The number of the operating system's error for an address family it does not have, `EAFNOSUPPORT`.
const ADDRESS_FAMILY_NOT_SUPPORTED: i32 = if cfg!(target_os = "linux") { 97 } else { 47 };

/// Where a node's endpoint is bound, what it announces and how it goes out to its relays, as its user chose it; the default leaves every port to the operating system, announces what the endpoint finds by itself and goes past every web proxy.
#[derive(Debug, Clone, Default)]
pub struct EndpointPlacement {
    pub udp_port: Option<NonZeroU16>,
    pub announced: AnnouncedAddresses,
    pub way_to_relays: Arc<WayToRelays>,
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

/// Why an endpoint was not bound: its chosen port is held, whether this machine has IPv6 could not be learned, or iroh refused the bind for another reason.
#[derive(Debug)]
pub enum EndpointNotBound {
    PortHeld(HeldPort),
    Ipv6Unknown(io::Error),
    AddressRefused(InvalidSocketAddr),
    Refused(BindError),
}

impl fmt::Display for EndpointNotBound {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortHeld(held) => held.fmt(formatter),
            Self::Ipv6Unknown(source) => {
                write!(
                    formatter,
                    "whether this machine has IPv6 is not known: {source}"
                )
            }
            Self::AddressRefused(source) => source.fmt(formatter),
            Self::Refused(source) => source.fmt(formatter),
        }
    }
}

impl EndpointPlacement {
    /// The builder told each announced address and bound to the chosen port on IPv4 and, where a probe finds IPv6 on this machine, on IPv6, both of them required, or to any port, unprobed, when none is chosen.
    pub(super) fn place(
        &self,
        builder: Builder,
        probe_ipv6: impl FnOnce() -> io::Result<()>,
    ) -> Result<Builder, EndpointNotBound> {
        let builder = self
            .announced
            .0
            .iter()
            .fold(builder, |builder, address| builder.external_addr(*address));
        let Some(port) = self.udp_port else {
            return Ok(builder);
        };
        let on_ipv4 = builder
            .bind_addr((Ipv4Addr::UNSPECIFIED, port.get()))
            .map_err(EndpointNotBound::AddressRefused)?;
        if has_ipv6(probe_ipv6()).map_err(EndpointNotBound::Ipv6Unknown)? {
            on_ipv4
                .bind_addr((Ipv6Addr::UNSPECIFIED, port.get()))
                .map_err(EndpointNotBound::AddressRefused)
        } else {
            Ok(on_ipv4)
        }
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

/// The UDP ports an endpoint had, one for each family, none for a family it had no socket on or whose port is left to the operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PortsHad {
    ipv4: Option<NonZeroU16>,
    ipv6: Option<NonZeroU16>,
}

impl PortsHad {
    /// The ports of an endpoint's bound sockets.
    pub(super) fn of(bound: &[SocketAddr]) -> Self {
        let port_on = |is_of_the_family: fn(&SocketAddr) -> bool| {
            bound
                .iter()
                .find(|socket| is_of_the_family(socket))
                .and_then(|socket| NonZeroU16::new(socket.port()))
        };
        Self {
            ipv4: port_on(SocketAddr::is_ipv4),
            ipv6: port_on(SocketAddr::is_ipv6),
        }
    }

    /// The ports to try in turn: both, then each alone, for one of them may be held.
    pub(super) const fn both_then_each_alone(self) -> [Self; 3] {
        [
            self,
            Self { ipv6: None, ..self },
            Self { ipv4: None, ..self },
        ]
    }

    /// The builder bound to these ports, both of them required, and to any port on a family that has none here.
    pub(super) fn place(self, builder: Builder) -> Result<Builder, EndpointNotBound> {
        let sockets = [
            self.ipv4
                .map(|port| SocketAddr::from((Ipv4Addr::UNSPECIFIED, port.get()))),
            self.ipv6
                .map(|port| SocketAddr::from((Ipv6Addr::UNSPECIFIED, port.get()))),
        ];
        sockets
            .into_iter()
            .flatten()
            .try_fold(builder, Builder::bind_addr)
            .map_err(EndpointNotBound::AddressRefused)
    }
}

/// Binds any free port on IPv6 and releases it at once, which a machine without IPv6 refuses.
pub(super) fn bind_any_ipv6_port() -> io::Result<()> {
    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).map(drop)
}

/// Whether the machine has IPv6, by what a probe of it answered: an error that names no missing address family or address says nothing of it, and stays an error.
fn has_ipv6(probed: io::Result<()>) -> io::Result<bool> {
    match probed {
        Ok(()) => Ok(true),
        Err(refusal)
            if refusal.raw_os_error() == Some(ADDRESS_FAMILY_NOT_SUPPORTED)
                || refusal.kind() == io::ErrorKind::AddrNotAvailable =>
        {
            Ok(false)
        }
        Err(refusal) => Err(refusal),
    }
}

#[cfg(test)]
mod tests {
    use iroh::Endpoint;
    use iroh::endpoint::presets;

    use super::*;
    use crate::udp_port_for_one_test::udp_port_for_one_test;

    /// The numbers of the operating system's errors for an address family it does not have and for an address no interface has, `EAFNOSUPPORT` and `EADDRNOTAVAIL`.
    const IPV6_ABSENT_ERRORS: [i32; 2] = if cfg!(target_os = "linux") {
        [97, 99]
    } else {
        [47, 49]
    };
    /// The numbers of the operating system's errors, all of macOS's and most of Linux's.
    const ERROR_NUMBERS: std::ops::RangeInclusive<i32> = 1..=106;

    fn placement_on(port: NonZeroU16) -> EndpointPlacement {
        EndpointPlacement {
            udp_port: Some(port),
            ..EndpointPlacement::default()
        }
    }

    #[tokio::test]
    async fn member_wishes_decision_6_a_machine_without_ipv6_binds_the_port_on_ipv4_alone() {
        for number in IPV6_ABSENT_ERRORS {
            let port = udp_port_for_one_test();

            let endpoint = placement_on(port)
                .place(Endpoint::builder(presets::Minimal), || {
                    Err(io::Error::from_raw_os_error(number))
                })
                .unwrap()
                .bind()
                .await
                .unwrap();

            let on_the_port: Vec<SocketAddr> = endpoint
                .bound_sockets()
                .into_iter()
                .filter(|bound| bound.port() == port.get())
                .collect();
            assert_eq!(
                on_the_port,
                [SocketAddr::from((Ipv4Addr::UNSPECIFIED, port.get()))],
                "error {number}"
            );
        }
    }

    #[test]
    fn member_wishes_decision_6_a_probe_error_that_does_not_say_ipv6_is_absent_refuses_the_bind() {
        for number in ERROR_NUMBERS.filter(|number| !IPV6_ABSENT_ERRORS.contains(number)) {
            let placed = placement_on(udp_port_for_one_test())
                .place(Endpoint::builder(presets::Minimal), || {
                    Err(io::Error::from_raw_os_error(number))
                });

            assert!(
                matches!(&placed, Err(EndpointNotBound::Ipv6Unknown(source)) if source.raw_os_error() == Some(number)),
                "error {number} was taken for a machine without IPv6"
            );
        }
    }
}
