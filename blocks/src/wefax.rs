//! `WefaxDemod` — HF weather-fax (WEFAX, F3C) decoder.
//!
//! Input: USB-demodulated audio (any rate; presets feed 8 kHz) with the
//! fax subcarrier around 1900 Hz — black 1500 Hz, white 2300 Hz. Tune the
//! dial 1.9 kHz below the assigned frequency (`listen --carrier
//! <assigned>` does it, `rx_freq_hz` = 1900).
//!
//! Chart lifecycle (the WMO / NOAA broadcast protocol):
//!
//! 1. **start tone** — black/white alternating at 300 Hz (IOC 576) or
//!    675 Hz (IOC 288) for ~5 s: picks the image width (`IOC × π`).
//! 2. **phasing** — ~30 s of lines carrying a short pulse (5 % of the
//!    line) at the line start. Folding them at the nominal line period
//!    gives the left edge, and the pulse's drift between the first and
//!    second 10 s gives the real samples-per-line (sound-card / SDR clock
//!    error = image slant).
//! 3. **image** — one row per line, each pixel the box average of its
//!    span of the discriminator output.
//! 4. **stop tone** — 450 Hz alternation; ends the chart.
//!
//! Output: `events` records (`t:"image"`, `mode:"wefax"`, keyed by `id`)
//! for chart start / progress / end, and — when `image_dir` is set
//! (node-side; the server points it at `<captures>/images/wefax`) — the
//! chart as an 8-bit greyscale PNG, rewritten as it grows so a UI can
//! show it while it paints. Rows never go through the event store.

use std::collections::VecDeque;

use anyhow::Result;
use serde::Deserialize;
use serde_json::json;
use web_time::{SystemTime, UNIX_EPOCH};

use crate::block::{
    drain_events_port, push_event_json, Block, BlockFactory, BlockIo, BlockSpec, InitCtx,
    InputPort, ParamKind, ParamSpec, Placement, PortSpec, PortType, ReconfigureScope, Work,
};

/// Fax subcarrier: black 1500 Hz, white 2300 Hz.
const CENTER_HZ: f64 = 1_900.0;
const DEVIATION_HZ: f64 = 400.0;
/// Tone-detector block length, seconds.
const BLOCK_S: f64 = 0.5;
/// Consecutive tone blocks that make a start / stop tone (1.5 s).
const TONE_BLOCKS: u32 = 3;
/// Fraction of the line the phasing pulse occupies.
const PULSE_FRAC: f64 = 0.05;
/// Phasing seconds folded for each of the two phase estimates.
const FOLD_S: f64 = 10.0;
/// Phasing lines stop being "phasing" once the line outside the pulse
/// varies this much (image content).
const PHASING_STD_MAX: f32 = 0.15;
/// Never wait for phasing longer than this before painting.
const PHASING_MAX_S: f64 = 45.0;
/// A chart that never sends a stop tone ends after this long.
const CHART_MAX_S: f64 = 25.0 * 60.0;
/// Joining mid-chart: seconds of history whose line-period correlation
/// is checked, the correlation that says "fax lines", and how many
/// consecutive tone blocks must agree.
const JOIN_WINDOW_S: f64 = 8.0;
const JOIN_CORR: f64 = 0.6;
const JOIN_BLOCKS: u32 = 6;
/// Rewrite the PNG / emit a progress record every this many rows.
const PROGRESS_ROWS: usize = 40;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct WefaxDemodParams {
    /// Construction-time hint; `init` reads the negotiated rate.
    pub sample_rate_hz: f32,
    /// Lines per minute (NOAA: 120).
    pub lpm: f32,
    /// Index of cooperation; 0 = from the start tone (576 / 288).
    pub ioc: f32,
    /// Subcarrier centre in the audio (the `--carrier` rule).
    pub rx_freq_hz: f32,
    /// Black ↔ white swap (a station sending reversed, or LSB tuning).
    pub reverse: bool,
    /// Where chart PNGs are written; empty = no files (browser side).
    pub image_dir: String,
}

impl Default for WefaxDemodParams {
    fn default() -> Self {
        Self {
            sample_rate_hz: 8_000.0,
            lpm: 120.0,
            ioc: 0.0,
            #[allow(clippy::cast_possible_truncation)]
            rx_freq_hz: CENTER_HZ as f32,
            reverse: false,
            image_dir: String::new(),
        }
    }
}

