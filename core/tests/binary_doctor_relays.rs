use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "common/bounded_command.rs"]
mod bounded_command;
#[path = "common/fresh_directory.rs"]
mod fresh_directory;
#[path = "common/this_process_directory.rs"]
mod this_process_directory;

use bounded_command::{COMMAND_ENDS_WITHIN, OutputWithinBound};
use estafette::invite::render_host_line;
use estafette::wire::{HostAddr, Version, WirePublicKey, WireRelayUrl};
use iroh::SecretKey;

const BINARY: &str = env!("CARGO_BIN_EXE_estafette");
const NETWORK: &str = "acme";
const HOST_SEED: [u8; 32] = [7; 32];
const PLAIN_WEB_ANSWER: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const REQUEST_READ_BYTES: usize = 1024;

/// The binary run to its end with its homes under the root.
fn run_binary(root: &Path, arguments: &[&str]) -> io::Result<Output> {
    Command::new(BINARY)
        .args(arguments)
        .env_clear()
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_RUNTIME_DIR", root.join("runtime"))
        .output_within(COMMAND_ENDS_WITHIN)
}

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

/// Creates a network under the root whose one host has the relay.
fn network_naming_the_relay(root: &Path, relay: &str) -> io::Result<()> {
    let line = render_host_line(&HostAddr {
        v: Version::CURRENT,
        id: WirePublicKey::from(SecretKey::from_bytes(&HOST_SEED).public()),
        relay: WireRelayUrl::try_from(relay.to_owned()).map_err(io::Error::other)?,
    })
    .map_err(io::Error::other)?;
    run_binary(root, &["network", "create", NETWORK])?;
    run_binary(root, &["network", "add-host", NETWORK, &line])?;
    Ok(())
}

#[test]
fn host_behind_a_proxy_decision_9_doctor_fails_the_relays_check_for_a_port_that_answers_but_is_no_relay()
 {
    let root: PathBuf = this_process_directory::fresh_directory_of_this_process_in(
        &std::env::temp_dir(),
        "estafette-binary-doctor-relays",
    )
    .unwrap();
    let relay = format!(
        "https://127.0.0.1:{}/",
        port_answering_as_a_web_server().unwrap()
    );
    network_naming_the_relay(&root, &relay).unwrap();

    let diagnosed = run_binary(&root, &["doctor", NETWORK]).unwrap();

    let report = String::from_utf8(diagnosed.stdout).unwrap();
    let relays_line = report
        .lines()
        .find(|line| line.starts_with("relays\t"))
        .unwrap();
    assert!(
        relays_line.starts_with(&format!(
            "relays\tfail\t{relay} answers, but not as a relay: the TLS handshake failed: "
        )),
        "{report}"
    );
}
