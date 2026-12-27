use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::num::NonZeroU16;
use std::ops::Range;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The ports the tests are given: below 20000, where the ports of cards begin, and below 32768 and 49152, from which Linux and macOS hand ports out by themselves.
const PORTS_NOBODY_ELSE_HANDS_OUT: Range<u16> = 10_000..20_000;
/// The temporary directory every run on one machine sees, whatever its `TMPDIR` names.
const TEMPORARY_DIRECTORY_OF_EVERY_RUN: &str = "/tmp";

/// The ports this process has not tried yet.
static UNTRIED: Mutex<Range<u16>> = Mutex::new(PORTS_NOBODY_ELSE_HANDS_OUT);
/// The locks this process holds on its ports until it ends.
static HELD_UNTIL_THIS_PROCESS_ENDS: Mutex<Vec<File>> = Mutex::new(Vec::new());

/// A port that can be bound over UDP and TCP and that no other call, in this or another running process of this user, is given.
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

/// As `ports_claimed_for_one_test`, the claims kept in the directory, which is made when missing.
pub fn ports_claimed_in(directory: &Path, ports: &BTreeSet<u16>) -> bool {
    fs::create_dir_all(directory).unwrap();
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

/// Where the runs of the user who built this test program keep their claims, apart from another user's, whose files this one may not open.
fn directory_of_this_users_claims() -> PathBuf {
    let builder = fs::metadata(std::env::current_exe().unwrap())
        .unwrap()
        .uid();
    Path::new(TEMPORARY_DIRECTORY_OF_EVERY_RUN).join(format!("estafette-test-ports-{builder}"))
}

/// The lock on the port's file in the directory, which the system lets go when the process ends, none while another holds it.
fn claim_of(directory: &Path, port: u16) -> Option<File> {
    let file = File::create(directory.join(port.to_string())).unwrap();
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(TryLockError::WouldBlock) => None,
        Err(TryLockError::Error(failure)) => panic!("no lock on port {port}: {failure}"),
    }
}

/// Whether the port can be bound now over UDP on every address of both families, and over TCP on every IPv4 address and on 127.0.0.1.
fn can_be_bound(port: u16) -> bool {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        && !UdpSocket::bind((Ipv6Addr::UNSPECIFIED, port))
            .is_err_and(|refusal| refusal.kind() == ErrorKind::AddrInUse)
        && TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}
