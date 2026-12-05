use estafette::crypto::Mac;
use estafette::wire::SignatureBytes;
use estafette_trace_reader::WallMs;

#[path = "../common/wall_clock.rs"]
mod wall_clock;

pub use wall_clock::wall_clock_ms;

/// The mac a payload carries before sealing fills it.
pub const UNSET_MAC: Mac = Mac::from_bytes([0; 32]);
/// The signature a payload carries before sealing fills it.
pub const UNSIGNED: SignatureBytes = SignatureBytes([0; 64]);

/// This machine's wall clock now, as the stamp a trace line carries.
pub fn wall_clock_reading() -> WallMs {
    WallMs(wall_clock_ms())
}

#[cfg(test)]
mod tests {
    use super::{wall_clock_ms, wall_clock_reading};

    #[test]
    fn lab_support_a_wall_clock_reading_is_the_machines_clock_between_two_millisecond_reads() {
        let before = wall_clock_ms();
        let reading = wall_clock_reading();
        let after = wall_clock_ms();

        assert!((before..=after).contains(&reading.0));
    }
}
