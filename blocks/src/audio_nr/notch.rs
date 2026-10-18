//! Adaptive LMS auto-notch — suppresses narrowband tones (heterodynes,
//! CW carriers, power-line harmonics) inside an otherwise broadband
//! audio channel.
//!
//! ### Prediction-error structure
//!
//! The classic "ANC" trick: take `x[n]`, push a *delayed* copy into an
//! LMS filter whose desired output is `x[n]`, subtract the filter's
//! prediction. The delay must decorrelate everything *except* steady
//! tones: a pure tone at `f` is predictable from its delayed self at
//! any delay (`cos(ωn)` = linear combination of `cos(ω(n-D))`), so the
//! filter converges onto it and the subtraction notches it — but
//! **speech is predictable over short delays too**: its formants keep
//! it correlated for tens of samples at 48 kHz. With `D` = 1–2 the
//! filter predicted the voice and cancelled it (an SSB recording was
//! unrecognisable after the notch alone); `D` ≈ 16 (0.33 ms) still
//! takes a heterodyne down ~25 dB and leaves speech intact
//! (`audio_nr_level_probe`).
//!
//! No frequency knob, no estimator, no explicit detector — the LMS
//! gradient finds whatever narrowband content is in the signal.
//!
//! ### Why not a biquad
//!
//! A static biquad notch works if you know the tone frequency. For
//! heterodynes on HF SSB you usually don't, and they drift. An
//! adaptive LMS notch tracks.

use ferrite_liquid_dsp::EqLms;

pub struct NotchStage {
    inner: EqLms,
    delay_line: Vec<f32>,
    delay_write: usize,
}

impl NotchStage {
    pub fn new(taps: u32, mu: f32, delay_samples: u32) -> Result<Self, &'static str> {
        let mut inner = EqLms::new(taps)?;
        inner.set_bw(mu);
        let d = delay_samples.max(1) as usize;
        Ok(Self {
            inner,
            delay_line: vec![0.0; d],
            delay_write: 0,
        })
    }

    /// Decorrelation delay (samples at 48 kHz) that keeps speech: long
    /// enough that a voice isn't predictable across it, short enough to
    /// still lock a drifting heterodyne.
    pub const SPEECH_SAFE_DELAY: u32 = 16;

    pub fn set_mu(&mut self, mu: f32) {
        self.inner.set_bw(mu);
    }

    pub fn reset(&mut self) {
        self.inner.reset();
        self.delay_line.fill(0.0);
        self.delay_write = 0;
    }

    /// Run the notch in place. Per-sample: buffer the current input,
    /// feed the *oldest* delayed sample into the LMS predictor, ask
    /// for its prediction of `x[n]`, subtract to get the notched
    /// residual, step the LMS tap-update with the error.
    pub fn run(&mut self, buf: &mut [f32]) {
        let d = self.delay_line.len();
        for x in buf {
            let current = *x;
            // Read out the oldest slot, overwrite with the newest.
            let oldest = self.delay_line[self.delay_write];
            self.delay_line[self.delay_write] = current;
            self.delay_write = (self.delay_write + 1) % d;

            self.inner.push(oldest);
            let pred = self.inner.execute();
            let residual = current - pred;
            // LMS step: desired = current sample, actual = filter out.
            self.inner.step(current, pred);
            *x = residual;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NotchStage;

    /// Removes a steady tone but keeps a short-term-correlated signal (a
    /// stand-in for speech: noise through a ~1 kHz formant-like
    /// resonator, correlated over tens of samples) at the speech-safe delay — and shows the
    /// old 2-sample delay cancelling that signal.
    #[test]
    fn keeps_correlated_signal_at_speech_safe_delay() {
        use core::f32::consts::TAU;
        let fs = 48_000.0_f32;
        let n = 96_000usize;
        let mut rng: u32 = 0x1234_5678;
        let mut rand = || -> f32 {
            rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((rng >> 8) & 0x00FF_FFFF) as f32 / 8_388_608.0 - 1.0
        };
        // Two-pole resonator at 1 kHz, r = 0.95 (~760 Hz wide, formant-like).
        let (r, w0) = (0.95_f32, TAU * 1_000.0 / fs);
        let (a1, a2) = (2.0 * r * w0.cos(), -r * r);
        let (mut y1, mut y2) = (0.0_f32, 0.0_f32);
        let formant: Vec<f32> = (0..n)
            .map(|_| {
                let y = rand() * 0.05 + a1 * y1 + a2 * y2;
                y2 = y1;
                y1 = y;
                y
            })
            .collect();
        let tone = |i: usize| 0.3 * (TAU * 2_300.0 * i as f32 / fs).sin();
        let power = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
        let run = |delay: u32, with_tone: bool| -> Vec<f32> {
            let mut st = NotchStage::new(64, 0.01, delay).unwrap();
            let mut x: Vec<f32> = (0..n)
                .map(|i| formant[i] + if with_tone { tone(i) } else { 0.0 })
                .collect();
            st.run(&mut x);
            x[n / 2..].to_vec()
        };
        let kept = |delay| 10.0 * (power(&run(delay, false)) / power(&formant[n / 2..])).log10();
        let safe = kept(NotchStage::SPEECH_SAFE_DELAY);
        let old = kept(2);
        assert!(
            safe > -4.0,
            "speech-safe delay kept the formant at {safe:.1} dB"
        );
        assert!(
            old < safe - 6.0,
            "2-sample delay should cancel it (got {old:.1} vs {safe:.1} dB)"
        );
        // ...and the tone still goes.
        let with = run(NotchStage::SPEECH_SAFE_DELAY, true);
        // Tone amplitude at 2.3 kHz in the output (Goertzel over the tail).
        let w = TAU * 2_300.0 / fs;
        let (mut re, mut im) = (0.0_f32, 0.0_f32);
        for (i, v) in with.iter().enumerate() {
            let k = (i + n / 2) as f32;
            re += v * (w * k).cos();
            im += v * (w * k).sin();
        }
        let amp = 2.0 * (re * re + im * im).sqrt() / with.len() as f32;
        let tone_db = 20.0 * (amp / 0.3).log10();
        assert!(tone_db < -15.0, "tone only down {tone_db:.1} dB");
    }

    #[test]
    fn suppresses_tone_in_noise() {
        use core::f32::consts::TAU;
        let fs = 48_000.0_f32;
        let f = 3_000.0_f32;
        let n = 40_000usize;
        let mut rng: u32 = 0xDEAD_BEEF;
        let mut rand = || -> f32 {
            rng = rng.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((rng >> 8) & 0x00FF_FFFF) as f32 / 8_388_608.0 - 1.0
        };

        let mut buf: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / fs;
                (TAU * f * t).cos() * 0.5 + rand() * 0.1
            })
            .collect();

        let mut stage = NotchStage::new(64, 0.01, 1).expect("create");
        stage.run(&mut buf);

        let goertzel = |xs: &[f32]| -> f32 {
            let k = TAU * f / fs;
            let c = 2.0 * k.cos();
            let (mut s1, mut s2) = (0.0_f32, 0.0_f32);
            for &x in xs {
                let s0 = x + c * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            (s1 * s1 + s2 * s2 - c * s1 * s2).sqrt() / xs.len() as f32
        };
        let q = n / 4;
        let start = goertzel(&buf[0..q]);
        let end = goertzel(&buf[3 * q..]);
        let db = 20.0 * (start / end.max(1e-9)).log10();
        assert!(db > 15.0, "expected >15 dB suppression, got {db:.1}");
    }
}
