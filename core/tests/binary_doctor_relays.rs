use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::sync::Arc;

#[path = "common/bounded_command.rs"]
mod bounded_command;
#[cfg(test)]
#[path = "common/files_under_a_root.rs"]
mod files_under_a_root;
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[path = "common/real_keeper.rs"]
mod real_keeper;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use estafette::invite::render_host_line;
use estafette::wire::{HostAddr, Version, WirePublicKey, WireRelayUrl};
use files_under_a_root::{beside_the_keeper, binary, create_network, type_to_the_keeper};
use iroh::SecretKey;
use iroh_relay::tls::default_provider;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection};

const NETWORK: &str = "acme";
const HOST_SEED: [u8; 32] = [7; 32];
const RELAY_ADDRESS: &str = "127.0.0.1";
const PLAIN_WEB_ANSWER: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const REQUEST_READ_BYTES: usize = 1024;

/// A port of this machine that answers every connection with a web page's plain answer.
fn port_answering_as_a_web_server() -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; REQUEST_READ_BYTES];
            if stream.read(&mut request).is_ok() {
                drop(stream.write_all(PLAIN_WEB_ANSWER.as_bytes()));
            }
        }
    });
    Ok(port)
}

/// A port of this machine that presents every connection a certificate for the relay's address, signed by an authority nobody named.
fn port_with_a_certificate_of_an_unnamed_authority() -> io::Result<u16> {
    let issued = rcgen::generate_simple_self_signed(vec![RELAY_ADDRESS.to_owned()])
        .map_err(io::Error::other)?;
    let key = PrivatePkcs8KeyDer::from(issued.signing_key.serialize_der());
    let presenting = ServerConfig::builder_with_provider(default_provider())
        .with_safe_default_protocol_versions()
        .and_then(|config| {
            config
                .with_no_client_auth()
                .with_single_cert(vec![issued.cert.der().clone()], key.into())
        })
        .map(Arc::new)
        .map_err(io::Error::other)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            if let Ok(mut handshake) = ServerConnection::new(Arc::clone(&presenting)) {
                drop(handshake.complete_io(&mut stream));
            }
        }
    });
    Ok(port)
}

/// Creates a network under the root whose one host has the relay.
fn network_naming_the_relay(root: &Path, relay: &str) -> io::Result<()> {
    let line = render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: WirePublicKey::from(SecretKey::from_bytes(&HOST_SEED).public()),
        relay: WireRelayUrl::try_from(relay.to_owned()).map_err(io::Error::other)?,
    })
    .map_err(io::Error::other)?;
    create_network(root, NETWORK);
    type_to_the_keeper(root, &["network", "add-host", NETWORK, &line]);
    Ok(())
}

/// The line `relays` that the doctor prints of a network whose one host has the relay.
fn relays_line_of_the_doctor(root_name: &str, relay: &str) -> io::Result<String> {
    let root = this_process_directory::fresh_directory_of_this_process_in(
        &std::env::temp_dir(),
        root_name,
    )?;
    network_naming_the_relay(&root, relay)?;
    let diagnosed = binary(&root)
        .args(beside_the_keeper("doctor", &[]))
        .output_within(COMMAND_ENDS_WITHIN)?;
    let report = String::from_utf8(diagnosed.stdout).map_err(io::Error::other)?;
    report
        .lines()
        .find(|line| line.starts_with("relays\t"))
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(report.clone()))
}

#[test]
fn host_behind_a_proxy_decision_9_doctor_fails_the_relays_check_for_a_port_that_answers_but_is_no_relay()
 {
    let port = port_answering_as_a_web_server().unwrap();
    let relay = format!("https://{RELAY_ADDRESS}:{port}/");

    let line = relays_line_of_the_doctor("estafette-binary-doctor-relays", &relay).unwrap();

    assert!(
        line.starts_with(&format!(
            "relays\tfail\t{relay} answers, but not as a relay: the TLS handshake failed: "
        )),
        "{line}"
    );
}

#[test]
fn told_after_an_update_decision_14_doctor_says_that_an_authority_is_not_trusted_and_which_variable_names_the_trusted_ones()
 {
    let port = port_with_a_certificate_of_an_unnamed_authority().unwrap();
    let relay = format!("https://{RELAY_ADDRESS}:{port}/");

    let line = relays_line_of_the_doctor("estafette-binary-doctor-authority", &relay).unwrap();

    assert!(
        line.starts_with(&format!(
            "relays\tfail\t{relay} presents a certificate signed by an authority that estafette does not trust; a web proxy that opens TLS signs with an authority of its own, which estafette trusts once SSL_CERT_FILE names a PEM file that holds it: invalid peer certificate: UnknownIssuer; tried directly"
        )),
        "{line}"
    );
}
