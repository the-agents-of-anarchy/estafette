//! A session whose network's file is replaced, moved away or held by another program while it runs keeps what it learns of the hosts to itself, through the shipped binary.

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::Duration;

use estafette::config::NetworkConfig;
use estafette::crypto::sign_host_certificate;
use estafette::keys::parse_secret_key;
use estafette::payload::seal_payload;
use estafette::wire::{
    self, Addr, Infrastructure, Payload, SignatureBytes, Version, WirePublicKey, WireRelayUrl,
};
use iroh::SecretKey;
use iroh_gossip::api::Event;

use crate::events_lines::{is_accepted_payload_of, short_id_text};
use crate::local_network::{LocalNetwork, NETWORK};
use crate::member::Member;
use crate::payload_placeholders::{UNSET_MAC, UNSIGNED, wall_clock_ms};
use crate::scratch_machine::KeptFilesPolicy;
use crate::scripted_node::ScriptedNode;

/// The kind of payload a host's record is, as an events line names it.
const INFRASTRUCTURE_PAYLOAD_KIND: &str = "infrastructure";
/// The relay of the host a session hears of after its file was touched, which no resolver answers.
const SECOND_HOST_RELAY: &str = "https://second.estafette.invalid/";
const HOSTS_NOT_SAVED_EVENT: &str = "gossip.known_hosts_not_saved";
/// How long after its signal a stopping session has decided about its network's file at the most where nothing holds the stop up, less than a command waits for a held file.
const STOP_DECIDES_THE_FILE_WITHIN_MS: u64 = 900;
const SIGNAL_RECEIVED_EVENT: &str = "process.signal_received";
const CONFIGURATION_REWRITE_DECIDED_EVENT: &str = "process.configuration_rewrite_decided";
/// How long a member may take to accept a record a neighbor broadcasts.
const RECORD_TAKEN_WITHIN: Duration = Duration::from_secs(20);
const MILLIS_IN_A_SECOND: u64 = 1000;

/// A session of anna in a network with a stand-in host, whose owner key the test holds as the host's own maker does.
struct SessionWithAHost {
    network: LocalNetwork,
    host: ScriptedNode,
    owner: SecretKey,
    anna: Member,
    annas_card: WirePublicKey,
}

impl SessionWithAHost {
    /// Starts the network, its stand-in host and anna, and waits until the host has her as a neighbor.
    #[track_caller]
    fn joined(test_tag: &str) -> Self {
        let network = LocalNetwork::create(test_tag, &KeptFilesPolicy::from_environment());
        let host = network.stand_in_host_of_the_configuration();
        let owner_key_file = network
            .machine()
            .directories()
            .owner_key_file(&NETWORK.parse().unwrap());
        let owner = parse_secret_key(&fs::read_to_string(owner_key_file).unwrap()).unwrap();
        let card = network.create_card("anna");
        let mut anna = network.start_member_on_the_files();
        anna.join_through(&card, &host);
        host.wait_for_neighbor_up(card.id);
        Self {
            network,
            host,
            owner,
            anna,
            annas_card: WirePublicKey::from(card.id),
        }
    }

    /// The network's file on anna's machine.
    fn config_file(&self) -> PathBuf {
        self.network
            .machine()
            .directories()
            .network_config_file(&NETWORK.parse().unwrap())
    }

    /// Moves the network's file and its owner key out of their directory, as the guide gives a network up.
    fn give_the_network_up(&self) {
        let directories = self.network.machine().directories();
        let owner_key_file = directories.owner_key_file(&NETWORK.parse().unwrap());
        for file in [self.config_file(), owner_key_file] {
            let moved = self.network.machine().root.join(file.file_name().unwrap());
            fs::rename(file, moved).unwrap();
        }
    }

    /// Has anna hear of a second host that the owner of her network certified, so that she has something to save.
    #[track_caller]
    fn hears_of_a_second_host(&self) {
        self.hears_of_the_host(
            &SecretKey::generate(),
            wall_clock_ms() / MILLIS_IN_A_SECOND,
            1,
        );
    }

    /// Has anna take a record of the host, certified by the owner of her network, and waits until she has taken that many of its records.
    #[track_caller]
    fn hears_of_the_host(&self, host: &SecretKey, ts: u64, records_taken: usize) {
        let record = Payload::Infrastructure(Infrastructure {
            v: Version::CURRENT,
            host: WirePublicKey::from(host.public()),
            relay: WireRelayUrl::try_from(SECOND_HOST_RELAY.to_owned()).unwrap(),
            addr: Addr::from_endpoint_report([SECOND_HOST_RELAY.to_owned()], []),
            ts,
            cert: SignatureBytes(sign_host_certificate(&self.owner, &host.public()).to_bytes()),
            mac: UNSET_MAC,
            sig: UNSIGNED,
        });
        self.host
            .broadcast(seal_payload(self.network.keys(), host, record).unwrap());
        let host = short_id_text(host);
        self.anna
            .wait_until("record of the second host", RECORD_TAKEN_WITHIN, |lines| {
                let taken = lines
                    .iter()
                    .filter(|line| is_accepted_payload_of(line, INFRASTRUCTURE_PAYLOAD_KIND, &host))
                    .count();
                (taken >= records_taken).then_some(())
            });
    }

