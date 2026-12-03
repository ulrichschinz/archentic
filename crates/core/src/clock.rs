//! Time and time zone of the machine.

use chrono::{DateTime, Datelike, SecondsFormat, TimeZone, Timelike, Utc};
use chrono_tz::Tz;

/// Fallback if `/etc/localtime` does not tell us the zone.
pub const FALLBACK_TIMEZONE: &str = "Europe/Berlin";

/// IANA name of the machine's time zone, read from the `/etc/localtime` symlink.
pub fn machine_timezone() -> String {
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| {
            let s = p.to_string_lossy().into_owned();
            s.split_once("zoneinfo/").map(|(_, tz)| tz.to_string())
        })
        .filter(|tz| tz.parse::<Tz>().is_ok())
        .unwrap_or_else(|| FALLBACK_TIMEZONE.to_string())
}

/// Parse an IANA zone name.
pub fn parse_tz(name: &str) -> Option<Tz> {
    name.trim().parse::<Tz>().ok()
}

/// Current time in the zone `tz_name` (falls back to Europe/Berlin if unknown).
pub fn now_in(tz_name: &str) -> DateTime<Tz> {
    let tz = parse_tz(tz_name).unwrap_or(chrono_tz::Europe::Berlin);
    Utc::now().with_timezone(&tz)
}

/// RFC 3339 with offset, seconds precision, e.g. `2026-12-01T19:40:00+01:00`.
pub fn rfc3339<T: TimeZone>(dt: &DateTime<T>) -> String
where
    T::Offset: std::fmt::Display,
{
    dt.to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// Current local time at the machine as RFC 3339.
pub fn now_rfc3339(tz_name: &str) -> String {
    rfc3339(&now_in(tz_name))
}

const WEEKDAYS_DE: [&str; 7] = [
    "Montag",
    "Dienstag",
    "Mittwoch",
    "Donnerstag",
    "Freitag",
    "Samstag",
    "Sonntag",
];
const MONTHS_DE: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

/// German long form, e.g. `Dienstag, 1. Dezember 2026, 19:40 Uhr`.
pub fn german_long(dt: &DateTime<Tz>) -> String {
    format!(
        "{}, {}. {} {}, {}:{:02} Uhr",
        WEEKDAYS_DE[dt.weekday().num_days_from_monday() as usize],
        dt.day(),
        MONTHS_DE[dt.month0() as usize],
        dt.year(),
        dt.hour(),
        dt.minute()
    )
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Where the core gets the wall clock from (step 7: reminders, the timer and the rules of tact).
/// Injectable so tests can move time by hand.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// The real clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock that only moves when told to (tests).
#[derive(Debug)]
pub struct FakeClock(std::sync::Mutex<DateTime<Utc>>);

impl FakeClock {
    pub fn new(at: DateTime<Utc>) -> Self {
        Self(std::sync::Mutex::new(at))
    }

    pub fn set(&self, at: DateTime<Utc>) {
        *self.0.lock().expect("clock lock") = at;
    }

    pub fn advance(&self, by: chrono::Duration) {
        let mut t = self.0.lock().expect("clock lock");
        *t += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().expect("clock lock")
    }
}

impl<C: Clock + ?Sized> Clock for std::sync::Arc<C> {
    fn now(&self) -> DateTime<Utc> {
        (**self).now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_format() {
        let tz = chrono_tz::Europe::Berlin;
        let dt = tz.with_ymd_and_hms(2026, 12, 1, 19, 5, 0).unwrap();
        assert_eq!(german_long(&dt), "Dienstag, 1. Dezember 2026, 19:05 Uhr");
        assert_eq!(rfc3339(&dt), "2026-12-01T19:05:00+01:00");
    }

    #[test]
    fn machine_timezone_is_valid() {
        assert!(parse_tz(&machine_timezone()).is_some());
    }
}
