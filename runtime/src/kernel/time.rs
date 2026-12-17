//! Time: the clock, the time base, and calendar conversions.
//!
//! System time is NT's: 100 ns intervals since 1601-01-01, UTC.

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::abi::imports;

/// 100 ns intervals from 1601-01-01 to 1970-01-01.
const UNIX_EPOCH_AS_SYSTEM_TIME: u64 = 116_444_736_000_000_000;
const TICKS_PER_SECOND: i64 = 10_000_000;
const TICKS_PER_DAY: i64 = 86_400 * TICKS_PER_SECOND;

/// Now, as system time.
pub fn system_time() -> u64 {
    to_system_time(SystemTime::now())
}

/// A host time as system time; times before 1970 are taken as 1970.
pub fn to_system_time(time: SystemTime) -> u64 {
    let since_unix = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    (since_unix.as_nanos() / 100) as u64 + UNIX_EPOCH_AS_SYSTEM_TIME
}

/// `TIME_FIELDS`: eight i16s.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TimeFields {
    year: i16,
    month: i16,
    day: i16,
    hour: i16,
    minute: i16,
    second: i16,
    milliseconds: i16,
    /// 0 is Sunday.
    weekday: i16,
}

impl TimeFields {
    fn from_system_time(time: u64) -> TimeFields {
        let time = time as i64;
        let days = time.div_euclid(TICKS_PER_DAY);
        let in_day = time.rem_euclid(TICKS_PER_DAY);
        let (year, month, day) = civil_from_days(days + DAYS_1970_TO_1601);
        TimeFields {
            year: year as i16,
            month: month as i16,
            day: day as i16,
            hour: (in_day / (3600 * TICKS_PER_SECOND)) as i16,
            minute: (in_day / (60 * TICKS_PER_SECOND) % 60) as i16,
            second: (in_day / TICKS_PER_SECOND % 60) as i16,
            milliseconds: (in_day / 10_000 % 1000) as i16,
            // 1601-01-01 was a Monday.
            weekday: ((days + 1).rem_euclid(7)) as i16,
        }
    }

    /// None if any field is out of range.
    fn to_system_time(self) -> Option<u64> {
        let f = self;
        let valid = (1601..=30827).contains(&f.year)
            && (1..=12).contains(&f.month)
            && (1..=days_in_month(f.year as i64, f.month as i64)).contains(&(f.day as i64))
            && (0..24).contains(&f.hour)
            && (0..60).contains(&f.minute)
            && (0..60).contains(&f.second)
            && (0..1000).contains(&f.milliseconds);
        if !valid {
            return None;
        }
        let days = days_from_civil(f.year as i64, f.month as i64, f.day as i64) - DAYS_1970_TO_1601;
        let seconds = f.hour as i64 * 3600 + f.minute as i64 * 60 + f.second as i64;
        Some(
            (days * TICKS_PER_DAY + seconds * TICKS_PER_SECOND + f.milliseconds as i64 * 10_000)
                as u64,
        )
    }

    fn load(mem: &crate::memory::GuestMemory, address: u32) -> TimeFields {
        let field = |i: u32| mem.load_u16(address + i * 2) as i16;
        TimeFields {
            year: field(0),
            month: field(1),
            day: field(2),
            hour: field(3),
            minute: field(4),
            second: field(5),
            milliseconds: field(6),
            weekday: field(7),
        }
    }

    fn store(self, mem: &crate::memory::GuestMemory, address: u32) {
        let f = self;
        let fields = [
            f.year,
            f.month,
            f.day,
            f.hour,
            f.minute,
            f.second,
            f.milliseconds,
            f.weekday,
        ];
        for (i, value) in fields.into_iter().enumerate() {
            mem.store_u16(address + i as u32 * 2, value as u16);
        }
    }
}

