//! The person's time zone: how far their clock is from UTC, for the pages that group by day (the
//! history page). The domain has no time zone (it is pure), so the window asks the system and
//! passes the number in (`history.search {tz_offset_min}`).

use objc2_foundation::NSTimeZone;

/// The furthest a time zone is from UTC, in minutes: UTC+14 and UTC-12 are the real ones; a bad
/// answer is clamped to a day.
const MAX_OFFSET_MIN: i32 = 24 * 60;

/// How many minutes the system's time zone is ahead of UTC right now (negative: behind), with
/// daylight saving as it is now. `0` if the system gives none.
pub fn utc_offset_min() -> i32 {
    let seconds = NSTimeZone::localTimeZone().secondsFromGMT();
    // `NSInteger` is `isize`, which is 64 bits here: seconds from UTC always fit an `i32`, but
    // say so without `as`.
    let minutes = i32::try_from(seconds / 60).unwrap_or(0);
    minutes.clamp(-MAX_OFFSET_MIN, MAX_OFFSET_MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offset_is_a_real_time_zone_offset() {
        let m = utc_offset_min();
        // UTC-12 to UTC+14, in whole minutes (every zone is a multiple of 15 minutes today).
        assert!((-12 * 60..=14 * 60).contains(&m), "{m}");
    }
}
