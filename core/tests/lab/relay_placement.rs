use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use iroh::RelayUrl;

use crate::scratch_machine::print_to_standard_error;

/// How many connections from this machine to each host's relay spec 3.15 tests 23 and 28 time before any member starts.
const CONNECTS_PER_RELAY: usize = 10;
/// How long one timed connection to a relay may take before the reading fails the test: chosen, not measured, far above a round trip between two continents.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long this machine took to open each of its timed TCP connections to one relay.
#[derive(Debug)]
struct RelayConnectTimes {
    relay: String,
    readings: [Duration; CONNECTS_PER_RELAY],
}

/// Times the connections from this machine to the doomed host's relay and to the live host's, prints every reading, and fails the test unless the placement spec 3.15 tests 23 and 28 stand on holds.
#[track_caller]
pub fn placement_held(doomed_relay: &str, live_relay: &str) {
    let doomed_times = connect_times_to(doomed_relay);
    let live_times = connect_times_to(live_relay);
    print_to_standard_error(&format!(
        "connect times to the doomed host's relay: {doomed_times:?}; to the live host's relay: {live_times:?}"
    ));
    if let Err(refusal) = killed_relay_answers_faster(&doomed_times, &live_times) {
        panic!("{refusal}");
    }
}

/// Times TCP connections from this machine to the relay's port one after another, its name resolved once before the first, each from the start of the connect to the open connection, failing the test naming the relay when its name does not resolve or a connection is not open within the connect timeout.
#[track_caller]
fn connect_times_to(relay: &str) -> RelayConnectTimes {
    let address = address_of(relay);
    RelayConnectTimes {
        relay: relay.to_owned(),
        readings: std::array::from_fn(|_| connect_time(relay, address)),
    }
}

/// The first socket address the relay URL's host resolves to at its port.
#[track_caller]
fn address_of(relay: &str) -> SocketAddr {
    let url: RelayUrl = relay
        .parse()
        .unwrap_or_else(|refusal| panic!("relay {relay} is no relay URL: {refusal}"));
    url.socket_addrs(|| None)
        .unwrap_or_else(|failure| panic!("relay {relay} does not resolve: {failure}"))
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("relay {relay} resolves to no address"))
}

/// How long one TCP connection to the relay's address took to open, closed again at once.
fn connect_time(relay: &str, address: SocketAddr) -> Duration {
    let started = Instant::now();
    let connection =
        TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).unwrap_or_else(|failure| {
            panic!(
                "no connection to relay {relay} at {address} within {CONNECT_TIMEOUT:?}: {failure}"
            )
        });
    let took = started.elapsed();
    drop(connection);
    took
}

/// Whether the placement spec 3.15 tests 23 and 28 stand on holds: the slowest connection to the relay of the host that will be killed is faster than the fastest to the relay of the host that lives, the refusal naming that precondition and every reading.
fn killed_relay_answers_faster(
    killed: &RelayConnectTimes,
    living: &RelayConnectTimes,
) -> Result<(), String> {
    let slowest_to_killed = slowest_of(killed);
    let fastest_to_living = fastest_of(living);
    if slowest_to_killed < fastest_to_living {
        Ok(())
    } else {
        Err(format!(
            "spec 3.15 tests 23 and 28 stand on every member homing on the relay of the host they kill, which this lab holds only when the slowest of {CONNECTS_PER_RELAY} connections from this machine to the relay of the host that will be killed, {}, is faster than the fastest of {CONNECTS_PER_RELAY} to the relay of the host that lives, {}: it is not, slowest {slowest_to_killed:?} against fastest {fastest_to_living:?}; to the killed host's relay: {:?}; to the living host's relay: {:?}",
            killed.relay, living.relay, killed.readings, living.readings
        ))
    }
}

/// The longest of the relay's connect times.
fn slowest_of(times: &RelayConnectTimes) -> Duration {
    times
        .readings
        .into_iter()
        .fold(Duration::ZERO, Duration::max)
}

