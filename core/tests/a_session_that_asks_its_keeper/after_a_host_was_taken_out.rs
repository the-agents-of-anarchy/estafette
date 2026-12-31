//! A host that a person took out at the keeper while it still runs, decision 3 of spec/a-host-is-given-up.md: whatever a session that knows it hears of it, it stays out at the domain it had, and comes back at another one or by its line.

use std::net::Ipv4Addr;

use estafette::invite::render_host_line;
use iroh::{EndpointAddr, TransportAddr};

use super::keeping_the_hosts::{
    FIRST_RELAY, Host, KEEP_NETWORK, REBOUND, SECOND_RELAY, TAKEN_HOST, wall_clock_seconds,
};
use super::*;
use crate::port_for_one_test::port_for_one_test;

/// The domain of the first relay, at which the host stood that is taken out.
const FIRST_DOMAIN: &str = "relay-one.estafette.invalid";
/// The relay that the host moves to.
const RELAY_MOVED_TO: &str = "https://relay-moved.estafette.invalid/";

/// A session that knows a host which was taken out at its keeper after the network's text or an invitation named it, beside another host that tells it whatever the test wants told.
struct SessionThatKnowsTheHost {
    home: Home,
    anna: Session,
    beside_anna: Host,
    taken_out: SecretKey,
}

/// Whence the session knows the host.
#[derive(Clone, Copy)]
enum KnownFrom {
    /// The network's file, from which it was taken out while the session ran.
    TheFileBefore,
    /// An invitation that was printed before, by which the session started afterwards.
    AnInvitationPrintedBefore,
}

impl SessionThatKnowsTheHost {
    /// The session beside a keeper whose file names the other host alone.
    fn started(tag: &str, known_from: KnownFrom) -> Self {
        let mut home = Home::empty(tag);
        home.type_to_the_keeper(&["network", "create", INVITED_NETWORK]);
        let taken_out = SecretKey::generate();
        home.have_the_kept_network_name(INVITED_NETWORK, &taken_out, FIRST_RELAY);
        home.have_the_kept_network_name(INVITED_NETWORK, &SecretKey::generate(), SECOND_RELAY);
        let words_that_remove_it = ["network", "remove-host", INVITED_NETWORK, FIRST_DOMAIN];
        if matches!(known_from, KnownFrom::AnInvitationPrintedBefore) {
            let invitation =
                home.typed_to_the_keeper(&["network", "show-invitation", INVITED_NETWORK]);
            home.type_to_the_keeper(&words_that_remove_it);
            let line = String::from_utf8(invitation.stdout).unwrap();
            home = home.with_variable(INVITATION_VARIABLE, line.trim_end());
        }
        let port = port_for_one_test();
        let mut anna = home.session("anna", &["--udp-port", &port.to_string()]);
        anna.take_a_new_card_as("anna");
        home.wait_until_traced("rebind of a session that met nobody", REBOUND);
        if matches!(known_from, KnownFrom::TheFileBefore) {
            home.type_to_the_keeper(&words_that_remove_it);
        }
        let at_its_port = TransportAddr::Ip((Ipv4Addr::LOCALHOST, port.get()).into());
        let id = home.kept_key_in(INVITED_NETWORK, "anna").public();
        let beside_anna = home
            .host_beside_the_one_at(INVITED_NETWORK, EndpointAddr::from_parts(id, [at_its_port]));
        Self {
            home,
            anna,
            beside_anna,
            taken_out,
        }
    }

    /// Has the session hear the host tell of itself at the relay, and then end well.
    fn hears_the_host_at_and_ends(mut self, relay: &str) -> Home {
        self.beside_anna
            .tells_of(&self.taken_out, relay, wall_clock_seconds());
        self.home
            .wait_until_traced("record of the host taken by the session", TAKEN_HOST);
        drop(self.beside_anna);
        self.anna.ends_well_once_its_requests_end();
        assert!(self.home.times_asked(KEEP_NETWORK) >= 1);
        self.home
    }
}

/// The relays of the hosts that the keeper's file of the network names, in order.
fn kept_relays(home: &Home) -> Vec<String> {
    let mut relays: Vec<String> = home
        .kept_network_named(INVITED_NETWORK)
        .hosts
        .into_iter()
        .map(|host| host.relay)
        .collect();
    relays.sort_unstable();
    relays
}

#[test]
fn a_session_that_ran_before_hears_the_living_host_and_does_not_bring_it_back_as_it_ends() {
    let session = SessionThatKnowsTheHost::started("out-ran", KnownFrom::TheFileBefore);

    let home = session.hears_the_host_at_and_ends(FIRST_RELAY);

    assert_eq!(kept_relays(&home), [SECOND_RELAY]);
}

#[test]
fn a_session_started_by_an_invitation_that_names_the_host_does_not_bring_it_back_as_it_ends() {
    let session =
        SessionThatKnowsTheHost::started("out-invited", KnownFrom::AnInvitationPrintedBefore);

    let home = session.hears_the_host_at_and_ends(FIRST_RELAY);

    assert_eq!(kept_relays(&home), [SECOND_RELAY]);
}

#[test]
fn a_host_that_moved_with_its_key_comes_back_at_its_new_domain_by_its_own_record() {
    let session = SessionThatKnowsTheHost::started("out-moved", KnownFrom::TheFileBefore);

    let home = session.hears_the_host_at_and_ends(RELAY_MOVED_TO);

    assert_eq!(kept_relays(&home), [RELAY_MOVED_TO, SECOND_RELAY]);
}

#[test]
fn a_host_that_a_person_adds_again_by_its_line_stays_as_the_session_ends() {
    let session = SessionThatKnowsTheHost::started("out-added", KnownFrom::TheFileBefore);
    let line = render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: WirePublicKey::from(session.taken_out.public()),
        relay: WireRelayUrl::try_from(FIRST_RELAY.to_owned()).unwrap(),
    })
    .unwrap();
    session
        .home
        .type_to_the_keeper(&["network", "add-host", INVITED_NETWORK, &line]);
    assert_eq!(kept_relays(&session.home), [FIRST_RELAY, SECOND_RELAY]);

    let home = session.hears_the_host_at_and_ends(FIRST_RELAY);

    assert_eq!(kept_relays(&home), [FIRST_RELAY, SECOND_RELAY]);
}
