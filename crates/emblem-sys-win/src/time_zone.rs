//! System time zone offset from UTC, in minutes, via `GetDynamicTimeZoneInformation` (audit `c12`).

#![allow(unsafe_code)]

use windows::Win32::System::Time::{DYNAMIC_TIME_ZONE_INFORMATION, GetDynamicTimeZoneInformation};

/// `TIME_ZONE_ID_STANDARD` and `TIME_ZONE_ID_DAYLIGHT` return values from
/// `GetDynamicTimeZoneInformation`.
const TIME_ZONE_ID_STANDARD: u32 = 1;
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

const MAX_OFFSET_MIN: i32 = 24 * 60;

/// How many minutes the system's time zone is ahead of UTC right now (negative: behind),
/// including daylight saving. `0` if Windows returns an invalid/unknown zone.
pub fn utc_offset_min() -> i32 {
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: `info` is a properly initialized `DYNAMIC_TIME_ZONE_INFORMATION` struct.
    let mode = unsafe { GetDynamicTimeZoneInformation(&mut info) };
    let extra = match mode {
        TIME_ZONE_ID_STANDARD => info.StandardBias,
        TIME_ZONE_ID_DAYLIGHT => info.DaylightBias,
        _ => 0,
    };
    // Win32 defines `UTC = local + Bias + extra`, so ahead-of-UTC is the negation.
    let total_bias = info.Bias.saturating_add(extra);
    total_bias
        .saturating_neg()
        .clamp(-MAX_OFFSET_MIN, MAX_OFFSET_MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offset_is_a_real_time_zone_offset() {
        let m = utc_offset_min();
        assert!((-12 * 60..=14 * 60).contains(&m), "{m}");
    }
}