/// Which tone a detector block heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    None,
    Start576,
    Start288,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Idle,
    /// Hearing a start tone (IOC chosen).
    Start,
    /// Start tone over; buffering phasing lines from this sample.
    Phasing {
        from: u64,
    },
    /// Painting. `line0` = absolute sample of image line 0's start,
    /// `spl` = samples per line (slant-corrected).
    Image {
        line0: f64,
        spl: f64,
    },
}

pub struct WefaxDemod {
    params: WefaxDemodParams,
    fs: f64,
    // Discriminator.
    nco_phase: f64,
    taps: Vec<f32>,
    hist_re: Vec<f32>,
    hist_im: Vec<f32>,
    hist_pos: usize,
    prev: (f32, f32),
    // Luminance history: `lum[i]` is absolute sample `lum_start + i`.
    lum: VecDeque<f32>,
    lum_start: u64,
    n_abs: u64,
    // Tone detector.
    block: Vec<f32>,
    block_start: u64,
    tone: Tone,
    tone_run: u32,
    tone_onset: u64,
    no_tone_run: u32,
    // Chart.
    state: State,
    ioc: f64,
    width: usize,
    id: String,
    chart_start: u64,
    rows: Vec<u8>,
    nrows: usize,
    next_line: u64,
    slant_ppm: f64,
    phase_px: usize,
    /// Leading lines that still look like phasing are skipped up to here
    /// (absolute sample) — phasing outlasts what was buffered at lock.
    skip_until: f64,
    /// Consecutive blocks with fax-like line correlation while idle.
    join_run: u32,
    /// This chart was joined mid-transmission (no start tone / phasing:
    /// the left edge is a guess, slant nominal).
    joined: bool,
    path: Option<String>,
    events_out: Vec<u8>,
    health: crate::health::DecodeHealth,
}

impl WefaxDemod {
    pub fn new(params: WefaxDemodParams) -> Result<Self> {
        let fs = f64::from(params.sample_rate_hz).max(1_000.0);
        let mut d = Self {
            params,
            fs,
            nco_phase: 0.0,
            taps: Vec::new(),
            hist_re: Vec::new(),
            hist_im: Vec::new(),
            hist_pos: 0,
            prev: (1.0, 0.0),
            lum: VecDeque::new(),
            lum_start: 0,
            n_abs: 0,
            block: Vec::new(),
            block_start: 0,
            tone: Tone::None,
            tone_run: 0,
            tone_onset: 0,
            no_tone_run: 0,
            state: State::Idle,
            ioc: 576.0,
            width: 1810,
            id: String::new(),
            chart_start: 0,
            rows: Vec::new(),
            nrows: 0,
            next_line: 0,
            slant_ppm: 0.0,
            phase_px: 0,
            skip_until: 0.0,
            join_run: 0,
            joined: false,
            path: None,
            events_out: Vec::new(),
            health: crate::health::DecodeHealth::new(fs),
        };
        d.set_rate(fs);
        Ok(d)
    }

    fn set_rate(&mut self, fs: f64) {
        self.fs = fs;
        // Complex low-pass around the shifted subcarrier: ±900 Hz keeps
        // black..white (±400 Hz) plus the pixel-rate sidebands.
        let n = ((4.0 * fs / 900.0) as usize) | 1;
        #[allow(clippy::cast_possible_truncation)]
        let cutoff = (900.0 / fs) as f32;
        self.taps = crate::decimator::design_kaiser_lpf(n, cutoff, 6.0);
        self.hist_re = vec![0.0; n];
        self.hist_im = vec![0.0; n];
        self.hist_pos = 0;
        self.health = crate::health::DecodeHealth::new(fs);
    }

    /// Samples per line at the nominal LPM.
    fn spl_nominal(&self) -> f64 {
        self.fs * 60.0 / f64::from(self.params.lpm.max(1.0))
    }

