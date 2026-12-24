use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicU32, Ordering};

/// The first port of the range the tests choose from, above the ports of common services.
const FIRST_CHOSEN_PORT: u32 = 20_000;
/// The width of the range the tests choose from, which ends below the ports an operating system hands out by itself.
const CHOSEN_PORTS: NonZeroU32 = NonZeroU32::new(10_000).unwrap();
/// How many ports apart two test processes with neighboring ids begin.
const PORTS_APART: u32 = 37;

/// The ports this test process has given so far.
static PORTS_GIVEN: AtomicU32 = AtomicU32::new(0);

/// A UDP port no earlier call of this process gave and no operating system hands out by itself, never bound here to see whether it is free, since a process another test starts meanwhile inherits that socket and holds the port.
pub fn udp_port_for_one_test() -> NonZeroU16 {
    let place_in_turn = std::process::id()
        .wrapping_mul(PORTS_APART)
        .wrapping_add(PORTS_GIVEN.fetch_add(1, Ordering::SeqCst));
    let port = FIRST_CHOSEN_PORT.saturating_add(place_in_turn % CHOSEN_PORTS);
    NonZeroU16::try_from(u16::try_from(port).unwrap()).unwrap()
}
