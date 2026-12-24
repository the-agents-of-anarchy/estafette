//! The flags that place a command's endpoint, refused as usage errors when they name nothing an endpoint can be bound to.

use std::num::NonZeroU16;

use clap::Args;

use crate::net::placement::EndpointPlacement;

/// The flags that say where a command's endpoint is bound.
#[derive(Debug, Clone, Args)]
pub struct PlacementArgs {
    /// The UDP port this member's endpoint binds, 1 to 65535, on IPv4 and, where this machine has it, on IPv6, kept for the life of the process; init fails while another process holds it; any free port when left out
    #[arg(long, value_name = "PORT")]
    udp_port: Option<NonZeroU16>,
}

impl From<PlacementArgs> for EndpointPlacement {
    fn from(arguments: PlacementArgs) -> Self {
        Self {
            udp_port: arguments.udp_port,
        }
    }
}