    /// Discriminate one audio sample → luminance 0 (black) … 1 (white).
    fn lum_of(&mut self, x: f32) -> f32 {
        let w = 2.0 * std::f64::consts::PI * f64::from(self.params.rx_freq_hz) / self.fs;
        self.nco_phase = (self.nco_phase + w) % (2.0 * std::f64::consts::PI);
        #[allow(clippy::cast_possible_truncation)]
        let (s, c) = (self.nco_phase.sin() as f32, self.nco_phase.cos() as f32);
        let n = self.taps.len();
        self.hist_re[self.hist_pos] = x * c;
        self.hist_im[self.hist_pos] = -x * s;
        self.hist_pos = (self.hist_pos + 1) % n;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (k, t) in self.taps.iter().enumerate() {
            let i = (self.hist_pos + k) % n;
            re += t * self.hist_re[i];
            im += t * self.hist_im[i];
        }
        // Instantaneous frequency from the phase step.
        let (pr, pi) = self.prev;
        self.prev = (re, im);
        let dr = re * pr + im * pi;
        let di = im * pr - re * pi;
        let f = f64::from(di.atan2(dr)) * self.fs / (2.0 * std::f64::consts::PI)
            + f64::from(self.params.rx_freq_hz);
        #[allow(clippy::cast_possible_truncation)]
        let l = ((f - (CENTER_HZ - DEVIATION_HZ)) / (2.0 * DEVIATION_HZ)).clamp(0.0, 1.0) as f32;
        if self.params.reverse {
            1.0 - l
        } else {
            l
        }
    }

    /// Classify one tone block: the luminance swings black↔white at
    /// 300 / 675 / 450 Hz. Goertzel power of each, relative to the
    /// block's total AC energy.
    fn classify(block: &[f32], fs: f64) -> Tone {
        let n = block.len();
        if n < 16 {
            return Tone::None;
        }
        #[allow(clippy::cast_precision_loss)]
        let mean = block.iter().map(|&v| f64::from(v)).sum::<f64>() / n as f64;
        let energy: f64 = block.iter().map(|&v| (f64::from(v) - mean).powi(2)).sum();
        #[allow(clippy::cast_precision_loss)]
        if energy / (n as f64) < 0.02 {
            return Tone::None; // not a full black↔white swing
        }
        let ratio = |f: f64| {
            let w = 2.0 * std::f64::consts::PI * f / fs;
            let coeff = 2.0 * w.cos();
            let (mut s1, mut s2) = (0.0f64, 0.0f64);
            for &v in block {
                let s0 = f64::from(v) - mean + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let p = s1 * s1 + s2 * s2 - coeff * s1 * s2;
            #[allow(clippy::cast_precision_loss)]
            let r = 2.0 * p / (n as f64 * energy);
            r
        };
        let (r300, r450, r675) = (ratio(300.0), ratio(450.0), ratio(675.0));
        let best = r300.max(r450).max(r675);
        if best < 0.4 {
            Tone::None
        } else if best == r300 {
            Tone::Start576
        } else if best == r675 {
            Tone::Start288
        } else {
            Tone::Stop
        }
    }

    fn lum_at(&self, abs: u64) -> Option<f32> {
        let i = abs.checked_sub(self.lum_start)?;
        self.lum.get(usize::try_from(i).ok()?).copied()
    }

    /// Mean luminance over absolute samples `[a, b)` (fractional bounds).
    fn box_mean(&self, a: f64, b: f64) -> Option<f32> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (ia, ib) = (
            a.floor().max(0.0) as u64,
            (b.ceil().max(a.floor() + 1.0)) as u64,
        );
        let mut sum = 0.0f32;
        let mut n = 0u32;
        for s in ia..ib {
            sum += self.lum_at(s)?;
            n += 1;
        }
        #[allow(clippy::cast_precision_loss)]
        Some(sum / n.max(1) as f32)
    }

