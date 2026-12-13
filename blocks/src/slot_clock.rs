//! `SlotClock` — the "now" a UTC-slot decoder (FT8 / FT4 / WSPR) cuts
//! its slots by.
//!
//! Live, that's the wall clock. Replaying a recording (offline
//! `decode`), it's the recording's own timeline: the capture's
//! `start_unix_ms` plus the samples consumed so far — so a file played
//! at 4× real time still lands every transmission in its slot.

// `web_time` re-exports `std::time` on native and uses the JS clock on
// wasm32 (where `std::time::SystemTime::now()` panics).
use web_time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy)]
pub struct SlotClock {
    /// Unix ms of the first sample; `None` = wall clock.
    start_ms: Option<f64>,
    samples: u64,
}

impl SlotClock {
    /// `start_unix_ms <= 0` → wall clock.
    #[must_use]
    pub fn new(start_unix_ms: f64) -> Self {
        Self {
            start_ms: (start_unix_ms > 0.0).then_some(start_unix_ms),
            samples: 0,
        }
    }

    /// Unix ms at the first of the `n` samples about to be consumed at
    /// `rate_hz`, then advance past them.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn now_ms(&mut self, n: usize, rate_hz: f64) -> u64 {
        let at = match self.start_ms {
            Some(start) if rate_hz > 0.0 => (start + self.samples as f64 * 1e3 / rate_hz) as u64,
            _ => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        };
        self.samples += n as u64;
        at
    }
}

#[cfg(test)]
mod tests {
    use super::SlotClock;

    #[test]
    fn sample_clock_follows_the_recording() {
        let mut c = SlotClock::new(1_000_000.0);
        assert_eq!(c.now_ms(12_000, 12_000.0), 1_000_000);
        assert_eq!(c.now_ms(6_000, 12_000.0), 1_001_000);
        assert_eq!(c.now_ms(1, 12_000.0), 1_001_500);
    }

    #[test]
    fn zero_start_is_the_wall_clock() {
        let mut c = SlotClock::new(0.0);
        assert!(c.now_ms(10, 12_000.0) > 1_700_000_000_000);
    }
}
