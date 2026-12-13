// src/interpreter/time.rs
//! `Duration` and `Instant` (docs/ASYNC_SYNC_DESIGN.md, AS5e).
//!
//! Both are plain numbers of nanoseconds in a `u64`, copied like an `int`:
//!
//! - A `Duration` is a length of time. It is unsigned, as in Rust: a subtraction that would go below
//!   zero is a run-time panic, and so is a result too long for the 64 bits (about 584 years).
//! - An `Instant` is a point on a monotonic clock, counted from the start of the program. It only goes
//!   forward and is not a calendar time, so it can be compared and subtracted but not printed as a date.
//!
//! The functions here return `Err(text)` and the callers turn the text into a panic, so every message
//! is in one place and the unit tests below pin it.

use std::sync::OnceLock;
use std::time::Instant as StdInstant;

pub const NANOS_PER_MICRO: u64 = 1_000;
pub const NANOS_PER_MILLI: u64 = 1_000_000;
pub const NANOS_PER_SEC: u64 = 1_000_000_000;

/// The start of the clock that every `Instant` counts from: the first time anything asks for it.
fn clock_start() -> StdInstant {
    static START: OnceLock<StdInstant> = OnceLock::new();
    *START.get_or_init(StdInstant::now)
}

/// Nanoseconds since the clock started. Never goes down.
pub fn now_nanos() -> u64 {
    let nanos = clock_start().elapsed().as_nanos();
    u64::try_from(nanos).unwrap_or(u64::MAX)
}

/// The `std` instant that is `nanos` after the clock started, for a wait that ends at a deadline.
pub fn deadline_at(nanos: u64) -> StdInstant {
    clock_start() + std::time::Duration::from_nanos(nanos)
}

/// The `std` instant that is `nanos` from now, for a wait that gives up then. A length too long to be
/// added to the clock is a wait of 30 years, which no program outlives.
pub fn deadline_after(nanos: u64) -> StdInstant {
    let now = StdInstant::now();
    now.checked_add(std::time::Duration::from_nanos(nanos))
        .unwrap_or_else(|| now + std::time::Duration::from_secs(30 * 365 * 24 * 3600))
}

/// A count of `unit` nanoseconds. `what` names the constructor in the message.
pub fn from_count(what: &str, count: i64, unit: u64) -> Result<u64, String> {
    if count < 0 {
        return Err(format!("`Duration.{what}` takes a count of at least 0, got {count}"));
    }
    (count as u64)
        .checked_mul(unit)
        .ok_or_else(|| format!("`Duration.{what}({count})` is longer than a `Duration` can be"))
}

pub fn add(a: u64, b: u64) -> Result<u64, String> {
    a.checked_add(b).ok_or_else(|| "a `Duration` sum is longer than a `Duration` can be".to_string())
}

pub fn sub(a: u64, b: u64) -> Result<u64, String> {
    a.checked_sub(b).ok_or_else(|| {
        format!("a `Duration` cannot be below zero: {} - {}", format_duration(a), format_duration(b))
    })
}

pub fn mul(a: u64, n: i64) -> Result<u64, String> {
    if n < 0 {
        return Err(format!("a `Duration` cannot be multiplied by {n}: it cannot be below zero"));
    }
    a.checked_mul(n as u64).ok_or_else(|| "a `Duration` product is longer than a `Duration` can be".to_string())
}

pub fn div(a: u64, n: i64) -> Result<u64, String> {
    if n == 0 {
        return Err("a `Duration` cannot be divided by 0".to_string());
    }
    if n < 0 {
        return Err(format!("a `Duration` cannot be divided by {n}: it cannot be below zero"));
    }
    Ok(a / n as u64)
}

/// `later - earlier` of two instants, a `Duration`.
pub fn instant_diff(later: u64, earlier: u64) -> Result<u64, String> {
    later.checked_sub(earlier).ok_or_else(|| {
        "an `Instant` minus a later `Instant` would be below zero: the first one is the earlier".to_string()
    })
}

pub fn instant_add(at: u64, d: u64) -> Result<u64, String> {
    at.checked_add(d).ok_or_else(|| "an `Instant` plus a `Duration` is past the end of the clock".to_string())
}

pub fn instant_sub(at: u64, d: u64) -> Result<u64, String> {
    at.checked_sub(d).ok_or_else(|| {
        "an `Instant` minus a `Duration` is before the clock started".to_string()
    })
}

/// How a print shows a `Duration`: the largest unit that fits, with its fraction when it has one.
/// `1.5s`, `250ms`, `10us`, `5ns`, `0ns`.
pub fn format_duration(nanos: u64) -> String {
    let (whole, unit_nanos, unit) = if nanos >= NANOS_PER_SEC {
        (nanos / NANOS_PER_SEC, NANOS_PER_SEC, "s")
    } else if nanos >= NANOS_PER_MILLI {
        (nanos / NANOS_PER_MILLI, NANOS_PER_MILLI, "ms")
    } else if nanos >= NANOS_PER_MICRO {
        (nanos / NANOS_PER_MICRO, NANOS_PER_MICRO, "us")
    } else {
        return format!("{nanos}ns");
    };
    let rest = nanos % unit_nanos;
    if rest == 0 {
        return format!("{whole}{unit}");
    }
    let digits = match unit_nanos {
        NANOS_PER_SEC => 9,
        NANOS_PER_MILLI => 6,
        _ => 3,
    };
    let fraction = format!("{rest:0digits$}");
    format!("{whole}.{}{unit}", fraction.trim_end_matches('0'))
}