    /// Fold `[from, from + secs)` at the nominal line period and return
    /// the phasing pulse's centre within the line (samples) — the bin
    /// that differs most from the line's typical level, box-smoothed over
    /// the pulse width so both white-on-black and black-on-white work.
    fn pulse_centre(&self, from: u64, secs: f64) -> Option<f64> {
        let spl = self.spl_nominal();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bins = spl.round() as usize;
        let mut prof = vec![0.0f64; bins];
        let mut cnt = vec![0u32; bins];
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (secs * self.fs) as u64;
        for k in 0..n {
            let v = self.lum_at(from + k)?;
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            let b = ((k as f64 % spl) as usize).min(bins - 1);
            prof[b] += f64::from(v);
            cnt[b] += 1;
        }
        for (p, c) in prof.iter_mut().zip(&cnt) {
            *p /= f64::from((*c).max(1));
        }
        let mut sorted = prof.clone();
        sorted.sort_by(f64::total_cmp);
        let median = sorted[bins / 2];
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let w = ((spl * PULSE_FRAC) as usize).max(1);
        // Circular box sum of |profile − median|.
        let dev: Vec<f64> = prof.iter().map(|p| (p - median).abs()).collect();
        let mut acc: f64 = dev[..w].iter().sum();
        let (mut best, mut best_i) = (acc, 0usize);
        for i in 1..bins {
            acc += dev[(i + w - 1) % bins] - dev[i - 1];
            if acc > best {
                best = acc;
                best_i = i;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        Some((best_i as f64 + w as f64 / 2.0) % spl)
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
    }

    fn record(&mut self, event: &str) {
        let rec = json!({
            "t": "image",
            "mode": "wefax",
            "id": self.id,
            "event": event,
            "ioc": self.ioc,
            "lpm": self.params.lpm,
            "width": self.width,
            "lines": self.nrows,
            "slant_ppm": (self.slant_ppm * 10.0).round() / 10.0,
            "phase_px": self.phase_px,
            "joined": self.joined,
            "path": self.path,
        });
        tracing::info!(target: "decoder::wefax", id = %self.id, event, lines = self.nrows, "chart");
        push_event_json(&mut self.events_out, &rec);
    }

    fn begin_chart(&mut self, ioc: f64) {
        if matches!(self.state, State::Image { .. }) {
            self.end_chart();
        }
        self.ioc = if self.params.ioc > 0.0 {
            f64::from(self.params.ioc)
        } else {
            ioc
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let w = (self.ioc * std::f64::consts::PI).round() as usize;
        self.width = w;
        self.id = Self::now_ms().to_string();
        self.chart_start = self.n_abs;
        self.rows.clear();
        self.nrows = 0;
        self.slant_ppm = 0.0;
        self.phase_px = 0;
        self.path = None;
        self.joined = false;
        self.state = State::Start;
        self.record("start");
    }

    /// Phasing → image: estimate the left edge and slant from two folds
    /// of the phasing lines, then find where phasing gives way to the
    /// picture.
    fn lock_phase(&mut self, from: u64) {
        let spl0 = self.spl_nominal();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let fold = (FOLD_S * self.fs) as u64;
        let (Some(c1), Some(c2)) = (
            self.pulse_centre(from, FOLD_S),
            self.pulse_centre(from + fold, FOLD_S),
        ) else {
            return;
        };
        // Drift of the pulse between the two folds, circular in the line.
        let mut drift = c2 - c1;
        if drift > spl0 / 2.0 {
            drift -= spl0;
        } else if drift < -spl0 / 2.0 {
            drift += spl0;
        }
        #[allow(clippy::cast_precision_loss)]
        let lines_apart = fold as f64 / spl0;
        let mut spl = spl0 + drift / lines_apart;
        // A clock error beyond ±1000 ppm isn't slant, it's a bad lock.
        if ((spl / spl0) - 1.0).abs() > 1e-3 {
            spl = spl0;
        }
        self.slant_ppm = (spl / spl0 - 1.0) * 1e6;
        // Line starts: the pulse leads the line, so line start = its
        // leading edge. `c1` is the pulse's mean position over the first
        // fold, i.e. about its middle.
        #[allow(clippy::cast_precision_loss)]
        let first = from as f64 + c1 - spl * PULSE_FRAC / 2.0;
        // Painting skips leading lines while they still look like
        // phasing (see `is_phasing_line`), up to PHASING_MAX_S.
        let line0 = first;
        #[allow(clippy::cast_precision_loss)]
        {
            self.skip_until = from as f64 + PHASING_MAX_S * self.fs;
        }
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        {
            self.phase_px = ((first.rem_euclid(spl)) / spl * self.width as f64) as usize;
        }
        self.state = State::Image { line0, spl };
        self.next_line = 0;
        self.record("phased");
    }

    /// A phasing line: uniform outside the pulse, and the pulse (the
    /// line's first `PULSE_FRAC`) clearly contrasting with the rest — so a
    /// chart's plain white top margin isn't mistaken for phasing.
    fn is_phasing_line(&self, a: f64, spl: f64) -> bool {
        let pulse = self.box_mean(a, a + spl * PULSE_FRAC);
        let rest = self.box_mean(a + spl * PULSE_FRAC * 2.0, a + spl);
        let std = self.line_std(a + spl * PULSE_FRAC * 2.0, a + spl);
        matches!((pulse, rest, std), (Some(p), Some(r), Some(sd))
            if sd < PHASING_STD_MAX && (p - r).abs() > 0.5)
    }

    /// Correlation between the luminance and itself one line later, over
    /// the last `JOIN_WINDOW_S` — high for fax picture lines (each line
    /// resembles the one above), ~0 for noise or speech.
    fn line_corr(&self) -> Option<f64> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (lag, n) = (
            self.spl_nominal().round() as u64,
            (JOIN_WINDOW_S * self.fs) as u64,
        );
        let end = self.n_abs;
        let start = end.checked_sub(n + lag)?;
        if start < self.lum_start {
            return None;
        }
        let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0f64, 0.0, 0.0, 0.0, 0.0);
        // Every 4th sample is plenty for a correlation estimate.
        let mut k = 0u64;
        let mut cnt = 0.0f64;
        while k < n {
            let a = f64::from(self.lum_at(start + k)?);
            let b = f64::from(self.lum_at(start + k + lag)?);
            sa += a;
            sb += b;
            saa += a * a;
            sbb += b * b;
            sab += a * b;
            cnt += 1.0;
            k += 4;
        }
        let cov = sab / cnt - (sa / cnt) * (sb / cnt);
        let va = saa / cnt - (sa / cnt).powi(2);
        let vb = sbb / cnt - (sb / cnt).powi(2);
        if va < 1e-3 || vb < 1e-3 {
            return None; // flat: a carrier, not a picture
        }
        Some(cov / (va * vb).sqrt())
    }

    /// Start painting a chart already in progress: nominal line timing,
    /// the left edge unknown (the UI's shift control fixes it).
    fn join_chart(&mut self) {
        self.begin_chart(576.0);
        self.joined = true;
        #[allow(clippy::cast_precision_loss)]
        let line0 = self.n_abs as f64;
        self.state = State::Image {
            line0,
            spl: self.spl_nominal(),
        };
        self.skip_until = 0.0;
        self.next_line = 0;
        self.record("joined");
    }

    fn line_std(&self, a: f64, b: f64) -> Option<f32> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (ia, ib) = (a.max(0.0) as u64, b.max(0.0) as u64);
        let mut v = Vec::with_capacity(usize::try_from(ib.saturating_sub(ia)).unwrap_or(0));
        for s in ia..ib {
            v.push(self.lum_at(s)?);
        }
        if v.is_empty() {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let n = v.len() as f32;
        let m = v.iter().sum::<f32>() / n;
        Some((v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / n).sqrt())
    }

    /// Paint every image line that is fully buffered.
    fn paint(&mut self) {
        let State::Image { line0, spl } = self.state else {
            return;
        };
        loop {
            #[allow(clippy::cast_precision_loss)]
            let a = line0 + self.next_line as f64 * spl;
            #[allow(clippy::cast_precision_loss)]
            if a + spl > self.n_abs as f64 {
                break;
            }
            if self.nrows == 0 && a < self.skip_until && self.is_phasing_line(a, spl) {
                self.next_line += 1;
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let px = spl / self.width as f64;
            for x in 0..self.width {
                #[allow(clippy::cast_precision_loss)]
                let s = a + x as f64 * px;
                let v = self.box_mean(s, s + px).unwrap_or(0.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                self.rows.push((v * 255.0).round() as u8);
            }
            self.nrows += 1;
            self.next_line += 1;
            if self.nrows.is_multiple_of(PROGRESS_ROWS) {
                self.write_png();
                self.record("progress");
            }
        }
        // Keep a little before the next line; drop the rest.
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let keep_from = (line0 + self.next_line as f64 * spl - spl).max(0.0) as u64;
        self.trim(keep_from);
    }

    fn trim(&mut self, keep_from: u64) {
        while self.lum_start < keep_from && !self.lum.is_empty() {
            self.lum.pop_front();
            self.lum_start += 1;
        }
    }

    fn end_chart(&mut self) {
        // Rows painted during the stop tone are the tone, not the chart.
        if let State::Image { line0, spl } = self.state {
            if self.tone == Tone::Stop {
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss
                )]
                let keep = (((self.tone_onset as f64 - line0) / spl).floor().max(0.0)) as usize;
                if keep < self.nrows {
                    self.nrows = keep;
                    self.rows.truncate(keep * self.width);
                }
            }
        }
        if self.nrows > 0 {
            self.write_png();
            self.health.decodes += 1;
        }
        self.record("end");
        self.state = State::Idle;
        self.rows.clear();
        self.nrows = 0;
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn write_png(&mut self) {
        if self.params.image_dir.is_empty() || self.nrows == 0 {
            return;
        }
        let dir = std::path::PathBuf::from(&self.params.image_dir);
        let path = dir.join(format!("{}-wefax.png", self.id));
        let result = (|| -> Result<()> {
            std::fs::create_dir_all(&dir)?;
            let tmp = path.with_extension("png.tmp");
            let f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            #[allow(clippy::cast_possible_truncation)]
            let mut enc = png::Encoder::new(f, self.width as u32, self.nrows as u32);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&self.rows)?;
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        match result {
            Ok(()) => self.path = Some(path.display().to_string()),
            Err(e) => {
                tracing::warn!(target: "decoder::wefax", error = %e, "writing chart PNG failed")
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn write_png(&mut self) {}

    /// One tone block finished: update tone runs, drive the state machine.
    fn on_block(&mut self) {
        let tone = Self::classify(&self.block, self.fs);
        if tone == self.tone && tone != Tone::None {
            self.tone_run += 1;
        } else {
            self.tone = tone;
            self.tone_run = u32::from(tone != Tone::None);
            self.tone_onset = self.block_start;
        }
        self.no_tone_run = if tone == Tone::None {
            self.no_tone_run + 1
        } else {
            0
        };
        let held = self.tone_run >= TONE_BLOCKS;
        match (self.state, tone) {
            (State::Idle | State::Image { .. }, Tone::Start576) if held => self.begin_chart(576.0),
            (State::Idle | State::Image { .. }, Tone::Start288) if held => self.begin_chart(288.0),
            (State::Image { .. }, Tone::Stop) if held => self.end_chart(),
            (State::Start, Tone::None) if self.no_tone_run >= 2 => {
                self.state = State::Phasing {
                    from: self.block_start,
                };
            }
            _ => {}
        }
        #[allow(clippy::cast_precision_loss)]
        let chart_s = (self.n_abs - self.chart_start) as f64 / self.fs;
        if matches!(self.state, State::Image { .. }) && chart_s > CHART_MAX_S {
            self.end_chart();
        }
        if let State::Phasing { from } = self.state {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let need = (2.0 * FOLD_S * self.fs) as u64 + (self.spl_nominal() as u64);
            if self.n_abs >= from + need {
                self.lock_phase(from);
            }
        }
        // Idle: a chart may already be under way (tuned in late) — join
        // it once the line structure is unmistakable.
        if self.state == State::Idle {
            if self.line_corr().is_some_and(|c| c > JOIN_CORR) {
                self.join_run += 1;
            } else {
                self.join_run = 0;
            }
            if self.join_run >= JOIN_BLOCKS {
                self.join_run = 0;
                self.join_chart();
            }
        } else {
            self.join_run = 0;
        }
        // Idle: keep just enough history for the join check.
        if self.state == State::Idle {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let keep = ((JOIN_WINDOW_S + 1.0) * self.fs + self.spl_nominal()) as u64;
            self.trim(self.n_abs.saturating_sub(keep));
        }
    }
}

#[ferrite_blocks_macros::ferrite_block]
impl Block for WefaxDemod {
    fn spec() -> BlockSpec {
        BlockSpec {
            type_name: "WefaxDemod",
            placement: Placement::Either,
            inputs: &[PortSpec {
                name: "in",
                port_type: PortType::RealF32,
            }],
            outputs: &[PortSpec {
                name: "events",
                port_type: PortType::Events,
            }],
            params: &[
                ParamSpec {
                    key: "lpm",
                    label: "Lines per minute",
                    kind: ParamKind::EnumNumeric {
                        values: &[60.0, 90.0, 120.0, 240.0],
                        default: 120.0,
                        unit: "LPM",
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "NOAA / most stations: 120.",
                },
                ParamSpec {
                    key: "ioc",
                    label: "IOC",
                    kind: ParamKind::EnumNumeric {
                        values: &[0.0, 288.0, 576.0],
                        default: 0.0,
                        unit: "",
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Index of cooperation; 0 = from the start tone (300 Hz → 576, 675 Hz → 288). Width = IOC × π pixels.",
                },
                ParamSpec {
                    key: "rx_freq_hz",
                    label: "Subcarrier",
                    kind: ParamKind::Range {
                        min: 1_000.0,
                        max: 3_000.0,
                        step: 10.0,
                        default: 1_900.0,
                        unit: "Hz",
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Fax subcarrier centre in the audio (black = −400 Hz, white = +400 Hz). 1900 Hz with the dial 1.9 kHz below the assigned frequency — `listen --carrier <assigned>` derives the dial from it.",
                },
                ParamSpec {
                    key: "reverse",
                    label: "Reverse",
                    kind: ParamKind::Toggle { default: false },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Swap black and white (a reversed station, or LSB tuning).",
                },
            ],
            ai_notes: "HF weather fax (WEFAX). Feed USB audio with the subcarrier at rx_freq_hz (1900 Hz): tune with `listen --carrier <assigned freq> --preset wefax`. A chart starts on its start tone, locks phase and slant from the phasing lines, paints one row per line and ends on the stop tone; records `kind=image` (start / phased / progress / end, with `path` to the PNG). Schedules: tgftp.nws.noaa.gov/fax/hfreyes.txt (NMC Point Reyes 4346/8682/12786/17151.2/22527 kHz).",
        }
    }

    fn init(&mut self, ctx: &mut InitCtx<'_>) -> Result<()> {
        if let Some(rate) = ctx.input_rate("in") {
            if rate > 0.0 && (rate - self.fs).abs() > 0.5 {
                self.set_rate(rate);
            }
        }
        Ok(())
    }

    fn process(&mut self, io: &mut BlockIo<'_>) -> Result<Work> {
        let Some(src) = io
            .inputs
            .iter()
            .find(|p| p.name == "in")
            .and_then(InputPort::as_real_f32)
        else {
            return Ok(Work::new());
        };
        let consumed = src.len();
        if consumed == 0 {
            return Ok(Work::new());
        }
        let src = src.to_vec();
        self.health.level.push_real(&src);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let block_len = (BLOCK_S * self.fs) as usize;
        for x in src {
            let l = self.lum_of(x);
            self.lum.push_back(l);
            self.n_abs += 1;
            if self.block.is_empty() {
                self.block_start = self.n_abs - 1;
            }
            self.block.push(l);
            if self.block.len() >= block_len {
                self.on_block();
                self.block.clear();
            }
        }
        self.paint();
        let mut w = Work::new();
        w.consumed[0] = consumed;
        drain_events_port(io, &mut self.events_out, &mut w);
        Ok(w)
    }

    fn apply_live_params(&mut self, delta: &serde_json::Value) -> Result<bool> {
        let Some(o) = delta.as_object() else {
            return Ok(false);
        };
        let mut changed = false;
        if let Some(s) = o.get("image_dir").and_then(serde_json::Value::as_str) {
            self.params.image_dir = s.to_string();
            changed = true;
        }
        if let Some(b) = o.get("reverse").and_then(serde_json::Value::as_bool) {
            self.params.reverse = b;
            changed = true;
        }
        Ok(changed)
    }

    fn health(&self) -> Option<serde_json::Value> {
        let state = match self.state {
            State::Idle => "idle",
            State::Start => "start-tone",
            State::Phasing { .. } => "phasing",
            State::Image { .. } => "image",
        };
        Some(self.health.json(json!({
            "state": state,
            "lines": self.nrows,
            "slant_ppm": self.slant_ppm,
        })))
    }
}

impl BlockFactory for WefaxDemod {
    fn construct(params: &serde_json::Value) -> Result<Box<dyn Block>> {
        let p: WefaxDemodParams = crate::block::deserialize_params(params)?;
        Ok(Box::new(WefaxDemod::new(p)?))
    }
}

#[cfg(test)]
mod tests;
