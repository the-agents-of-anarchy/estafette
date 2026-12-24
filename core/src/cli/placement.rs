//! The flags that place a command's endpoint and name the addresses it announces, each refused as a usage error when no endpoint could be bound to it or reached at it.

use std::num::NonZeroU16;

use clap::error::ErrorKind;
use clap::{ArgMatches, Args, Command, FromArgMatches};

use crate::net::placement::{AnnouncedAddress, AnnouncedAddresses, EndpointPlacement};

/// The flags that say where a command's endpoint is bound and what it announces.
#[derive(Debug, Clone, Args)]
pub struct PlacementArgs {
    /// The UDP port this member's endpoint binds, 1 to 65535, on IPv4 and, where this machine has it, on IPv6, kept for the life of the process; init fails while another process holds it; any free port when left out
    #[arg(long, value_name = "PORT")]
    udp_port: Option<NonZeroU16>,
    #[command(flatten)]
    announced: AnnouncedAddresses,
}

impl From<PlacementArgs> for EndpointPlacement {
    fn from(arguments: PlacementArgs) -> Self {
        Self {
            udp_port: arguments.udp_port,
            announced: arguments.announced,
            ..Self::default()
        }
    }
}

/// The flag given once for each announced address, before their number is checked.
#[derive(Args)]
struct AnnounceFlag {
    /// An address other members can reach this member at, announced as given, before every address its endpoint finds by itself; up to 8, one a flag, each an IP address and a port such as 203.0.113.7:4242, the IPv6 ones in square brackets; refused: a host name, an unspecified or link-local IPv6 address, and port 0; nothing checks that it is reachable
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
