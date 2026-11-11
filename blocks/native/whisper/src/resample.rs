//! Linear resampler — source audio rate → whisper's 16 kHz mono.
//!
//! A direct port of `web/src/lib/transcribe/resample.ts`. Whisper wants
//! 16 kHz f32 mono; the demod chain hands us whatever the preset
//! negotiated (12 k SSB, 48 k FM, …). Downsampling first low-passes
//! below 8 kHz (a windowed-sinc FIR) — plain interpolation folded
//! everything above the new Nyquist back into the speech band — then
//! interpolates linearly. Stateful (filter history, fractional position,
//! left neighbour) so it can be fed arbitrary ring-drained chunks with
//! the same result as one long buffer.

/// Whisper's required sample rate.
pub const WHISPER_RATE: f64 = 16_000.0;
/// Anti-alias FIR length (odd: a centred, linear-phase kernel).
const AA_TAPS: usize = 63;

/// Windowed-sinc (Hamming) low-pass, unit DC gain, cutoff in cycles per
/// input sample.
fn lowpass(cut: f64, taps: usize) -> Vec<f32> {
    use std::f64::consts::PI;
    let mid = (taps - 1) as f64 / 2.0;
    let h: Vec<f64> = (0..taps)
        .map(|i| {
            let n = i as f64 - mid;
            let sinc = if n == 0.0 {
                2.0 * cut
            } else {
                (2.0 * PI * cut * n).sin() / (PI * n)
            };
            sinc * (0.54 - 0.46 * (2.0 * PI * i as f64 / (taps - 1) as f64).cos())
        })
        .collect();
    let sum: f64 = h.iter().sum();
    h.iter().map(|v| (v / sum) as f32).collect()
}

/// Streaming linear resampler from `src_rate` to 16 kHz. Carries its
/// fractional read position and left-neighbour sample across `feed`
/// calls so chunk boundaries don't glitch.
#[derive(Debug, Clone)]
pub struct LinearResampler {
    src_rate: f64,
    /// Fractional read position into the *input* stream, carried across
    /// `feed` calls so chunk boundaries don't glitch.
    pos: f64,
    /// Last sample of the previous chunk — the left neighbour for the
    /// first interpolation of the next chunk.
    prev: f32,
    primed: bool,
    /// Anti-alias taps (empty when not downsampling) and the last
    /// `taps - 1` input samples they need from the previous chunk.
    taps: Vec<f32>,
    history: Vec<f32>,
}

impl LinearResampler {
    #[must_use]
    pub fn new(src_rate: f64) -> Self {
        let taps = if src_rate > WHISPER_RATE {
            // 0.45 × 16 kHz = 7.2 kHz: under the new Nyquist, over speech.
            lowpass(0.45 * WHISPER_RATE / src_rate, AA_TAPS)
        } else {
            Vec::new()
        };
        Self {
            src_rate,
            pos: 0.0,
            prev: 0.0,
            primed: false,
            history: vec![0.0; taps.len().saturating_sub(1)],
            taps,
        }
    }

    /// `input` through the anti-alias filter (as is when upsampling).
    fn filter(&mut self, input: &[f32]) -> Vec<f32> {
        if self.taps.is_empty() {
            return input.to_vec();
        }
        let k = self.taps.len();
        let mut buf = std::mem::take(&mut self.history);
        buf.extend_from_slice(input);
        let out = (0..input.len())
            .map(|i| {
                buf[i..i + k]
                    .iter()
                    .zip(self.taps.iter().rev())
                    .map(|(x, h)| x * h)
                    .sum()
            })
            .collect();
        self.history = buf[buf.len() - (k - 1)..].to_vec();
        out
    }

    /// True when the source already is 16 kHz (passthrough).
    #[must_use]
    pub fn is_identity(&self) -> bool {
        (self.src_rate - WHISPER_RATE).abs() < f64::EPSILON
    }

