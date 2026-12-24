use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicU32, Ordering};

/// The first port of the range the tests choose from, above the ports of common services.
const FIRST_CHOSEN_PORT: u32 = 20_000;
/// The width of the range the tests choose from, which ends below the ports an operating system hands out by itself.
const CHOSEN_PORTS: NonZeroU32 = NonZeroU32::new(10_000).unwrap();
/// How many ports apart two test processes with neighboring ids begin.
const PORTS_APART: u32 = 37;

/// The ports this test process has looked at so far.
static PORTS_LOOKED_AT: AtomicU32 = AtomicU32::new(0);

/// Whether this machine has IPv6.
pub fn machine_has_ipv6() -> bool {
    UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).is_ok()
}

/// A UDP port no process holds on IPv4 or IPv6, which no earlier call of this process gave and no operating system hands out by itself.
pub fn free_udp_port() -> NonZeroU16 {
    let begin = std::process::id().wrapping_mul(PORTS_APART);
    std::iter::repeat_with(|| begin.wrapping_add(PORTS_LOOKED_AT.fetch_add(1, Ordering::SeqCst)))
        .map(|looked_at| FIRST_CHOSEN_PORT.saturating_add(looked_at % CHOSEN_PORTS))
        .map(|port| NonZeroU16::try_from(u16::try_from(port).unwrap()).unwrap())
        .find(|port| is_free(port.get()))
        .unwrap()
}

/// Whether both families of this machine let the port be bound now.
fn is_free(port: u16) -> bool {
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).is_ok()
        && (!machine_has_ipv6() || UdpSocket::bind((Ipv6Addr::UNSPECIFIED, port)).is_ok())
}
