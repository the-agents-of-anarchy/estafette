//! The flags that place a command's endpoint and name the addresses it announces, each refused as a usage error when no endpoint could be bound to it or reached at it, or when the network names no host.

use std::fmt;
use std::num::NonZeroU16;

use clap::error::ErrorKind;
use clap::{ArgMatches, Args, Command, FromArgMatches};

use crate::cli::lines::HOST_LINE_PLACEHOLDER;
use crate::config::NetworkConfig;
use crate::handle::Handle;
use crate::net::placement::{
    AnnouncedAddress, AnnouncedAddresses, ChosenPlacement, EndpointPlacement,
};

/// The flags that say where a command's endpoint is bound and what it announces.
#[derive(Debug, Clone, Args)]
pub struct PlacementArgs {
    /// The UDP port this member's endpoint binds, 1 to 65535, on IPv4 and, where this machine has it, on IPv6, kept for the life of the process; init fails while another process holds it; any free port when left out; refused in a network that names no host
    #[arg(long, value_name = "PORT")]
    udp_port: Option<NonZeroU16>,
    #[command(flatten)]
    announced: AnnouncedAddresses,
}

impl PlacementArgs {
    /// Where an endpoint of the network is bound: as the flags say when the network names a host, on loopback alone when it names none.
    ///
    /// # Errors
    /// `FlagsWithoutAHost` when a flag is given and the network names no host.
    pub fn placement_in(
        self,
        network: &Handle,
        config: &NetworkConfig,
    ) -> Result<EndpointPlacement, FlagsWithoutAHost> {
        if config.hosts.is_empty() {
            self.refuse_without_a_host(network)
                .map(|()| EndpointPlacement::OnLoopbackAlone)
        } else {
            Ok(EndpointPlacement::OnEveryAddress(ChosenPlacement {
                udp_port: self.udp_port,
                announced: self.announced,
            }))
        }
    }

    /// Refuses every flag given for a member of the network, which names no host.
    ///
    /// # Errors
    /// `FlagsWithoutAHost` when a flag is given.
    pub fn refuse_without_a_host(&self, network: &Handle) -> Result<(), FlagsWithoutAHost> {
        if self.udp_port.is_none() && self.announced.is_empty() {
            Ok(())
        } else {
            Err(FlagsWithoutAHost {
                network: network.clone(),
            })
        }
    }
}

/// A port or an address to announce, given for a member of a network that names no host.
#[derive(Debug)]
pub struct FlagsWithoutAHost {
    network: Handle,
}

impl fmt::Display for FlagsWithoutAHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "--udp-port and --announce serve members of other machines, and the network {network} names no host, so its sessions meet only here: leave them out, or give the network a host first with `estafette network add-host {network} '{HOST_LINE_PLACEHOLDER}'`",
            network = self.network.as_str()
        )
    }
}

impl std::error::Error for FlagsWithoutAHost {}

/// The flag given once for each announced address, before their number is checked.
#[derive(Args)]
struct AnnounceFlag {
    /// An address other members can reach this member at, announced as given, before every address its endpoint finds by itself; up to 8, one a flag, each an IP address and a port such as 203.0.113.7:4242, the IPv6 ones in square brackets; refused: a host name, an unspecified or link-local IPv6 address, port 0, and any address in a network that names no host; nothing checks that it is reachable
    #[arg(long, value_name = "IP:PORT")]
    announce: Vec<AnnouncedAddress>,
}

impl Args for AnnouncedAddresses {
    fn augment_args(command: Command) -> Command {
        AnnounceFlag::augment_args(command)
    }

    fn augment_args_for_update(command: Command) -> Command {
        AnnounceFlag::augment_args_for_update(command)
    }
}

impl FromArgMatches for AnnouncedAddresses {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, clap::Error> {
        Self::try_from(AnnounceFlag::from_arg_matches(matches)?.announce)
            .map_err(|refused| clap::Error::raw(ErrorKind::TooManyValues, refused))
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), clap::Error> {
        *self = Self::from_arg_matches(matches)?;
        Ok(())
    }
}
