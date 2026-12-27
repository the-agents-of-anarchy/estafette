use std::collections::BTreeSet;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::num::NonZeroU16;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use estafette_private_entry::{create_private_directory, process_user_id};

/// The ports the tests are given: from 10000, above the ports of common services, to below 20000, where the ports a card's key gives begin, and so below 32768 and 49152, from which Linux and macOS hand ports out by themselves.
pub const PORTS_NOBODY_ELSE_HANDS_OUT: Range<u16> = 10_000..20_000;
/// The temporary directory every run on one machine sees, whatever its `TMPDIR` names.
const TEMPORARY_DIRECTORY_OF_EVERY_RUN: &str = "/tmp";

/// The ports this process has not tried yet.
static UNTRIED: Mutex<Range<u16>> = Mutex::new(PORTS_NOBODY_ELSE_HANDS_OUT);
/// The locks this process holds on its ports until it ends.
static HELD_UNTIL_THIS_PROCESS_ENDS: Mutex<Vec<File>> = Mutex::new(Vec::new());

/// A port that no other call in a running test process of this user of the machine is given, found bindable over UDP and TCP, which holds for a test in a process of its own, as GitHub's gate runs them, while under `cargo test` a child that another thread starts at that instant can keep the trying socket.
pub fn port_for_one_test() -> NonZeroU16 {
    UNTRIED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .find(|port| ports_claimed_for_one_test(&BTreeSet::from([*port])))
        .and_then(NonZeroU16::new)
        .expect("a port left to give a test")
}

/// Claims every port until this process ends, or none of them when another claim holds one or one cannot be bound; whether they were claimed.
pub fn ports_claimed_for_one_test(ports: &BTreeSet<u16>) -> bool {
    ports_claimed_in(&directory_of_this_users_claims(), ports)
}

/// As `ports_claimed_for_one_test`, the claims kept in the directory, which is made private to the user when missing and refused when it is not.
pub fn ports_claimed_in(directory: &Path, ports: &BTreeSet<u16>) -> bool {
    create_private_directory(process_user_id().unwrap(), directory)
        .unwrap_or_else(|refusal| panic!("{refusal}"));
    let claims: Option<Vec<File>> = ports
        .iter()
        .map(|port| claim_of(directory, *port).filter(|_claim| can_be_bound(*port)))
        .collect();
    claims
        .map(|claims| {
            HELD_UNTIL_THIS_PROCESS_ENDS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(claims);
        })
        .is_some()
}

/// Where the tests of one user of a machine keep their claims, apart from every other user's.
fn directory_of_this_users_claims() -> PathBuf {
    let user = process_user_id().unwrap();
    Path::new(TEMPORARY_DIRECTORY_OF_EVERY_RUN).join(format!("estafette-test-claimed-ports-{user}"))
}

/// The lock on the port's file in the directory, the file opened as it stands, which the system lets go when the process ends, none while another holds it.
fn claim_of(directory: &Path, port: u16) -> Option<File> {
    let file = File::options()
        .append(true)
        .create(true)
        .open(directory.join(port.to_string()))
        .unwrap();
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock) => None,
        Err(TryLockError::Error(failure)) => panic!("no lock on port {port}: {failure}"),
    }
}

/// Whether the port can be bound now over UDP and TCP on every IPv4 address and over TCP on 127.0.0.1, and no socket holds it over UDP on IPv6.
fn can_be_bound(port: u16) -> bool {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        && !UdpSocket::bind((Ipv6Addr::UNSPECIFIED, port))
            .is_err_and(|refusal| refusal.kind() == ErrorKind::AddrInUse)
        && TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}