/// Days from 1970-01-01 back to 1601-01-01, negated.
const DAYS_1970_TO_1601: i64 = -134_774;

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date `days` after 1970-01-01, as (year, month, day).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    days_from_civil(year + i64::from(month == 12), month % 12 + 1, 1)
        - days_from_civil(year, month, 1)
}

imports! {
    /// Writes the current system time (UTC) to `time`.
    fn KeQuerySystemTime(cx, time: u32) {
        cx.mem.store_u64(time, system_time());
    }

    /// Ticks per second of the time base, which the game reads itself with
    /// mftb: the console's rate, as `ppc_query_timebase` counts.
    fn KeQueryPerformanceFrequency(cx) -> u64 {
        TIME_BASE_FREQUENCY
    }

    fn RtlTimeToTimeFields(cx, time: u32, fields: u32) {
        TimeFields::from_system_time(cx.mem.load_u64(time)).store(cx.mem, fields);
    }

    /// Converts calendar fields to system time; false if they are invalid.
    fn RtlTimeFieldsToTime(cx, fields: u32, time: u32) -> bool {
        match TimeFields::load(cx.mem, fields).to_system_time() {
            Some(value) => {
                cx.mem.store_u64(time, value);
                true
            }
            None => false,
        }
    }
}

/// Ticks per second of the console's time base: its CPU's 3.192 GHz over
/// 64. Game code assumes it: one timer (sub_82637878) takes a hard-coded
/// 49.8776 MHz over the frequency the kernel reports.
pub const TIME_BASE_FREQUENCY: u64 = 49_875_000;

/// The time base, which the recompiled code's `mftb` reads (through
/// `PPC_QUERY_TIMEBASE` in the vendored ppc_context.h): ticks at
/// `TIME_BASE_FREQUENCY` since the first read, from the host's monotonic
/// clock.
#[unsafe(no_mangle)]
pub extern "C" fn ppc_query_timebase() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed = START.get_or_init(Instant::now).elapsed();
    to_time_base(elapsed)
}

fn to_time_base(elapsed: Duration) -> u64 {
    (elapsed.as_nanos() * TIME_BASE_FREQUENCY as u128 / 1_000_000_000) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_system_time_and_fields() {
        // 2006-07-18 15:56:59.250 UTC, a Tuesday: the game's build time.
        let unix_seconds = 1_153_238_219_i64;
        let time = (unix_seconds * TICKS_PER_SECOND + 2_500_000) as u64 + UNIX_EPOCH_AS_SYSTEM_TIME;
        let fields = TimeFields::from_system_time(time);
        assert_eq!(
            fields,
            TimeFields {
                year: 2006,
                month: 7,
                day: 18,
                hour: 15,
                minute: 56,
                second: 59,
                milliseconds: 250,
                weekday: 2,
            }
        );
        assert_eq!(fields.to_system_time(), Some(time));

        let epoch = TimeFields::from_system_time(0);
        assert_eq!(
            (epoch.year, epoch.month, epoch.day, epoch.weekday),
            (1601, 1, 1, 1)
        );
        assert_eq!(epoch.to_system_time(), Some(0));
    }

    #[test]
    fn the_time_base_counts_at_the_consoles_rate() {
        assert_eq!(to_time_base(Duration::from_secs(1)), TIME_BASE_FREQUENCY);
        assert_eq!(to_time_base(Duration::from_millis(110)), 5_486_250);
        // No overflow in a long session: a year.
        let year = Duration::from_secs(365 * 86_400);
        assert_eq!(to_time_base(year), 365 * 86_400 * TIME_BASE_FREQUENCY);
    }

    #[test]
    fn rejects_invalid_fields() {
        let mut fields = TimeFields::from_system_time(UNIX_EPOCH_AS_SYSTEM_TIME);
        fields.month = 2;
        fields.day = 29;
        fields.year = 2023;
        assert_eq!(fields.to_system_time(), None);
        fields.year = 2024;
        assert!(fields.to_system_time().is_some());
    }
}
