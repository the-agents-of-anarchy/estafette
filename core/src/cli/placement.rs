//! The flags that place a command's endpoint and name the addresses it announces, each refused as a usage error when no endpoint could be bound to it or reached at it, or when the network names no host.

use std::fmt;
use std::num::NonZeroU16;

use clap::error::ErrorKind;
use clap::{ArgMatches, Args, Command, FromArgMatches};

use super::network::GUIDE_ADDRESS;
use crate::cli::lines::add_host_command;
use crate::config::NetworkConfig;
use crate::handle::Handle;
use crate::net::placement::{
    AnnouncedAddress, AnnouncedAddresses, ChosenPlacement, EndpointPlacement,
};
use crate::node::ReadRegistryKeys;
use crate::program::Program;

/// Where a node of the network is bound: on loopback alone when the network names no host, else as chosen.
pub(super) fn placement_of(config: &NetworkConfig, chosen: ChosenPlacement) -> EndpointPlacement {
    if config.hosts.is_empty() {
        EndpointPlacement::OnLoopbackAlone
    } else {
        EndpointPlacement::OnEveryAddress(chosen)
    }
}

/// What a node bound there reads the registry's keys with: the reader on loopback alone, where it dials the cards, and none on every address.
#[must_use]
pub fn registry_reader_at(
    placement: &EndpointPlacement,
    read_registry_keys: ReadRegistryKeys,
) -> Option<ReadRegistryKeys> {
    match placement {
        EndpointPlacement::OnEveryAddress(_) => None,
        EndpointPlacement::OnLoopbackAlone => Some(read_registry_keys),
    }
}

/// A text that is no UDP port a person can choose.
#[derive(Debug)]
struct NotAChosenPort;

impl fmt::Display for NotAChosenPort {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "a port is a number from {} to {}; leave the option out for any free port",
            NonZeroU16::MIN,
            NonZeroU16::MAX
        )
    }
}

impl std::error::Error for NotAChosenPort {}

/// The UDP port the text names.
fn chosen_port(text: &str) -> Result<NonZeroU16, NotAChosenPort> {
    text.parse().map_err(|_unparsed| NotAChosenPort)
}

/// The flags that say where a command's endpoint is bound and what it announces.
#[derive(Debug, Clone, Args)]
pub struct PlacementArgs {
    /// The UDP port this member's endpoint binds, 1 to 65535, on IPv4 and, where this machine has it, on IPv6, kept for the life of the process; a join fails while another process holds it; any free port when left out; refused in a network that names no host
    #[arg(long, value_name = "PORT", value_parser = chosen_port)]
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
        self.placement_unless_refused(config, || FlagsWithoutAHost::NoHostIn(network.clone()))
    }

    /// Where an endpoint of a network that a keeper handed over is bound, by the rule of `placement_in`.
    ///
    /// # Errors
    /// `FlagsWithoutAHost` when a flag is given and the network names no host.
    pub fn placement_in_a_network_of_a_keeper(
        self,
        config: &NetworkConfig,
    ) -> Result<EndpointPlacement, FlagsWithoutAHost> {
        self.placement_unless_refused(config, || FlagsWithoutAHost::NoHostInTheNetworkOfAKeeper)
    }

    /// Where an endpoint of the network is bound, or the refusal when a flag is given and the network names no host.
    fn placement_unless_refused(
        self,
        config: &NetworkConfig,
        refusal: impl FnOnce() -> FlagsWithoutAHost,
    ) -> Result<EndpointPlacement, FlagsWithoutAHost> {
        let refused = self.refused_when_given(refusal);
        let chosen = ChosenPlacement {
            udp_port: self.udp_port,
            announced: self.announced,
        };
        match placement_of(config, chosen) {
            on_every_address @ EndpointPlacement::OnEveryAddress(_) => Ok(on_every_address),
            on_loopback @ EndpointPlacement::OnLoopbackAlone => refused.map(|()| on_loopback),
        }
    }

    /// Refuses every flag given for a member of the network, which this machine does not have yet.
    ///
    /// # Errors
    /// `FlagsWithoutAHost` when a flag is given.
    pub fn refuse_without_a_network(&self, network: &Handle) -> Result<(), FlagsWithoutAHost> {
        self.refused_when_given(|| FlagsWithoutAHost::NoNetworkYet(network.clone()))
    }

    /// The refusal when either flag is given.
    fn refused_when_given(
        &self,
        refusal: impl FnOnce() -> FlagsWithoutAHost,
    ) -> Result<(), FlagsWithoutAHost> {
        if self.udp_port.is_none() && self.announced.is_empty() {
            Ok(())
        } else {
            Err(refusal())
        }
    }
}

/// What is told of a network that names no host to whoever gives such a flag, and what to do about it.
const NAMES_NO_HOST_FOR_THE_FLAGS: &str = "names no host, so nobody elsewhere can meet its sessions: leave them out, or give the network a host first";

/// A port or an address to announce, given where no host can be known.
#[derive(Debug)]
pub enum FlagsWithoutAHost {
    /// The machine has the network, which names no host.
    NoHostIn(Handle),
    /// The keeper handed over a network that names no host.
    NoHostInTheNetworkOfAKeeper,
    /// The machine has no network, and this is the one a session would make.
    NoNetworkYet(Handle),
}

impl fmt::Display for FlagsWithoutAHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("--udp-port and --announce serve members of other machines, and ")?;
        match self {
            Self::NoHostIn(network) => write!(
                formatter,
                "the network {network} {NAMES_NO_HOST_FOR_THE_FLAGS}: set one up as {GUIDE_ADDRESS}#set-up-a-host shows, and add it with `{}`",
                add_host_command(Program::Estafette, network),
                network = network.as_str()
            ),
            Self::NoHostInTheNetworkOfAKeeper => write!(
                formatter,
                "the network that the keeper keeps {NAMES_NO_HOST_FOR_THE_FLAGS}, as {GUIDE_ADDRESS}#set-up-a-host shows"
            ),
            Self::NoNetworkYet(network) => write!(
                formatter,
                "no network `{network}` is here yet: leave them out, or make it with a host first: {}, then set up a host as {GUIDE_ADDRESS}#set-up-a-host shows, and add it with `{}`",
                Program::Estafette.create_network_command(network.as_str()),
                add_host_command(Program::Estafette, network),
                network = network.as_str()
            ),
        }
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
