use std::process::Command;
use std::time::Duration;

use estafette::cli::host_setup::{HOST_SETUP_VARIABLE, RUN_PREPARED_HOST_COMMAND};
use estafette::config::NetworkConfig;
use estafette::invite::render_host_line;
use estafette::wire::{HostAddr, Version, WireRelayUrl};
use iroh::EndpointId;
use serde_json::Value;

use crate::events_lines::{KIND_FIELD, PEER_FIELD, short_id_of_node};
use crate::host_behind_a_proxy::{
    ADDRESS_LINE_WITHIN, BEHIND_PROXY_OPTION, DOMAIN_LEADING_NOWHERE, HEALTH_PATH, HOST_LABEL,
    HTTP_OK, RunningHost, free_tcp_port, status_line_of,
};
use crate::local_network::{AMY_CARD, AMY_HANDLE, LocalNetwork, NETWORK};
use crate::member::{LOOPBACK, loopback_address};
use crate::scratch_machine::{KeptFilesPolicy, ScratchMachine};

/// The event a member records for each payload it takes from the topic (spec/observability.md decision 6).
const PAYLOAD_ACCEPTED_EVENT: &str = "gossip.payload_accepted";
/// The kind of the record a host broadcasts (spec 3.7).
const INFRASTRUCTURE_KIND: &str = "infrastructure";
/// How long a member may take to hear a host's record once a node they both know links them: chosen, not measured, far above the 5 s between two records.
const RECORD_HEARD_WITHIN: Duration = Duration::from_secs(30);

/// A network on its owner's machine with one host prepared for it, and the fresh machine that host is to run on.
struct PreparedHost {
    owner: LocalNetwork,
    setup_line: String,
    machine: ScratchMachine,
}

impl PreparedHost {
    /// Creates a network and prepares a host of the domain leading nowhere for it by the binary's own commands.
    fn of_a_fresh_network(test_tag: &str) -> Self {
        let kept_files_policy = KeptFilesPolicy::from_environment();
        let owner = LocalNetwork::create(test_tag, &kept_files_policy);
        let setup_line =
            owner
                .machine()
                .run(&["network", "prepare-host", NETWORK, DOMAIN_LEADING_NOWHERE]);
        let machine = ScratchMachine::fresh(&format!("{test_tag}h"), NETWORK, &kept_files_policy);
        Self {
            owner,
            setup_line: setup_line.trim_end().to_owned(),
            machine,
        }
    }

    /// The node id the owner's file gives the prepared host.
    fn host_id(&self) -> EndpointId {
        let config_file = self
            .owner
            .machine()
            .directories()
            .network_config_file(&NETWORK.parse().unwrap());
        let config = NetworkConfig::load(&config_file).unwrap();
        EndpointId::from_bytes(config.hosts[0].id.as_bytes()).unwrap()
    }

    /// Starts the prepared host behind a proxy and waits for the line it prints at its start.
    #[track_caller]
    fn started(&self, port: u16) -> RunningHost {
        let (process, printed) = self.machine.start_printing_lines(
            &mut self.command(port),
            HOST_LABEL,
            ADDRESS_LINE_WITHIN,
        );
        RunningHost { process, printed }
    }

    /// The command that runs the prepared host from its setup line, its relay on the loopback port.
    fn command(&self, port: u16) -> Command {
        let mut command = self.machine.command();
        command
            .args([RUN_PREPARED_HOST_COMMAND, &LOOPBACK.to_string()])
            .args([BEHIND_PROXY_OPTION, &port.to_string()])
            .env(HOST_SETUP_VARIABLE, &self.setup_line);
        command
    }
}

#[test]
fn host_from_one_line_decision_5_a_fresh_machine_given_the_line_serves_a_relay_and_a_member_hears_its_record()
 {
    let prepared = PreparedHost::of_a_fresh_network("o1");
    let port = free_tcp_port();

    let running = prepared.started(port);

    assert_eq!(status_line_of(port, HEALTH_PATH, ""), HTTP_OK);
    let host_id = prepared.host_id();
    let address_line = render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: host_id.into(),
        relay: WireRelayUrl::try_from(format!("https://{DOMAIN_LEADING_NOWHERE}/")).unwrap(),
    })
    .unwrap();
    assert_eq!(running.printed.recv().unwrap().1, address_line);
    let stand_in = prepared.owner.stand_in_host();
    stand_in.admit(loopback_address(
        host_id,
        &running.udp_ports_once_its_endpoint_is_bound(),
    ));
    let amy_card = prepared.owner.create_card(AMY_CARD, AMY_HANDLE);
    let mut amy = prepared.owner.start_member();
    amy.init_through(&amy_card, &stand_in);
    let host_named = Value::from(short_id_of_node(host_id));
    amy.wait_until("the host's record", RECORD_HEARD_WITHIN, |lines| {
        lines
            .iter()
            .any(|line| {
                line.event == PAYLOAD_ACCEPTED_EVENT
                    && line.value(KIND_FIELD) == Some(&Value::from(INFRASTRUCTURE_KIND))
                    && line.value(PEER_FIELD) == Some(&host_named)
            })
            .then_some(())
    });
}