    /// Resample one chunk into a freshly-allocated 16 kHz buffer.
    #[must_use]
    pub fn feed(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if self.is_identity() {
            return input.to_vec();
        }

        let filtered = self.filter(input);
        let input = filtered.as_slice();
        let step = self.src_rate / WHISPER_RATE; // input samples per output sample
        let mut out = Vec::new();
        if !self.primed {
            self.prev = input[0];
            self.primed = true;
        }
        // `pos` is an absolute index into a virtual stream whose sample
        // -1 is `self.prev` and 0..n-1 is `input`. Emit until we'd need
        // a sample past the end of this chunk.
        let n = input.len();
        while self.pos < (n - 1) as f64 {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let idx = i as isize;
            let a = if idx < 0 {
                self.prev
            } else {
                input[idx as usize]
            };
            let b = input[(idx + 1) as usize];
            out.push(a + (b - a) * frac);
            self.pos += step;
        }
        // Carry the fractional remainder into the next chunk's
        // coordinate space and stash the trailing sample as the next
        // left-neighbour.
        self.pos -= n as f64;
        self.prev = input[n - 1];
        out
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev = 0.0;
        self.primed = false;
        self.history.iter_mut().for_each(|v| *v = 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_passes_through_when_already_16k() {
        let mut r = LinearResampler::new(16_000.0);
        assert!(r.is_identity());
        let out = r.feed(&[0.1, 0.2, 0.3]);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn empty_input_is_empty() {
        let mut r = LinearResampler::new(48_000.0);
        assert!(r.feed(&[]).is_empty());
    }

    #[test]
    fn downsample_48k_halves_roughly_threefold() {
        // 48k → 16k is a 3:1 decimation; a long ramp should yield ~1/3
        // the samples, monotonic in [first, last].
        let mut r = LinearResampler::new(48_000.0);
        let input: Vec<f32> = (0..300).map(|i| i as f32).collect();
        let out = r.feed(&input);
        // ~100 output samples (300/3), allow a couple either side.
        assert!((out.len() as i64 - 100).abs() <= 2, "got {}", out.len());
        // Monotonic non-decreasing for a ramp (past the filter's start-up).
        for w in out[AA_TAPS / 3..].windows(2) {
            assert!(w[1] >= w[0]);
        }
    }

    #[test]
    fn streaming_matches_one_shot() {
        // Feeding in two chunks must equal feeding the whole buffer at
        // once — the cross-chunk state is the whole point.
        let input: Vec<f32> = (0..240).map(|i| (i as f32 * 0.1).sin()).collect();
        let mut whole = LinearResampler::new(48_000.0);
        let a = whole.feed(&input);

        let mut split = LinearResampler::new(48_000.0);
        let mut b = split.feed(&input[..120]);
        b.extend(split.feed(&input[120..]));

        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b.iter()) {
            assert!((x - y).abs() < 1e-6, "{x} vs {y}");
        }
    }

    #[test]
    fn reset_clears_position() {
        let mut r = LinearResampler::new(48_000.0);
        let _ = r.feed(&[1.0, 2.0, 3.0, 4.0]);
        r.reset();
        // After reset, identical input yields identical output to a
        // fresh resampler.
        let mut fresh = LinearResampler::new(48_000.0);
        assert_eq!(
            r.feed(&[5.0, 6.0, 7.0, 8.0]),
            fresh.feed(&[5.0, 6.0, 7.0, 8.0])
        );
    }

    /// RMS of `x` after its first `skip` samples.
    fn rms(x: &[f32], skip: usize) -> f32 {
        let t = &x[skip.min(x.len())..];
        (t.iter().map(|v| v * v).sum::<f32>() / t.len().max(1) as f32).sqrt()
    }

    fn tone(rate: f64, hz: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (std::f64::consts::TAU * hz * i as f64 / rate).sin() as f32)
            .collect()
    }

    #[test]
    fn content_above_the_new_nyquist_is_filtered_not_aliased() {
        // A 12 kHz tone at 48 kHz would fold to 4 kHz — mid speech band.
        let mut r = LinearResampler::new(48_000.0);
        let out = r.feed(&tone(48_000.0, 12_000.0, 48_000));
        assert!(rms(&out, 200) < 0.05, "aliased rms {}", rms(&out, 200));
        // Speech-band content passes.
        let mut r = LinearResampler::new(48_000.0);
        let out = r.feed(&tone(48_000.0, 1_000.0, 48_000));
        assert!(rms(&out, 200) > 0.65, "passband rms {}", rms(&out, 200));
    }

    #[test]
    fn any_chunking_gives_the_same_output() {
        let input: Vec<f32> = (0..9_600)
            .map(|i| ((i * 7919) % 1000) as f32 / 500.0 - 1.0)
            .collect();
        let mut whole = LinearResampler::new(48_000.0);
        let a = whole.feed(&input);
        let mut split = LinearResampler::new(48_000.0);
        let mut b = Vec::new();
        let mut i = 0;
        for n in [1, 7, 480, 3, 1000, 2, 64].iter().cycle() {
            if i >= input.len() {
                break;
            }
            let j = (i + n).min(input.len());
            b.extend(split.feed(&input[i..j]));
            i = j;
        }
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-5));
    }
}