/// The shortest of the relay's connect times.
fn fastest_of(times: &RelayConnectTimes) -> Duration {
    times
        .readings
        .into_iter()
        .fold(Duration::MAX, Duration::min)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CONNECTS_PER_RELAY, RelayConnectTimes, killed_relay_answers_faster};

    const KILLED_RELAY: &str = "https://killed.example/";
    const LIVING_RELAY: &str = "https://living.example/";
    /// How many reading sets the property is held over, case numbers from zero.
    const GENERATED_CASES: u64 = 500;
    /// The base figure of the killed relay's readings, in milliseconds.
    const KILLED_BASE_MILLIS: u64 = 100;
    /// The exclusive bound of the noise added to a base figure, in milliseconds: prime, so that stepping the noise by `NOISE_STEP_PER_PLACE_MS` per place gives each of the ten readings its own figure.
    const NOISE_SPAN_MS: u64 = 11;
    /// How much the noise grows from one reading's place to the next, in milliseconds.
    const NOISE_STEP_PER_PLACE_MS: u64 = 3;
    /// The exclusive bound of how far above the killed relay's base the living relay's base lies, in milliseconds.
    const LIVING_OFFSET_SPAN_MS: u64 = 20;
    /// How much each case number moves the noise, in milliseconds: prime, so cases do not repeat within the noise span.
    const NOISE_STEP_PER_CASE_MS: u64 = 37;
    /// How much each stream number moves the noise, in milliseconds.
    const NOISE_STEP_PER_STREAM_MS: u64 = 5;
    /// The stream of the killed relay's readings.
    const KILLED_STREAM: u64 = 0;
    /// The stream of the living relay's readings.
    const LIVING_STREAM: u64 = 1;

    /// Readings of the relay, one per millisecond figure.
    fn times(relay: &str, millis: [u64; CONNECTS_PER_RELAY]) -> RelayConnectTimes {
        RelayConnectTimes {
            relay: relay.to_owned(),
            readings: millis.map(Duration::from_millis),
        }
    }

    /// Readings of the relay, each the base figure plus a noise fixed by the case, the stream and the reading's place alone.
    fn generated_times(relay: &str, base_millis: u64, case: u64, stream: u64) -> RelayConnectTimes {
        times(
            relay,
            std::array::from_fn(|place| {
                let place = u64::try_from(place).unwrap();
                let noise = case
                    .wrapping_mul(NOISE_STEP_PER_CASE_MS)
                    .wrapping_add(stream.wrapping_mul(NOISE_STEP_PER_STREAM_MS))
                    .wrapping_add(place.wrapping_mul(NOISE_STEP_PER_PLACE_MS))
                    .rem_euclid(NOISE_SPAN_MS);
                base_millis.saturating_add(noise)
            }),
        )
    }

    /// Proves the judge of spec 3.15 test 23.
    #[test]
    fn lab_support_holds_exactly_when_every_connection_to_the_killed_relay_beats_every_connection_to_the_living_one()
     {
        let held: Vec<bool> = (0..GENERATED_CASES)
            .map(|case| {
                let killed = generated_times(KILLED_RELAY, KILLED_BASE_MILLIS, case, KILLED_STREAM);
                let living = generated_times(
                    LIVING_RELAY,
                    KILLED_BASE_MILLIS.saturating_add(case.rem_euclid(LIVING_OFFSET_SPAN_MS)),
                    case,
                    LIVING_STREAM,
                );
                let every_pair_beats = killed
                    .readings
                    .iter()
                    .all(|slow_or_fast| living.readings.iter().all(|other| slow_or_fast < other));

                assert_eq!(
                    killed_relay_answers_faster(&killed, &living).is_ok(),
                    every_pair_beats,
                    "case {case}: killed {:?}, living {:?}",
                    killed.readings,
                    living.readings
                );
                every_pair_beats
            })
            .collect();

        assert!(held.contains(&true) && held.contains(&false), "{held:?}");
    }

    /// Proves the judge of spec 3.15 test 23.
    #[test]
    fn lab_support_holds_when_the_slowest_connection_to_the_killed_relay_beats_the_fastest_to_the_living_one()
     {
        let killed = times(KILLED_RELAY, [31, 39, 30, 32, 33, 34, 35, 36, 37, 38]);
        let living = times(LIVING_RELAY, [49, 41, 42, 40, 43, 44, 45, 46, 47, 48]);

        assert_eq!(killed_relay_answers_faster(&killed, &living), Ok(()));
    }

    /// Proves the judge of spec 3.15 test 23.
    #[test]
    fn lab_support_is_refused_when_the_slowest_connection_to_the_killed_relay_equals_the_fastest_to_the_living_one()
     {
        let killed = times(KILLED_RELAY, [31, 40, 30, 32, 33, 34, 35, 36, 37, 38]);
        let living = times(LIVING_RELAY, [49, 41, 42, 40, 43, 44, 45, 46, 47, 48]);

        assert!(killed_relay_answers_faster(&killed, &living).is_err());
    }

    /// Proves the judge of spec 3.15 test 23.
    #[test]
    fn lab_support_is_refused_when_only_the_slowest_connection_to_the_killed_relay_is_slower_than_the_fastest_to_the_living_one()
     {
        let killed = times(KILLED_RELAY, [10, 10, 10, 10, 50, 10, 10, 10, 10, 10]);
        let living = times(
            LIVING_RELAY,
            [100, 100, 100, 100, 100, 100, 45, 100, 100, 100],
        );

        assert!(killed_relay_answers_faster(&killed, &living).is_err());
    }

    /// Proves the judge of spec 3.15 test 23.
    #[test]
    fn lab_support_a_refused_placement_names_the_precondition_and_every_reading() {
        let killed = times(KILLED_RELAY, [61, 69, 60, 62, 63, 64, 65, 66, 67, 68]);
        let living = times(LIVING_RELAY, [59, 51, 52, 50, 53, 54, 55, 56, 57, 58]);

        let refusal = killed_relay_answers_faster(&killed, &living).unwrap_err();

        assert!(
            refusal.contains(&format!(
                "the slowest of {CONNECTS_PER_RELAY} connections from this machine to the relay of the host that will be killed, {KILLED_RELAY}, is faster than the fastest of {CONNECTS_PER_RELAY} to the relay of the host that lives, {LIVING_RELAY}"
            )),
            "{refusal}"
        );
        assert!(
            refusal.contains(&format!("slowest {:?}", Duration::from_millis(69))),
            "{refusal}"
        );
        assert!(
            refusal.contains(&format!("fastest {:?}", Duration::from_millis(50))),
            "{refusal}"
        );
        assert!(
            refusal.contains(&format!("{:?}", killed.readings)),
            "{refusal}"
        );
        assert!(
            refusal.contains(&format!("{:?}", living.readings)),
            "{refusal}"
        );
    }
}