    /// How many milliseconds lie between the signal that stopped anna's session and its decision about the network's file.
    #[track_caller]
    fn file_decided_after_ms(&self) -> u64 {
        self.anna.wait_until(
            "a signal and the decision about the file after it",
            RECORD_TAKEN_WITHIN,
            |lines| {
                let at = |event: &str| {
                    lines
                        .iter()
                        .find(|line| line.event == event)
                        .map(|line| line.mono_ms.0)
                };
                let signalled = at(SIGNAL_RECEIVED_EVENT)?;
                let decided = at(CONFIGURATION_REWRITE_DECIDED_EVENT)?;
                Some(decided.saturating_sub(signalled))
            },
        )
    }

    /// Waits until the host has been told that anna is leaving.
    #[track_caller]
    fn host_hears_of_annas_departure(&self) {
        self.host
            .wait_for_events("anna's Departure", RECORD_TAKEN_WITHIN, |events| {
                events.iter().any(|event| {
                    let Event::Received(message) = event else {
                        return false;
                    };
                    matches!(
                        wire::decode::<Payload>(&message.content),
                        Ok(Payload::Departure(departure)) if departure.card == self.annas_card
                    )
                })
            });
    }

    /// Ends anna's session and gives the lines of its run record that say the known hosts were not saved.
    #[track_caller]
    fn ended_saying_of_unsaved_hosts(&mut self) -> Vec<String> {
        self.anna.terminate();
        self.anna.server_mut().wait_for_exit();
        let run_records = self.network.machine().run_records().unwrap();
        run_records
            .iter()
            .flat_map(|record| {
                fs::read_to_string(record)
                    .unwrap()
                    .lines()
                    .filter(|line| line.contains("known hosts were not saved"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[test]
fn spec_3_3_a_session_beside_a_held_network_file_stops_as_soon_as_without_and_says_so_once() {
    let mut session = SessionWithAHost::joined("held");
    let config_file = session.config_file();
    let standing = fs::read(&config_file).unwrap();
    let held = File::options()
        .read(true)
        .write(true)
        .open(&config_file)
        .unwrap();
    held.lock().unwrap();

    session.hears_of_a_second_host();
    let said = session.ended_saying_of_unsaved_hosts();
    let file_decided_after = session.file_decided_after_ms();

    session.host_hears_of_annas_departure();
    assert!(
        file_decided_after < STOP_DECIDES_THE_FILE_WITHIN_MS,
        "the stop decided about the file {file_decided_after} ms after its signal"
    );
    assert!(
        fs::read(&config_file).unwrap() == standing,
        "the held file was written over"
    );
    assert_eq!(
        said,
        [format!(
            "the known hosts were not saved: {}: another program holds the file",
            config_file.display()
        )]
    );
}

#[test]
fn spec_3_3_a_session_of_a_replaced_network_leaves_the_new_one_as_it_stands_and_says_so_once() {
    let mut session = SessionWithAHost::joined("replaced");
    session.give_the_network_up();
    session
        .network
        .machine()
        .type_to_the_keeper(&["network", "create", NETWORK]);
    let config_file = session.config_file();
    let of_the_new_network = fs::read(&config_file).unwrap();

    session.hears_of_a_second_host();
    let said = session.ended_saying_of_unsaved_hosts();

    assert!(
        fs::read(&config_file).unwrap() == of_the_new_network,
        "the new network's file was written over"
    );
    assert_eq!(
        said,
        [format!(
            "the known hosts were not saved: {}: the file is of another network now",
            config_file.display()
        )]
    );
}

#[test]
fn spec_3_3_a_session_whose_file_was_away_puts_the_host_into_it_once_back_at_the_hosts_next_record()
{
    let session = SessionWithAHost::joined("away-and-back");
    let config_file = session.config_file();
    let away = session.network.machine().root.join("away.toml");
    let second = SecretKey::generate();
    let first_ts = wall_clock_ms() / MILLIS_IN_A_SECOND;

    fs::rename(&config_file, &away).unwrap();
    session.hears_of_the_host(&second, first_ts, 1);
    session
        .anna
        .wait_for_event(HOSTS_NOT_SAVED_EVENT, RECORD_TAKEN_WITHIN);
    fs::rename(&away, &config_file).unwrap();
    session.hears_of_the_host(&second, first_ts.saturating_add(1), 2);
    session.hears_of_the_host(&second, first_ts.saturating_add(2), 3);

    let hosts = NetworkConfig::load(&config_file).unwrap().hosts;
    assert!(
        hosts.iter().any(|host| host.relay == SECOND_HOST_RELAY),
        "the file lacks the host: {hosts:?}"
    );
}

#[test]
fn spec_3_3_a_session_whose_networks_file_was_moved_away_makes_none_and_says_so_once() {
    let mut session = SessionWithAHost::joined("movedaway");
    session.give_the_network_up();
    let config_file = session.config_file();

    session.hears_of_a_second_host();
    let said = session.ended_saying_of_unsaved_hosts();

    assert!(!config_file.exists(), "a network's file was made");
    assert_eq!(
        said,
        [format!(
            "the known hosts were not saved: {}: the file is gone",
            config_file.display()
        )]
    );
}
