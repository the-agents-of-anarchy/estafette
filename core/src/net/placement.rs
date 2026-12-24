//! Where a node's endpoint is bound: the UDP port its user chose for it, if any, and why an endpoint was not bound there.

use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
use std::num::NonZeroU16;

use iroh::endpoint::{BindError, Builder, InvalidSocketAddr};

/// Where a node's endpoint is bound, as its user chose it; the default leaves every port to the operating system.
#[derive(Debug, Clone, Default)]
pub struct EndpointPlacement {
    pub udp_port: Option<NonZeroU16>,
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
    /// The builder bound to the chosen port on IPv4 and, where this machine has it, on IPv6, both of them required, or the builder as it is when no port is chosen.
    pub(super) fn place(&self, builder: Builder) -> Result<Builder, EndpointNotBound> {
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
