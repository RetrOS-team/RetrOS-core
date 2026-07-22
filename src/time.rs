//! Clock, uptime and frame counting (plans.md §3.3).

use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug)]
pub struct Clock {
    started: Instant,
    frame: u64,
    last_tick: Instant,
    /// Seconds since the previous frame.
    delta: f64,
}

impl Clock {
    pub fn new() -> Self {
        let now = Instant::now();
        Self { started: now, frame: 0, last_tick: now, delta: 0.0 }
    }

    /// Advance to the next frame, returning the delta in seconds.
    pub fn tick(&mut self) -> f64 {
        let now = Instant::now();
        self.delta = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        self.frame += 1;
        self.delta
    }

    pub fn frame(&self) -> u64 {
        self.frame
    }

    pub fn delta(&self) -> f64 {
        self.delta
    }

    pub fn uptime_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn now_unix(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    pub fn now_iso8601(&self) -> String {
        format_iso8601(self.now_unix())
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

/// Format a Unix timestamp as `YYYY-MM-DDTHH:MM:SSZ`.
///
/// Hand-rolled rather than pulling in a date crate: the core only ever needs UTC with no
/// parsing, no locales and no leap-second handling, and every dependency here is a
/// dependency every app author inherits.
pub fn format_iso8601(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs_of_day = unix % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Days since 1970-01-01 to a civil (year, month, day). Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_formats_as_1970() {
        assert_eq!(format_iso8601(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn known_timestamps_round_trip() {
        assert_eq!(format_iso8601(1_000_000_000), "2001-09-09T01:46:40Z");
        assert_eq!(format_iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn leap_day_is_handled() {
        // 2024-02-29T00:00:00Z
        assert_eq!(format_iso8601(1_709_164_800), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn ticking_advances_the_frame_counter() {
        let mut c = Clock::new();
        assert_eq!(c.frame(), 0);
        c.tick();
        c.tick();
        assert_eq!(c.frame(), 2);
    }
}