/// How a print shows an `Instant`: the time since the clock started, which has no meaning on its own.
pub fn format_instant(nanos: u64) -> String {
    format!("Instant(+{})", format_duration(nanos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_never_goes_down() {
        let mut last = now_nanos();
        for _ in 0..1000 {
            let now = now_nanos();
            assert!(now >= last);
            last = now;
        }
    }

    #[test]
    fn a_deadline_is_the_clock_start_plus_the_nanoseconds() {
        let at = now_nanos() + 5 * NANOS_PER_MILLI;
        let deadline = deadline_at(at);
        let left = deadline.saturating_duration_since(StdInstant::now());
        assert!(left <= std::time::Duration::from_millis(5), "{left:?}");
    }

    #[test]
    fn a_wait_deadline_is_that_long_from_now_and_a_huge_one_does_not_overflow() {
        let soon = deadline_after(2 * NANOS_PER_MILLI);
        assert!(soon.saturating_duration_since(StdInstant::now()) <= std::time::Duration::from_millis(2));
        let far = deadline_after(u64::MAX);
        assert!(far > StdInstant::now() + std::time::Duration::from_secs(365 * 24 * 3600));
        assert!(deadline_after(0) <= StdInstant::now() + std::time::Duration::from_millis(1));
    }

    #[test]
    fn counts_become_nanoseconds_in_each_unit() {
        assert_eq!(from_count("secs", 2, NANOS_PER_SEC), Ok(2_000_000_000));
        assert_eq!(from_count("millis", 3, NANOS_PER_MILLI), Ok(3_000_000));
        assert_eq!(from_count("micros", 4, NANOS_PER_MICRO), Ok(4_000));
        assert_eq!(from_count("nanos", 5, 1), Ok(5));
        assert_eq!(from_count("secs", 0, NANOS_PER_SEC), Ok(0));
    }

    #[test]
    fn a_negative_count_is_refused_and_so_is_one_that_is_too_long() {
        let err = from_count("millis", -1, NANOS_PER_MILLI).unwrap_err();
        assert_eq!(err, "`Duration.millis` takes a count of at least 0, got -1");
        let err = from_count("secs", i64::MAX, NANOS_PER_SEC).unwrap_err();
        assert!(err.contains("longer than a `Duration` can be"), "{err}");
    }

    #[test]
    fn sums_differences_products_and_quotients_are_checked() {
        assert_eq!(add(1, 2), Ok(3));
        assert!(add(u64::MAX, 1).unwrap_err().contains("sum is longer"));
        assert_eq!(sub(5, 2), Ok(3));
        assert_eq!(sub(2, 2), Ok(0));
        assert_eq!(sub(1_500_000_000, 250_000_000).unwrap(), 1_250_000_000);
        let err = sub(1_000_000, 2_000_000).unwrap_err();
        assert_eq!(err, "a `Duration` cannot be below zero: 1ms - 2ms");
        assert_eq!(mul(7, 3), Ok(21));
        assert!(mul(7, -1).unwrap_err().contains("cannot be multiplied by -1"));
        assert!(mul(u64::MAX, 2).unwrap_err().contains("product is longer"));
        assert_eq!(div(21, 3), Ok(7));
        assert_eq!(div(10, 4), Ok(2));
        assert!(div(1, 0).unwrap_err().contains("divided by 0"));
        assert!(div(1, -2).unwrap_err().contains("divided by -2"));
    }

    #[test]
    fn instants_are_compared_added_and_subtracted_with_checks() {
        assert_eq!(instant_diff(10, 4), Ok(6));
        assert_eq!(instant_diff(4, 4), Ok(0));
        assert!(instant_diff(4, 10).unwrap_err().contains("below zero"));
        assert_eq!(instant_add(10, 5), Ok(15));
        assert!(instant_add(u64::MAX, 1).unwrap_err().contains("past the end of the clock"));
        assert_eq!(instant_sub(10, 5), Ok(5));
        assert!(instant_sub(5, 10).unwrap_err().contains("before the clock started"));
    }

    #[test]
    fn a_duration_prints_in_the_largest_unit_that_fits() {
        assert_eq!(format_duration(0), "0ns");
        assert_eq!(format_duration(999), "999ns");
        assert_eq!(format_duration(1_000), "1us");
        assert_eq!(format_duration(1_500), "1.5us");
        assert_eq!(format_duration(250_000_000), "250ms");
        assert_eq!(format_duration(1_000_000), "1ms");
        assert_eq!(format_duration(1_000_001), "1.000001ms");
        assert_eq!(format_duration(1_000_000_000), "1s", "exactly a second is in seconds");
        assert_eq!(format_duration(999_999_999), "999.999999ms");
        assert_eq!(format_duration(2_000_000_000), "2s");
        assert_eq!(format_duration(1_500_000_000), "1.5s");
        assert_eq!(format_duration(1_000_000_001), "1.000000001s");
    }

    #[test]
    fn an_instant_prints_as_the_time_since_the_clock_started() {
        assert_eq!(format_instant(0), "Instant(+0ns)");
        assert_eq!(format_instant(12_500_000_000), "Instant(+12.5s)");
    }
}
