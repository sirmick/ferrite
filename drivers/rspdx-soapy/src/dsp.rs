//! The receive-side processing the official SDRplay library does in
//! software and the open driver therefore has to do itself: DC removal,
//! IQ-imbalance correction, AGC measurement, and the HDR path's digital
//! down-conversion (HDR delivers real direct samples on I).

use std::f64::consts::TAU;

/// One-pole DC tracker per rail plus a blind IQ-balance corrector
/// (Q' = (Q - c1*I) / c2, from smoothed second moments).
pub struct Corrector {
    dc_i: f32,
    dc_q: f32,
    ii: f32,
    qq: f32,
    iq: f32,
    pub dc: bool,
    pub iq_corr: bool,
}

/// DC tracker pole: ~2.5 ms at 2 MS/s, a few Hz wide — narrower than the
/// API's tracker, so a carrier parked at centre survives.
const DC_ALPHA: f32 = 2e-4;
/// IQ statistics smoothing (per block, not per sample).
const IQ_ALPHA: f32 = 0.02;

impl Corrector {
    pub fn new() -> Self {
        Self {
            dc_i: 0.0,
            dc_q: 0.0,
            ii: 1.0,
            qq: 1.0,
            iq: 0.0,
            dc: true,
            iq_corr: true,
        }
    }

    /// In place on interleaved I/Q.
    pub fn process(&mut self, x: &mut [f32]) {
        if self.dc {
            for s in x.as_chunks_mut::<2>().0 {
                self.dc_i += DC_ALPHA * (s[0] - self.dc_i);
                self.dc_q += DC_ALPHA * (s[1] - self.dc_q);
                s[0] -= self.dc_i;
                s[1] -= self.dc_q;
            }
        }
        if self.iq_corr {
            let (mut ii, mut qq, mut iq) = (0f64, 0f64, 0f64);
            for s in x.as_chunks::<2>().0 {
                let (i, q) = (f64::from(s[0]), f64::from(s[1]));
                ii += i * i;
                qq += q * q;
                iq += i * q;
            }
            let n = (x.len() / 2).max(1) as f64;
            self.ii += IQ_ALPHA * ((ii / n) as f32 - self.ii);
            self.qq += IQ_ALPHA * ((qq / n) as f32 - self.qq);
            self.iq += IQ_ALPHA * ((iq / n) as f32 - self.iq);
            if self.ii > 1e-12 {
                let c1 = self.iq / self.ii;
                let c2sq = (self.qq - c1 * c1 * self.ii) / self.ii;
                if c2sq > 0.25 && c2sq < 4.0 {
                    let inv_c2 = 1.0 / c2sq.sqrt();
                    for s in x.as_chunks_mut::<2>().0 {
                        s[1] = (s[1] - c1 * s[0]) * inv_c2;
                    }
                }
            }
        }
    }
}

/// HDR: mix the real direct-sampled I rail down from `center_hz` and
/// low-pass, keeping the ADC rate, so callers see ordinary complex baseband.
pub struct HdrDdc {
    phase: f64,
    step: f64,
    taps: Vec<f32>,
    hist_i: Vec<f32>,
    hist_q: Vec<f32>,
    pos: usize,
    key: (u64, u64, u64),
}

impl HdrDdc {
    pub fn new() -> Self {
        Self {
            phase: 0.0,
            step: 0.0,
            taps: Vec::new(),
            hist_i: Vec::new(),
            hist_q: Vec::new(),
            pos: 0,
            key: (0, 0, 0),
        }
    }

    fn configure(&mut self, center_hz: f64, fs: f64, bw_hz: f64) {
        let key = (center_hz.to_bits(), fs.to_bits(), bw_hz.to_bits());
        if key == self.key {
            return;
        }
        self.key = key;
        self.step = -TAU * center_hz / fs;
        // The image of a real input sits 2*center away; keep the passband
        // inside both it and the requested bandwidth.
        let cutoff = (bw_hz / 2.0).min(0.9 * center_hz).max(5e3) / fs;
        let n = 127usize;
        let m = (n - 1) as f64 / 2.0;
        self.taps = (0..n)
            .map(|k| {
                let t = k as f64 - m;
                let sinc = if t == 0.0 {
                    2.0 * cutoff
                } else {
                    (TAU * cutoff * t).sin() / (std::f64::consts::PI * t)
                };
                let w = 0.42 - 0.5 * (TAU * k as f64 / (n - 1) as f64).cos()
                    + 0.08 * (2.0 * TAU * k as f64 / (n - 1) as f64).cos();
                (sinc * w) as f32
            })
            .collect();
        let g: f32 = self.taps.iter().sum();
        for t in &mut self.taps {
            *t /= g / 2.0; // x2: a real tone splits its power between +/-f
        }
        self.hist_i = vec![0.0; n];
        self.hist_q = vec![0.0; n];
        self.pos = 0;
    }

    /// `x` interleaved I/Q from the ADC (only I is meaningful); rewritten in place.
    pub fn process(&mut self, x: &mut [f32], center_hz: f64, fs: f64, bw_hz: f64) {
        self.configure(center_hz, fs, bw_hz);
        let n = self.taps.len();
        for s in x.as_chunks_mut::<2>().0 {
            let (sn, cs) = self.phase.sin_cos();
            self.phase += self.step;
            if self.phase < -TAU {
                self.phase += TAU;
            }
            let r = s[0];
            self.hist_i[self.pos] = r * cs as f32;
            self.hist_q[self.pos] = r * sn as f32;
            let (mut ai, mut aq) = (0f32, 0f32);
            let mut idx = self.pos;
            for t in &self.taps {
                ai += t * self.hist_i[idx];
                aq += t * self.hist_q[idx];
                idx = if idx == 0 { n - 1 } else { idx - 1 };
            }
            self.pos = (self.pos + 1) % n;
            s[0] = ai;
            s[1] = aq;
        }
    }
}

/// Software AGC in the API's style: hold the block power near a dBFS set
/// point by stepping the baseband gain reduction (IFGR), at most ~50 Hz.
pub struct Agc {
    pub enabled: bool,
    pub setpoint_dbfs: f32,
    acc: f64,
    n: usize,
}

impl Agc {
    pub fn new() -> Self {
        Self {
            enabled: false,
            setpoint_dbfs: -30.0,
            acc: 0.0,
            n: 0,
        }
    }

    /// Feed a block (full scale = 1.0); returns a new IFGR when it should move.
    pub fn update(&mut self, x: &[f32], fs: f64, gr_db: u8) -> Option<u8> {
        if !self.enabled {
            return None;
        }
        for v in x {
            self.acc += f64::from(*v) * f64::from(*v);
        }
        self.n += x.len() / 2;
        if (self.n as f64) < fs / 50.0 {
            return None;
        }
        let p = 10.0 * (self.acc / self.n as f64 + 1e-20).log10();
        self.acc = 0.0;
        self.n = 0;
        let err = p as f32 - self.setpoint_dbfs;
        if err.abs() < 3.0 {
            return None;
        }
        let next = (f32::from(gr_db) + err.clamp(-10.0, 10.0))
            .round()
            .clamp(20.0, 59.0) as u8;
        (next != gr_db).then_some(next)
    }
}
