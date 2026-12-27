use jiff::Timestamp;
use jiff::tz::TimeZone;

/// A time of day in its zone, to the second, with the zone's offset.
const TO_THE_SECOND_WITH_OFFSET: &str = "%Y-%m-%dT%H:%M:%S%:z";

/// The instant, in milliseconds since the Unix epoch, as the zone's clocks tell it, the last instant they can tell standing for every later one.
pub fn local_time_text(unix_ms: u64, zone: TimeZone) -> String {
    i64::try_from(unix_ms)
        .ok()
        .and_then(|unix_ms| Timestamp::from_millisecond(unix_ms).ok())
        .unwrap_or(Timestamp::MAX)
        .to_zoned_datetime(zone)
        .strftime(TO_THE_SECOND_WITH_OFFSET)
        .to_string()
}

#[cfg(test)]
mod tests {
    use jiff::tz::Offset;

    use super::*;

    /// 2026-12-26T22:39:49.999 in the zone of the Unix epoch.
    const ONE_NIGHT_MS: u64 = 1_798_324_789_999;

    fn zone_of(offset_seconds: i32) -> TimeZone {
        TimeZone::fixed(Offset::from_seconds(offset_seconds).unwrap())
    }

    #[test]
    fn five_tools_decision_12_a_time_is_told_in_the_zone_with_its_offset_and_cut_to_the_second() {
        for (offset_seconds, text) in [
            (7_200, "2026-12-27T00:39:49+02:00"),
            (0, "2026-12-26T22:39:49+00:00"),
            (-12_600, "2026-12-26T19:09:49-03:30"),
        ] {
            assert_eq!(local_time_text(ONE_NIGHT_MS, zone_of(offset_seconds)), text);
        }
    }

    #[test]
    fn a_time_past_the_last_the_zone_can_tell_is_told_as_that_one() {
        assert!(local_time_text(u64::MAX, zone_of(0)).starts_with("9999-12-"));
    }
}
