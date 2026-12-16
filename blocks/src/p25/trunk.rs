//! `P25Trunk` — trunk following over one wide IQ window (stage 3–4 of
//! `docs/plans/trunking.md`): the control channel and every active voice
//! carrier are cut out of the same stream, inside one block, so a grant
//! becomes audio without a server round trip and the whole chain replays
//! deterministically from a wideband capture.
//!
//! - **Control channel**: a [`Ddc`] at `cc_hz` (absolute; the offset from
//!   the LO comes from the input's centre frequency, which the runtime
//!   hands `init` / `update_rates` — or `lo_hz`, pushed live when the
//!   window is re-centred without a rebuild) → FM discriminator →
//!   [`P25ControlDecoder`] → `trunk` records (system / iden / site / call /
//!   end), forwarded on `events`.
//! - **Voice**: a `call` inside the window opens (or joins) a [`Carrier`] —
//!   its own DDC + discriminator feeding a pooled dsd-fme helper
//!   (`-f2 -X <wacn sysid nac>` for a Phase II carrier, whose two TDMA
//!   slots come back separately and are routed to their two calls; `-f1`
//!   for an FDMA one). Encrypted grants are skipped. A carrier with no
//!   call left is closed after [`CARRIER_IDLE_S`].
//! - **Per call**: speech is written to `<record_dir>/<start>-tg<TG>.wav`
//!   (8 kHz mono) when `record_dir` is set, and queued for `out`, which
//!   plays one talker at a time (scanner-style hold, see `play`).
//! - **Demod**: every channel (control and voice) goes through an RRC
//!   matched filter and a symbol-spaced differential detector
//!   ([`Detector::Differential`]) — simulcast LSM needs it — tuned with an
//!   AFC learnt off the control channel (the radio's ppm error). Its
//!   `end` record carries `voice` (`clear` / `encrypted` / `unverified`),
//!   and for clear calls `voiced_s` and the `path`.
//! - **Clear-only rule**: a vocoder fed ciphertext still outputs "speech"
//!   (noise in frame-sized blocks), and a call first heard on a grant
//!   *update* carries no encryption bit. So audio is played and kept only
//!   once the call is positively clear — an explicit grant with the bit
//!   unset, or the voice channel's own MAC saying plain Group Voice — and
//!   a talkgroup seen encrypted once is skipped from then on.
//!
//! Native only: the voice helper is a subprocess.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use anyhow::Result;
use ferrite_liquid_dsp::{FirdecimCx, Nco};
use num_complex::Complex;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{P25ControlDecoder, TrunkEvent};
use crate::block::{
    drain_events_port, Block, BlockFactory, BlockIo, BlockSpec, InitCtx, InputPort, OutputPort,
    ParamKind, ParamSpec, Placement, PortSpec, PortType, ReconfigureScope, Work,
};
use crate::dsd_helper::native::{resolve_helper, Worker};

/// Channel rate every DDC lands on (10 samples / symbol at 4800 Bd).
pub const CHANNEL_RATE_HZ: f64 = 48_000.0;
/// Synthesised speech rate.
pub const VOICE_RATE_HZ: f64 = 8_000.0;
/// Discriminator full scale (matches `FmDemod max_deviation_hz 5000`).
const FULL_SCALE_DEV_HZ: f64 = 5_000.0;
/// Channel filter edge (−6 dB). P25 occupies ±~6 kHz and carriers sit
/// 12.5 kHz apart: without it a busy neighbour lands in the
/// discriminator and the vocoder turns the mess into noise.
const CHANNEL_EDGE_HZ: f64 = 6_500.0;
/// Channel filter length at 48 kHz (Kaiser β 6: ~2 kHz transition).
const CHANNEL_TAPS: usize = 97;
/// Keep an idle carrier's helper this long for the next grant on it.
pub const CARRIER_IDLE_S: f64 = 3.0;
/// Fraction of the input rate usable for channels (the analog filter's
/// flat part at 9.6 MS/s / 8 MHz).
const USABLE_FRACTION: f64 = 0.4;
/// Speech queued for `out` per call (4 s) — a call waiting its turn, or
/// not yet confirmed clear, keeps its latest.
const TALK_CAP: usize = 32_000;
/// Jitter buffer: a talker starts (and restarts after running dry) once
/// this much is queued (300 ms) — dsd-fme hands Phase II speech back in
/// bursts (a 4V burst is 80 ms), late and unevenly.
const PREBUFFER: usize = 2_400;
/// Speech the helper delivers this long after its call ended (the
/// control channel's end runs ahead of dsd-fme) still plays.
const LATE_S: f64 = 1.0;
/// Cap on owed `out` samples (1 s).
const MAX_OWED: f64 = 8_000.0;
/// `out` holds one talker: after this much quiet (8 kHz samples, 1.5 s)
/// it moves to another talkgroup's call.
const HOLD_SAMPLES: usize = 12_000;
/// Phase 1 symbol rate (C4FM / CQPSK, the control channel too).
pub const P1_SYMBOL_RATE: f64 = 4_800.0;
/// Phase II symbol rate (H-DQPSK).
pub const P2_SYMBOL_RATE: f64 = 6_000.0;
/// Pulse shaping: root raised cosine, α 0.2 (LSM / H-DQPSK).
const RRC_ALPHA: f64 = 0.2;
/// RRC span each side, symbols.
const RRC_SPAN: usize = 8;
/// AFC time constant: the control channel's discriminator mean is
/// folded into the frequency correction over about this long.
const AFC_TAU_S: f64 = 2.0;
/// No good TSBK for this long on the control channel: hunt to the next
/// of `cc_hunt_hz` (a site's listed control channels are alternates —
/// only one is on the air).
const CC_HUNT_S: f64 = 3.0;
/// AFC pull-in limit (≈ 6.5 ppm at 770 MHz).
const AFC_MAX_HZ: f64 = 5_000.0;

/// The control channel's detector (Phase 1, 4800 Bd).
const CC_DETECTOR: Detector = Detector::Differential {
    symbol_rate_hz: P1_SYMBOL_RATE,
};

/// How a [`Ddc`] turns its channel into the samples a slicer reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Detector {
    /// Plain FM discriminator.
    Fm,
    /// An RRC matched filter, then the phase change across one symbol
    /// (`y[n]·y*[n−sps]`) scaled to the deviation it stands for — the
    /// same four levels as the discriminator (C4FM's ±600 / ±1800 Hz
    /// *are* ±π/4 / ±3π/4 per symbol at 4800 Bd), so it serves C4FM,
    /// simulcast CQPSK (LSM) and Phase II H-DQPSK alike. A plain
    /// discriminator integrates noise across the whole symbol and wraps
    /// on the ±3π/4 steps. Off-air on SVRCS's Central simulcast cell
    /// (2026-11-10): control channel 39 % → 4 % bad TSBKs (3× the good
    /// ones); Phase II voice 41 % → 83 % clean AMBE frames (with the AFC),
    /// ¼ as many heavily-errored ones.
    Differential { symbol_rate_hz: f64 },
}

/// Frequency shift → decimate → FM discriminate, at [`CHANNEL_RATE_HZ`].
pub struct Ddc {
    nco: Nco,
    decim: FirdecimCx,
    factor: usize,
    chunk: Vec<(f32, f32)>,
    n: usize,
    prev: Complex<f32>,
    out_rate: f64,
    /// Post-decimation channel filter and its delay line (doubled so a
    /// window is always contiguous).
    chan_taps: Vec<f32>,
    line: Vec<Complex<f32>>,
    pos: usize,
    det: Detector,
    /// [`Detector::Differential`]: the RRC (its delay line doubled, like the
    /// channel filter's), and the last `sps` filtered samples.
    rrc_taps: Vec<f32>,
    rrc_line: Vec<Complex<f32>>,
    rrc_pos: usize,
    sym_hist: VecDeque<Complex<f32>>,
}

/// Priority tiers: emergency, then `priority_1`, `priority_2`, the rest.
pub const TIER_EMERGENCY: u8 = 0;
pub const TIER_REST: u8 = 3;
/// Matched `lockout`: recorded, never played.
pub const TIER_LOCKOUT: u8 = u8::MAX;

/// Of the calls with speech waiting (`(seq, tg, tier)`), the one to play
/// after `held`: the best tier, then the held talkgroup's reply, then the
/// oldest.
fn pick_talker(
    held: Option<(u64, u32, u8)>,
    waiting: impl Iterator<Item = (u64, u32, u8)>,
) -> Option<(u64, u32, u8)> {
    let tg = held.map(|(_, tg, _)| tg);
    waiting.min_by_key(|&(seq, t, tier)| (tier, Some(t) != tg, seq))
}

/// `tg_text` keyed by talkgroup number (non-numeric keys dropped).
fn parse_tg_text(m: &BTreeMap<String, String>) -> std::collections::HashMap<u32, String> {
    m.iter()
        .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
        .collect()
}

/// The priority rules: regexes over a talkgroup's directory text
/// (`alpha tag | description | tag | agency`), first match wins.
#[derive(Default)]
struct Rules {
    p1: Option<regex::Regex>,
    p2: Option<regex::Regex>,
    lockout: Option<regex::Regex>,
}

impl Rules {
    fn compile(p1: &str, p2: &str, lockout: &str) -> Result<Self> {
        let re = |k: &str, s: &str| -> Result<Option<regex::Regex>> {
            if s.trim().is_empty() {
                return Ok(None);
            }
            regex::RegexBuilder::new(s)
                .case_insensitive(true)
                .build()
                .map(Some)
                .map_err(|e| anyhow::anyhow!("{k}: {e}"))
        };
        Ok(Self {
            p1: re("priority_1", p1)?,
            p2: re("priority_2", p2)?,
            lockout: re("lockout", lockout)?,
        })
    }

    fn tier(&self, text: &str) -> u8 {
        let hit = |r: &Option<regex::Regex>| r.as_ref().is_some_and(|r| r.is_match(text));
        if hit(&self.lockout) {
            TIER_LOCKOUT
        } else if hit(&self.p1) {
            1
        } else if hit(&self.p2) {
            2
        } else {
            TIER_REST
        }
    }
}

/// Root-raised-cosine taps, unit DC gain.
fn rrc_taps(sps: usize, alpha: f64, span: usize) -> Vec<f32> {
    use std::f64::consts::PI;
    #[allow(clippy::cast_precision_loss)]
    let sps_f = sps as f64;
    let half = span * sps;
    #[allow(clippy::cast_precision_loss)]
    let h: Vec<f64> = (0..=2 * half)
        .map(|i| {
            let t = (i as f64 - half as f64) / sps_f;
            if t.abs() < 1e-9 {
                1.0 - alpha + 4.0 * alpha / PI
            } else if ((4.0 * alpha * t).abs() - 1.0).abs() < 1e-9 {
                alpha / 2f64.sqrt()
                    * ((1.0 + 2.0 / PI) * (PI / (4.0 * alpha)).sin()
                        + (1.0 - 2.0 / PI) * (PI / (4.0 * alpha)).cos())
            } else {
                ((PI * t * (1.0 - alpha)).sin() + 4.0 * alpha * t * (PI * t * (1.0 + alpha)).cos())
                    / (PI * t * (1.0 - (4.0 * alpha * t).powi(2)))
            }
        })
        .collect();
    let sum: f64 = h.iter().sum();
    #[allow(clippy::cast_possible_truncation)]
    h.iter().map(|v| (v / sum) as f32).collect()
}

impl Ddc {
    pub fn new(input_rate_hz: f64, shift_hz: f64) -> Result<Self> {
        Self::with_detector(input_rate_hz, shift_hz, Detector::Fm)
    }

    pub fn with_detector(input_rate_hz: f64, shift_hz: f64, det: Detector) -> Result<Self> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let factor = ((input_rate_hz / CHANNEL_RATE_HZ).round() as usize).max(2);
        let taps = crate::decimator::design_kaiser_lpf(
            16 * factor + 1,
            #[allow(clippy::cast_precision_loss)]
            {
                0.5 / factor as f32
            },
            6.0,
        );
        let decim = FirdecimCx::from_taps(
            u32::try_from(factor).map_err(|_| anyhow::anyhow!("factor"))?,
            &taps,
        )
        .map_err(|e| anyhow::anyhow!("firdecim_crcf: {e}"))?;
        let mut nco = Nco::new().map_err(|e| anyhow::anyhow!("nco_crcf: {e}"))?;
        #[allow(clippy::cast_possible_truncation)]
        nco.set_frequency((std::f64::consts::TAU * shift_hz / input_rate_hz) as f32);
        #[allow(clippy::cast_precision_loss)]
        let out_rate = input_rate_hz / factor as f64;
        #[allow(clippy::cast_possible_truncation)]
        let chan_taps = crate::decimator::design_kaiser_lpf(
            CHANNEL_TAPS,
            (CHANNEL_EDGE_HZ / out_rate) as f32,
            6.0,
        );
        let (sps, rrc) = match det {
            Detector::Fm => (1, vec![1.0]),
            Detector::Differential { symbol_rate_hz } => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let sps = ((out_rate / symbol_rate_hz).round() as usize).max(2);
                (sps, rrc_taps(sps, RRC_ALPHA, RRC_SPAN))
            }
        };
        Ok(Self {
            nco,
            decim,
            factor,
            chunk: vec![(0.0, 0.0); factor],
            n: 0,
            prev: Complex::new(0.0, 0.0),
            out_rate,
            line: vec![Complex::new(0.0, 0.0); 2 * chan_taps.len()],
            chan_taps,
            pos: 0,
            det,
            rrc_line: vec![Complex::new(0.0, 0.0); 2 * rrc.len()],
            rrc_taps: rrc,
            rrc_pos: 0,
            sym_hist: VecDeque::from(vec![Complex::new(0.0, 0.0); sps]),
        })
    }

    pub fn set_shift(&mut self, input_rate_hz: f64, shift_hz: f64) {
        #[allow(clippy::cast_possible_truncation)]
        self.nco
            .set_frequency((std::f64::consts::TAU * shift_hz / input_rate_hz) as f32);
    }

    /// The realised channel rate.
    #[must_use]
    pub fn out_rate_hz(&self) -> f64 {
        self.out_rate
    }

    /// One sample through the channel filter.
    fn channel(&mut self, x: Complex<f32>) -> Complex<f32> {
        fir(&self.chan_taps, &mut self.line, &mut self.pos, x)
    }

    /// Wideband samples in, discriminator samples (full scale = 5 kHz
    /// deviation) appended to `out`.
    pub fn push(&mut self, src: &[Complex<f32>], out: &mut Vec<f32>) {
        #[allow(clippy::cast_possible_truncation)]
        let k = (self.out_rate / (std::f64::consts::TAU * FULL_SCALE_DEV_HZ)) as f32;
        // Phase across one symbol → the deviation it stands for.
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let k_sym = (self.out_rate
            / self.sym_hist.len() as f64
            / (std::f64::consts::TAU * FULL_SCALE_DEV_HZ)) as f32;
        for x in src {
            self.chunk[self.n] = self.nco.mix_down_one(x.re, x.im);
            self.n += 1;
            if self.n == self.factor {
                self.n = 0;
                let (yr, yi) = self.decim.execute(&self.chunk);
                let y = self.channel(Complex::new(yr, yi));
                let v = match self.det {
                    Detector::Fm => {
                        let d = y * self.prev.conj();
                        self.prev = y;
                        d.im.atan2(d.re) * k
                    }
                    Detector::Differential { .. } => {
                        let y = fir(&self.rrc_taps, &mut self.rrc_line, &mut self.rrc_pos, y);
                        let old = self.sym_hist.pop_front().unwrap_or_default();
                        self.sym_hist.push_back(y);
                        let d = y * old.conj();
                        d.im.atan2(d.re) * k_sym
                    }
                };
                out.push(v.clamp(-1.0, 1.0));
            }
        }
    }
}

/// One sample through an FIR whose delay line is doubled (so a window
/// is always contiguous).
fn fir(taps: &[f32], line: &mut [Complex<f32>], pos: &mut usize, x: Complex<f32>) -> Complex<f32> {
    let n = taps.len();
    line[*pos] = x;
    line[*pos + n] = x;
    *pos = (*pos + 1) % n;
    // line[pos .. pos+n] is oldest → newest.
    let win = &line[*pos..*pos + n];
    let mut acc = Complex::new(0.0, 0.0);
    for (h, v) in taps.iter().rev().zip(win) {
        acc += v * *h;
    }
    acc
}

/// A call's recording (its `out` queue is the [`Playout`] talk `seq`).
struct CallAudio {
    tg: u32,
    /// Opening order; keys its [`Playout`] talk.
    seq: u64,
    /// Ciphertext: the helper (or a later grant) said so. Its "speech" is
    /// vocoded noise — never played, never kept.
    enc: bool,
    /// Positively clear (explicit grant / voice-channel MAC). Until then
    /// speech is only recorded, not played; unverified recordings are
    /// discarded at the end.
    clear: bool,
    wav: Option<(BufWriter<File>, PathBuf, u64, u32)>,
    voiced: u64,
}

impl CallAudio {
    fn push(&mut self, samples: &[f32]) {
        if self.enc {
            return;
        }
        // dsd-fme sends silence between frames; count speech, not padding.
        self.voiced += samples.iter().filter(|s| s.abs() > 1e-4).count() as u64;
        if let Some((w, _, _, bytes)) = &mut self.wav {
            for &s in samples {
                #[allow(clippy::cast_possible_truncation)]
                let v = (s.clamp(-1.0, 1.0) * 32_767.0) as i16;
                if w.write_all(&v.to_le_bytes()).is_ok() {
                    *bytes = bytes.saturating_add(2);
                }
            }
        }
    }

    /// Mark the call encrypted: drop what was queued and recorded.
    fn encrypted(&mut self) {
        self.enc = true;
        self.voiced = 0;
    }

    /// Close the WAV; its path when anything (clear) was voiced.
    fn finish(&mut self) -> Option<String> {
        let (mut w, path, pos, bytes) = self.wav.take()?;
        let _ = w.flush();
        let f = w.into_inner().ok()?;
        crate::wav::patch_wav_sizes(f, pos, bytes).ok()?;
        if self.voiced == 0 || self.enc || !self.clear {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        Some(path.display().to_string())
    }
}

/// One call's speech waiting for `out`.
struct Talk {
    tg: u32,
    buf: VecDeque<f32>,
    /// Only a positively clear call plays — queued from its first frame,
    /// so confirming it late doesn't clip its start.
    clear: bool,
    /// When its call ended (block time, s): play out what is left — and
    /// what the helper delivers within [`LATE_S`] — then drop it.
    ended: Option<f64>,
    /// Past the jitter buffer.
    primed: bool,
    /// Priority tier ([`TIER_EMERGENCY`] … [`TIER_REST`], or
    /// [`TIER_LOCKOUT`]); an emergency call stays one.
    tier: u8,
    emergency: bool,
}

/// `out`: one talker at a time. Two talkgroups summed are
/// unintelligible, so — like a scanner — it holds the call it plays until
/// that has been quiet for [`HOLD_SAMPLES`] (an ended call's reply on the
/// same talkgroup takes over at once), then moves to the best-tier,
/// oldest call with speech waiting. A call of a better tier interrupts at
/// once (the interrupted one is dropped from playback, still recorded).
/// The others keep queueing meanwhile.
struct Playout {
    talks: BTreeMap<u64, Talk>,
    /// The talk playing — its `seq`, talkgroup and tier.
    held: Option<(u64, u32, u8)>,
    quiet: usize,
    /// Tier-3 ("all else") calls play; off = only emergency, 1 and 2.
    play_rest: bool,
}

impl Default for Playout {
    fn default() -> Self {
        Self {
            talks: BTreeMap::new(),
            held: None,
            quiet: 0,
            play_rest: true,
        }
    }
}

impl Playout {
    fn open(&mut self, seq: u64, tg: u32, clear: bool, tier: u8) {
        self.talks.insert(
            seq,
            Talk {
                tg,
                buf: VecDeque::new(),
                clear,
                ended: None,
                primed: false,
                tier,
                emergency: tier == TIER_EMERGENCY,
            },
        );
    }

    /// The rules changed: re-tier every talk (emergencies stay).
    fn retier(&mut self, tier_of: impl Fn(u32) -> u8) {
        for t in self.talks.values_mut().filter(|t| !t.emergency) {
            t.tier = tier_of(t.tg);
        }
        if let Some((seq, _, tier)) = &mut self.held {
            if let Some(t) = self.talks.get(seq) {
                *tier = t.tier;
            }
        }
    }

    fn playable(&self, t: &Talk) -> bool {
        t.clear && t.tier != TIER_LOCKOUT && (t.tier < TIER_REST || self.play_rest)
    }

    /// Speech waiting from a talk that may play: `(seq, tg, tier)`.
    fn ready(&self) -> impl Iterator<Item = (u64, u32, u8)> + '_ {
        self.talks
            .iter()
            .filter(|(_, t)| self.playable(t) && !t.buf.is_empty())
            .map(|(&seq, t)| (seq, t.tg, t.tier))
    }

    /// A better tier waiting interrupts the held talk (dropped from
    /// playback; its call still records).
    fn preempt(&mut self) {
        let Some((seq, _, tier)) = self.held else {
            return;
        };
        let held_ok = self.talks.get(&seq).is_some_and(|t| self.playable(t));
        let held_tier = if held_ok { tier } else { u8::MAX };
        let Some(next) = self
            .ready()
            .filter(|&(s, _, t)| s != seq && t < held_tier)
            .min_by_key(|&(s, _, t)| (t, s))
        else {
            return;
        };
        if held_ok {
            self.talks.remove(&seq);
        }
        self.held = Some(next);
        self.quiet = 0;
    }

    fn push(&mut self, seq: u64, samples: &[f32]) {
        let Some(t) = self.talks.get_mut(&seq) else {
            return;
        };
        for &s in samples {
            if t.buf.len() >= TALK_CAP {
                t.buf.pop_front();
            }
            t.buf.push_back(s);
        }
    }

    fn set_clear(&mut self, seq: u64) {
        if let Some(t) = self.talks.get_mut(&seq) {
            t.clear = true;
        }
    }

    /// Ciphertext: never played.
    fn drop_talk(&mut self, seq: u64) {
        self.talks.remove(&seq);
    }

    fn end(&mut self, seq: u64, now_s: f64) {
        if let Some(t) = self.talks.get_mut(&seq) {
            t.ended.get_or_insert(now_s);
        }
    }

    /// Everything stops (retune): nothing late is coming.
    fn end_all(&mut self) {
        for t in self.talks.values_mut() {
            t.ended = Some(f64::NEG_INFINITY);
        }
    }

    /// Forget talks with nothing left to play.
    fn gc(&mut self, now_s: f64) {
        self.talks.retain(|_, t| match t.ended {
            None => true,
            Some(at) => t.clear && (!t.buf.is_empty() || now_s - at < LATE_S),
        });
    }

    fn play(&mut self, dst: &mut [f32]) {
        self.preempt();
        for d in dst.iter_mut() {
            *d = match self.next_sample() {
                Some(v) => v,
                // Nothing from the held talk: maybe move, and try again.
                None if self.reselect() => self.next_sample().unwrap_or(0.0),
                None => 0.0,
            };
        }
    }

    /// One sample from the held talk, if it has one to give.
    fn next_sample(&mut self) -> Option<f32> {
        let seq = self.held?.0;
        if !self.talks.get(&seq).is_some_and(|t| self.playable(t)) {
            return None;
        }
        let t = self.talks.get_mut(&seq)?;
        if !t.primed && (t.buf.len() >= PREBUFFER || t.ended.is_some()) {
            t.primed = true;
        }
        if !t.primed {
            return None;
        }
        let Some(v) = t.buf.pop_front() else {
            // Ran dry mid-call: buffer again.
            t.primed = t.ended.is_some();
            return None;
        };
        self.quiet = 0;
        Some(v.clamp(-1.0, 1.0))
    }

    /// Count one quiet sample; move to another talk when the held one is
    /// done or the hold ran out. `true` = moved.
    fn reselect(&mut self) -> bool {
        self.quiet = self.quiet.saturating_add(1);
        let held_tg = self.held.map(|(_, tg, _)| tg);
        let gone = self.held.is_none_or(|(seq, _, _)| {
            self.talks
                .get(&seq)
                .is_none_or(|t| !self.playable(t) || (t.ended.is_some() && t.buf.is_empty()))
        });
        if !gone && self.quiet < HOLD_SAMPLES {
            return false;
        }
        let held_seq = self.held.map(|h| h.0);
        let ready = self.ready().filter(|&(seq, _, _)| Some(seq) != held_seq);
        let Some(next) = pick_talker(self.held, ready) else {
            return false;
        };
        // Within the hold only the same talkgroup's reply takes over.
        if self.quiet >= HOLD_SAMPLES || self.held.is_none() || Some(next.1) == held_tg {
            self.held = Some(next);
            self.quiet = 0;
            return true;
        }
        false
    }
}

/// One voice carrier: its DDC, its helper, and the call on each slot.
struct Carrier {
    freq_hz: f64,
    ddc: Ddc,
    worker: Worker,
    calls: [Option<CallAudio>; 2],
    /// Each slot's last call (`seq`) and when it ended — speech the
    /// helper delivers after that still goes to its talk.
    last: [Option<(u64, f64)>; 2],
    idle_since: Option<f64>,
    disc: Vec<f32>,
    dropped: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct P25TrunkParams {
    pub input_rate_hz: f64,
    /// The control channel, Hz (live). Its offset — and every voice
    /// carrier's — is relative to the input's centre frequency (the LO).
    pub cc_hz: f64,
    /// Voice carriers followed at once (each is a DDC + a helper).
    pub max_carriers: usize,
    /// Follow voice at all (`false` = control channel only).
    pub voice: bool,
    /// Where per-call WAVs go; empty = don't record.
    pub record_dir: String,
    /// dsd-fme path (empty = `$FERRITE_DSD_FME` / PATH).
    pub helper_path: String,
    /// The site's control-channel candidates, Hz (live): while `cc_hz`
    /// decodes nothing for [`CC_HUNT_S`], move to the next.
    pub cc_hunt_hz: Vec<f64>,
    /// Priority rules (live): case-insensitive regexes over a talkgroup's
    /// directory text — first match wins; empty = unused.
    pub priority_1: String,
    pub priority_2: String,
    pub lockout: String,
    /// Tier 3 ("all else") plays.
    pub play_tier3: bool,
    /// Each talkgroup's directory text the rules match (`{"2451": "SJFD
    /// Dispatch | Fire Dispatch | Fire Dispatch | San Jose Fire"}`),
    /// pushed by the daemon for the system it bound (live).
    pub tg_text: BTreeMap<String, String>,
}

/// Defaults: dispatch first, then the public-safety services.
pub const DEFAULT_PRIORITY_1: &str = "dispatch";
pub const DEFAULT_PRIORITY_2: &str =
    r"\b(ems|fire|police|sheriff|law|medical|hospital|ambulance|rescue)\b";

impl Default for P25TrunkParams {
    fn default() -> Self {
        Self {
            input_rate_hz: 9_600_000.0,
            cc_hz: 0.0,
            max_carriers: 4,
            voice: true,
            record_dir: String::new(),
            helper_path: String::new(),
            cc_hunt_hz: Vec::new(),
            priority_1: DEFAULT_PRIORITY_1.into(),
            priority_2: DEFAULT_PRIORITY_2.into(),
            lockout: String::new(),
            play_tier3: true,
            tg_text: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Stats {
    carriers_opened: u64,
    calls_followed: u64,
    skipped_enc: u64,
    /// Calls followed until the voice channel showed them encrypted.
    dropped_enc: u64,
    skipped_window: u64,
    skipped_busy: u64,
    voice_samples: u64,
    tap_dropped: u64,
    cc_hunts: u64,
}

pub struct P25Trunk {
    params: P25TrunkParams,
    /// The input stream's centre (the LO), Hz; 0 until the first call.
    lo_hz: f64,
    /// The radio's frequency error at `cc_hz`, Hz, tracked off the
    /// control channel (its discriminator mean); every carrier is tuned
    /// with it scaled to its own frequency, so a call's first frames
    /// decode as well as its last. An RSPdx reads ≈ +0.76 ppm here.
    afc_hz: f64,
    /// Talkgroups seen encrypted — their later calls are skipped.
    enc_tgs: std::collections::BTreeSet<u32>,
    cc: Ddc,
    dec: P25ControlDecoder,
    carriers: BTreeMap<u64, Carrier>,
    disc: Vec<f32>,
    events_out: Vec<u8>,
    samples: u64,
    owed: f64,
    stats: Stats,
    /// The voice verdict of the call `end_call` just closed.
    last_verdict: Option<&'static str>,
    /// Calls opened so far (each call's `seq`).
    call_seq: u64,
    playout: Playout,
    /// Good TSBKs seen so far, and when the count last rose (block time).
    cc_ok: u64,
    cc_ok_at: f64,
    // Unlike the hunt timer, only a valid block on this tuning sets this.
    last_valid_cc: Option<f64>,
    rules: Rules,
    /// Each talkgroup's directory text (`tg_text`, pushed by the daemon
    /// for the system it bound), and the tiers worked out from it.
    tg_text: std::collections::HashMap<u32, String>,
    tiers: std::collections::HashMap<u32, u8>,
}

/// Carrier key: the frequency to the Hz.
fn key(freq_hz: f64) -> u64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let k = freq_hz.round() as u64;
    k
}

impl P25Trunk {
    pub fn new(mut params: P25TrunkParams) -> Result<Self> {
        // The LO is unknown until the stream's first call; `retune` aims
        // the DDC once it is.
        let cc = Ddc::with_detector(params.input_rate_hz, 0.0, CC_DETECTOR)?;
        let dec = P25ControlDecoder::new(cc.out_rate_hz(), false);
        let rules = Rules::compile(&params.priority_1, &params.priority_2, &params.lockout)?;
        let params_tg_text = std::mem::take(&mut params.tg_text);
        let playout = Playout {
            play_rest: params.play_tier3,
            ..Playout::default()
        };
        Ok(Self {
            params,
            lo_hz: 0.0,
            afc_hz: 0.0,
            enc_tgs: std::collections::BTreeSet::new(),
            cc,
            dec,
            carriers: BTreeMap::new(),
            disc: Vec::new(),
            events_out: Vec::new(),
            samples: 0,
            owed: 0.0,
            stats: Stats::default(),
            last_verdict: None,
            call_seq: 0,
            playout,
            cc_ok: 0,
            cc_ok_at: 0.0,
            last_valid_cc: None,
            rules,
            tg_text: parse_tg_text(&params_tg_text),
            tiers: std::collections::HashMap::new(),
        })
    }

    /// A talkgroup's tier by the rules ([`TIER_REST`] when the directory
    /// doesn't know it).
    fn tier_of(&mut self, tg: u32) -> u8 {
        if let Some(&t) = self.tiers.get(&tg) {
            return t;
        }
        let t = self
            .tg_text
            .get(&tg)
            .map_or(TIER_REST, |text| self.rules.tier(text));
        self.tiers.insert(tg, t);
        t
    }

    /// Rules or names changed: forget the tiers and re-tier the queue.
    fn rules_changed(&mut self) {
        self.tiers.clear();
        let (rules, text) = (&self.rules, &self.tg_text);
        self.playout
            .retier(|tg| text.get(&tg).map_or(TIER_REST, |t| rules.tier(t)));
    }

    /// The input's centre frequency (the LO), from the runtime's port
    /// negotiation.
    fn take_centre(&mut self, ctx: &InitCtx<'_>) {
        let lo = ctx
            .input_meta
            .iter()
            .find(|(n, _)| *n == "in")
            .map_or(0.0, |(_, m)| m.center_freq_hz);
        if lo > 0.0 && (lo - self.lo_hz).abs() > 0.5 {
            self.lo_hz = lo;
            self.retune();
        }
    }

    /// Re-aim the control channel at `cc_hz` for the current LO; voice
    /// carriers placed against an old LO are dropped.
    fn retune(&mut self) {
        self.last_valid_cc = None;
        self.cc.set_shift(
            self.params.input_rate_hz,
            self.params.cc_hz - self.lo_hz + self.afc_hz,
        );
        self.carriers.clear();
        self.playout.end_all();
    }

    /// Move to the next control-channel candidate when this one has
    /// decoded nothing for [`CC_HUNT_S`].
    fn hunt_cc(&mut self) {
        let now = self.now_s();
        let ok = self.dec.frames.stats.tsbk_ok;
        if ok > self.cc_ok {
            self.cc_ok = ok;
            self.last_valid_cc = Some(now);
            self.cc_ok_at = now;
            return;
        }
        if self.params.cc_hunt_hz.is_empty() || self.lo_hz <= 0.0 || now - self.cc_ok_at < CC_HUNT_S
        {
            return;
        }
        let list = &self.params.cc_hunt_hz;
        let at = list
            .iter()
            .position(|f| (f - self.params.cc_hz).abs() < 1.0);
        let next = list[at.map_or(0, |i| (i + 1) % list.len())];
        tracing::info!(target: "decoder::p25", from = self.params.cc_hz, to = next, "no control channel decoded — trying the next");
        self.params.cc_hz = next;
        self.stats.cc_hunts += 1;
        self.cc_ok_at = now;
        self.retune();
    }

    /// The frequency error at `freq_hz` (a crystal error scales with
    /// frequency).
    fn error_at(&self, freq_hz: f64) -> f64 {
        if self.params.cc_hz > 0.0 {
            self.afc_hz * freq_hz / self.params.cc_hz
        } else {
            0.0
        }
    }

    /// Fold the control channel's discriminator mean into the AFC and
    /// re-aim every DDC with it.
    fn track_afc(&mut self) {
        if self.disc.is_empty() || self.lo_hz <= 0.0 {
            return;
        }
        #[allow(clippy::cast_precision_loss)]
        let n = self.disc.len() as f64;
        let mean = self.disc.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
        let gain = (n / (self.cc.out_rate_hz() * AFC_TAU_S)).min(1.0);
        self.afc_hz =
            (self.afc_hz + gain * mean * FULL_SCALE_DEV_HZ).clamp(-AFC_MAX_HZ, AFC_MAX_HZ);
        let rate = self.params.input_rate_hz;
        self.cc
            .set_shift(rate, self.params.cc_hz - self.lo_hz + self.afc_hz);
        let lo = self.lo_hz;
        let (afc, cc_hz) = (self.afc_hz, self.params.cc_hz);
        for c in self.carriers.values_mut() {
            c.ddc
                .set_shift(rate, c.freq_hz - lo + afc * c.freq_hz / cc_hz);
        }
    }

    fn now_s(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let t = self.samples as f64 / self.params.input_rate_hz;
        t
    }

    fn emit(&mut self, v: &Value) {
        if let Ok(s) = serde_json::to_string(v) {
            self.events_out.extend_from_slice(s.as_bytes());
            self.events_out.push(b'\n');
        }
    }

    fn open_call(&mut self, e: &TrunkEvent) {
        let (Some(tg), Some(freq)) = (e.tg, e.freq_hz) else {
            return;
        };
        if e.enc == Some(true) {
            self.enc_tgs.insert(tg);
        }
        if self.enc_tgs.contains(&tg) {
            self.stats.skipped_enc += 1;
            return;
        }
        let shift = freq - self.lo_hz;
        if shift.abs() > USABLE_FRACTION * self.params.input_rate_hz {
            self.stats.skipped_window += 1;
            return;
        }
        let k = key(freq);
        if !self.carriers.contains_key(&k) {
            if self.carriers.len() >= self.params.max_carriers {
                // Reclaim an idle carrier before refusing.
                let idle = self
                    .carriers
                    .iter()
                    .find(|(_, c)| c.calls.iter().all(Option::is_none))
                    .map(|(k, _)| *k);
                match idle {
                    Some(old) => {
                        self.carriers.remove(&old);
                    }
                    None => {
                        self.stats.skipped_busy += 1;
                        return;
                    }
                }
            }
            let helper = resolve_helper(&self.params.helper_path);
            // `-ma`: dsd-fme picks its QPSK path for Phase II H-DQPSK —
            // its default C4FM slicer decoded ~5× fewer MAC PDUs off the
            // same carrier and the voice came out as noise (2026-11-02 A/B
            // on a captured TG 2701 call).
            let worker = match (e.slot, self.dec.tracker.p2_params()) {
                (Some(_), Some(x)) => Worker::spawn_split(&helper, "-f2", &format!("-ma -X {x}")),
                (Some(_), None) => Worker::spawn_split(&helper, "-f2", "-ma"),
                (None, _) => Worker::spawn(&helper, "-f1", "-ma"),
            };
            // A slotted grant is a Phase II (6000 Bd) carrier.
            let det = Detector::Differential {
                symbol_rate_hz: if e.slot.is_some() {
                    P2_SYMBOL_RATE
                } else {
                    P1_SYMBOL_RATE
                },
            };
            let Ok(ddc) =
                Ddc::with_detector(self.params.input_rate_hz, shift + self.error_at(freq), det)
            else {
                return;
            };
            self.stats.carriers_opened += 1;
            self.carriers.insert(
                k,
                Carrier {
                    freq_hz: freq,
                    ddc,
                    worker,
                    calls: [None, None],
                    last: [None, None],
                    idle_since: None,
                    disc: Vec::new(),
                    dropped: 0,
                },
            );
        }
        let slot = usize::from(e.slot.unwrap_or(0).min(1));
        let wav = self.open_wav(tg);
        self.call_seq += 1;
        let seq = self.call_seq;
        let tier = if e.emergency == Some(true) {
            TIER_EMERGENCY
        } else {
            self.tier_of(tg)
        };
        let Some(c) = self.carriers.get_mut(&k) else {
            return;
        };
        c.idle_since = None;
        if let Some(mut old) = c.calls[slot].take() {
            old.finish();
            self.playout
                .end(old.seq, self.samples as f64 / self.params.input_rate_hz);
        }
        self.playout.open(seq, tg, e.enc == Some(false), tier);
        c.calls[slot] = Some(CallAudio {
            tg,
            seq,
            enc: false,
            clear: e.enc == Some(false),
            wav,
            voiced: 0,
        });
        self.stats.calls_followed += 1;
    }

    fn open_wav(&self, tg: u32) -> Option<(BufWriter<File>, PathBuf, u64, u32)> {
        if self.params.record_dir.is_empty() {
            return None;
        }
        let dir = PathBuf::from(&self.params.record_dir);
        std::fs::create_dir_all(&dir).ok()?;
        let ms = crate::sweep::now_ms();
        let path = dir.join(format!("{ms}-tg{tg}.wav"));
        let mut f = File::create(&path).ok()?;
        let pos = crate::wav::write_pcm_s16_stub_header(&mut f, VOICE_RATE_HZ, 1).ok()?;
        Some((BufWriter::new(f), path, pos, 0))
    }

    /// A call ended: close its audio and note what was heard on the record.
    fn end_call(&mut self, e: &mut TrunkEvent) -> Option<(String, f64)> {
        let freq = e.freq_hz?;
        let now = self.now_s();
        let c = self.carriers.get_mut(&key(freq))?;
        let slot = usize::from(e.slot.unwrap_or(0).min(1));
        if c.calls[slot].as_ref().map(|a| a.tg) != e.tg {
            return None;
        }
        let mut a = c.calls[slot].take()?;
        match e.enc {
            Some(true) => {
                a.encrypted();
                self.enc_tgs.insert(a.tg);
            }
            Some(false) => a.clear = true,
            None => {}
        }
        if a.enc {
            self.playout.drop_talk(a.seq);
        } else if a.clear {
            self.playout.set_clear(a.seq);
        }
        self.playout.end(a.seq, now);
        c.last[slot] = Some((a.seq, now));
        let verdict = if a.enc {
            "encrypted"
        } else if a.clear {
            "clear"
        } else {
            "unverified"
        };
        e.text = format!("{} · voice {verdict}", e.text);
        self.last_verdict = Some(verdict);
        if c.calls.iter().all(Option::is_none) {
            c.idle_since = Some(now);
        }
        #[allow(clippy::cast_precision_loss)]
        let voiced = a.voiced as f64 / VOICE_RATE_HZ;
        a.finish().map(|p| (p, voiced))
    }

    fn handle(&mut self, mut e: TrunkEvent) {
        let mut extra = serde_json::Map::new();
        // The call's priority tier, for the calls pane and the AI.
        if let (Some(tg), "call" | "end", false) = (e.tg, e.event, e.kind == Some("private")) {
            match self.tier_of(tg) {
                _ if e.emergency == Some(true) => {
                    extra.insert("tier".into(), json!(TIER_EMERGENCY))
                }
                TIER_LOCKOUT => extra.insert("lockout".into(), json!(true)),
                t => extra.insert("tier".into(), json!(t)),
            };
        }
        if self.params.voice {
            match e.event {
                "call" => self.open_call(&e),
                "end" => {
                    self.last_verdict = None;
                    if let Some((path, voiced)) = self.end_call(&mut e) {
                        extra.insert("path".into(), json!(path));
                        extra.insert("voiced_s".into(), json!((voiced * 10.0).round() / 10.0));
                    }
                    if let Some(v) = self.last_verdict.take() {
                        extra.insert("voice".into(), json!(v));
                    }
                }
                _ => {}
            }
        }
        let mut v = serde_json::to_value(&e).unwrap_or(Value::Null);
        if let Some(obj) = v.as_object_mut() {
            obj.extend(extra);
        }
        tracing::info!(target: "decoder::p25", "{}", e.text);
        self.emit(&v);
    }

    /// Feed every carrier, collect its speech and helper records, close
    /// carriers idle too long.
    fn service_carriers(&mut self, src: &[Complex<f32>]) {
        let now = self.now_s();
        let mut records = Vec::new();
        let mut newly_enc = Vec::new();
        for c in self.carriers.values_mut() {
            c.disc.clear();
            c.ddc.push(src, &mut c.disc);
            let wrote = c.worker.tap.lock().map_or(0, |mut t| t.write(&c.disc));
            c.dropped += (c.disc.len() - wrote) as u64;
            self.stats.tap_dropped += (c.disc.len() - wrote) as u64;
            let slots = [Some(&c.worker.voice), c.worker.voice_r.as_ref()];
            for (i, q) in slots.iter().enumerate() {
                let Some(q) = q else { continue };
                let speech: Vec<f32> = q
                    .lock()
                    .map(|mut q| q.drain(..).collect())
                    .unwrap_or_default();
                if speech.is_empty() {
                    continue;
                }
                self.stats.voice_samples += speech.len() as u64;
                if let Some(a) = &mut c.calls[i] {
                    a.push(&speech);
                    if !a.enc {
                        self.playout.push(a.seq, &speech);
                    }
                } else if let Some((seq, _)) = c.last[i].filter(|(_, t)| now - t < LATE_S) {
                    self.playout.push(seq, &speech);
                }
            }
            let evs: Vec<String> = c
                .worker
                .events
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            for s in evs {
                if let Ok(mut v) = serde_json::from_str::<Value>(&s) {
                    // Sync / frame noise stays on the helper; calls, voice
                    // and helper status are worth a record.
                    if matches!(v["event"].as_str(), Some("sync" | "frame")) {
                        continue;
                    }
                    // The helper sees the voice channel's own encryption
                    // flag — authoritative for calls first heard on a
                    // grant update (which carries none).
                    if v["event"] == "call" {
                        let tg = v["tgt"].as_str().and_then(|t| t.parse::<u32>().ok());
                        let enc = v["enc"] == true;
                        let voice = v["text"]
                            .as_str()
                            .is_some_and(|t| t.to_ascii_uppercase().contains("VOICE"));
                        for a in c.calls.iter_mut().flatten() {
                            if Some(a.tg) != tg {
                                continue;
                            }
                            if enc && !a.enc {
                                a.encrypted();
                                self.playout.drop_talk(a.seq);
                                newly_enc.push(a.tg);
                                self.stats.dropped_enc += 1;
                            } else if !enc && voice {
                                a.clear = true;
                                self.playout.set_clear(a.seq);
                            }
                        }
                    }
                    v["carrier_hz"] = json!(c.freq_hz);
                    records.push(v);
                }
            }
        }
        self.enc_tgs.extend(newly_enc);
        for v in records {
            self.emit(&v);
        }
        self.carriers
            .retain(|_, c| c.idle_since.is_none_or(|t| now - t < CARRIER_IDLE_S));
    }
}

#[ferrite_blocks_macros::ferrite_block]
impl Block for P25Trunk {
    fn spec() -> BlockSpec {
        BlockSpec {
            type_name: "P25Trunk",
            placement: Placement::NativeOnly,
            inputs: &[PortSpec {
                name: "in",
                port_type: PortType::IqF32,
            }],
            outputs: &[
                PortSpec {
                    name: "events",
                    port_type: PortType::Events,
                },
                PortSpec {
                    name: "out",
                    port_type: PortType::RealF32,
                },
            ],
            params: &[
                ParamSpec {
                    key: "cc_hz",
                    label: "Control channel",
                    kind: ParamKind::Range {
                        min: 0.0,
                        max: 6_000_000_000.0,
                        step: 6_250.0,
                        default: 0.0,
                        unit: "Hz",
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "The system's control channel (absolute Hz). Must lie inside the radio window; the offset from the LO is taken from the stream.",
                },
                ParamSpec {
                    key: "max_carriers",
                    label: "Voice carriers",
                    kind: ParamKind::Range {
                        min: 0.0,
                        max: 16.0,
                        step: 1.0,
                        default: 4.0,
                        unit: "",
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Voice carriers followed at once (each a DDC + a dsd-fme helper; a Phase II carrier carries two calls).",
                },
                ParamSpec {
                    key: "voice",
                    label: "Follow voice",
                    kind: ParamKind::Toggle { default: true },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Off = control channel only (calls as metadata).",
                },
                ParamSpec {
                    key: "priority_1",
                    label: "Priority 1 (regex)",
                    kind: ParamKind::Text {
                        default: DEFAULT_PRIORITY_1,
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Talkgroups whose directory text (alpha tag | description | tag | agency, from the RadioReference export) matches this case-insensitive regex are tier 1: they interrupt tiers 2–3 at once. Only emergency calls beat them.",
                },
                ParamSpec {
                    key: "priority_2",
                    label: "Priority 2 (regex)",
                    kind: ParamKind::Text {
                        default: DEFAULT_PRIORITY_2,
                    },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Tier 2 regex (checked after priority_1 and lockout). Everything else — and talkgroups the directory doesn't know — is tier 3. Use \\b word boundaries: a bare `ems` matches \"systems\".",
                },
                ParamSpec {
                    key: "lockout",
                    label: "Lockout (regex)",
                    kind: ParamKind::Text { default: "" },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Matching talkgroups are recorded but never played (checked first). Empty = none. E.g. `\\b(training|trng|test)\\b`.",
                },
                ParamSpec {
                    key: "play_tier3",
                    label: "Play tier 3",
                    kind: ParamKind::Toggle { default: true },
                    reconfig_scope: ReconfigureScope::SelfBlock,
                    ai_notes: "Off = only emergency, tier 1 and tier 2 calls play (tier 3 is still recorded).",
                },
            ],
            ai_notes: "Trunk follower: P25 Phase 1 control channel (native) + voice on every clear grant inside the window (dsd-fme per carrier; Phase II slots routed to their calls). Emits `ui:trunk` records (system / iden / site / call / end — `end` carries `voiced_s` and the WAV `path`), dsd-fme call / voice records tagged `carrier_hz`, and 8 kHz speech on `out` — one talker at a time (held until 1.5 s quiet, the same talkgroup's reply first). Health: `afc_hz` / `afc_ppm` (radio frequency error learnt off the control channel), `tsbk_bad_cum` vs `tsbk_ok_cum` (control-channel quality).",
        }
    }

    fn init(&mut self, ctx: &mut InitCtx<'_>) -> Result<()> {
        if let Some(rate) = ctx.input_rate("in") {
            if rate > 0.0 && (rate - self.params.input_rate_hz).abs() > 1.0 {
                self.params.input_rate_hz = rate;
                self.cc = Ddc::with_detector(
                    rate,
                    self.params.cc_hz - self.lo_hz + self.afc_hz,
                    CC_DETECTOR,
                )?;
                self.dec = P25ControlDecoder::new(self.cc.out_rate_hz(), false);
            }
        }
        self.take_centre(ctx);
        Ok(())
    }

    fn update_rates(&mut self, ctx: &InitCtx<'_>) -> Result<()> {
        if let Some(rate) = ctx.input_rate("in") {
            if rate > 0.0 && (rate - self.params.input_rate_hz).abs() > 1.0 {
                self.params.input_rate_hz = rate;
                self.cc = Ddc::with_detector(
                    rate,
                    self.params.cc_hz - self.lo_hz + self.afc_hz,
                    CC_DETECTOR,
                )?;
                self.dec = P25ControlDecoder::new(self.cc.out_rate_hz(), false);
                self.carriers.clear();
                self.playout.end_all();
            }
        }
        self.take_centre(ctx);
        Ok(())
    }

    fn apply_live_params(&mut self, params: &Value) -> Result<bool> {
        let Some(obj) = params.as_object() else {
            return Ok(false);
        };
        for (k, v) in obj {
            match (k.as_str(), v) {
                ("cc_hz", v) if v.is_number() => {
                    self.params.cc_hz = v.as_f64().unwrap_or(0.0);
                    self.cc_ok_at = self.now_s();
                    self.retune();
                }
                ("lo_hz", v) if v.is_number() => {
                    self.lo_hz = v.as_f64().unwrap_or(0.0);
                    self.retune();
                }
                ("max_carriers", v) if v.is_number() => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    {
                        self.params.max_carriers = v.as_f64().unwrap_or(4.0) as usize;
                    }
                }
                ("voice", Value::Bool(b)) => {
                    self.params.voice = *b;
                    if !b {
                        self.carriers.clear();
                        self.playout.end_all();
                    }
                }
                ("record_dir", Value::String(s)) => self.params.record_dir.clone_from(s),
                ("priority_1" | "priority_2" | "lockout", Value::String(v)) => {
                    let mut p = self.params.clone();
                    match k.as_str() {
                        "priority_1" => p.priority_1.clone_from(v),
                        "priority_2" => p.priority_2.clone_from(v),
                        _ => p.lockout.clone_from(v),
                    }
                    // A bad regex is refused; the old rules stay.
                    self.rules = Rules::compile(&p.priority_1, &p.priority_2, &p.lockout)?;
                    self.params = p;
                    self.rules_changed();
                }
                ("play_tier3", Value::Bool(b)) => {
                    self.params.play_tier3 = *b;
                    self.playout.play_rest = *b;
                }
                ("tg_text", Value::Object(m)) => {
                    let m: BTreeMap<String, String> = m
                        .iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                        .collect();
                    self.tg_text = parse_tg_text(&m);
                    self.rules_changed();
                }
                ("cc_hunt_hz", Value::Array(a)) => {
                    self.params.cc_hunt_hz = a.iter().filter_map(Value::as_f64).collect();
                    self.cc_ok_at = self.now_s();
                }
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    fn output_rate_hz(&self, port: usize) -> Option<f64> {
        (port == 1).then_some(VOICE_RATE_HZ)
    }

    fn output_capacity_hints(&self) -> [usize; crate::block::MAX_PORTS] {
        let mut h = [0; crate::block::MAX_PORTS];
        h[0] = 8_192;
        h[1] = 8_192;
        h
    }

    fn process(&mut self, io: &mut BlockIo<'_>) -> Result<Work> {
        let consumed = match io
            .inputs
            .iter()
            .find(|p| p.name == "in")
            .and_then(InputPort::as_iq_f32)
        {
            Some(src) => {
                self.disc.clear();
                self.cc.push(src, &mut self.disc);
                self.track_afc();
                let evs = self.dec.push(&self.disc);
                for e in evs {
                    self.handle(e);
                }
                self.hunt_cc();
                if !self.carriers.is_empty() {
                    self.service_carriers(src);
                }
                self.samples += src.len() as u64;
                src.len()
            }
            None => 0,
        };
        let mut w = Work::new();
        w.consumed[0] = consumed;
        // `out`: owed 8 kHz for the input consumed; the mix of every
        // call's speech, silence when there is none.
        #[allow(clippy::cast_precision_loss)]
        {
            self.owed = (self.owed + consumed as f64 * VOICE_RATE_HZ / self.params.input_rate_hz)
                .min(MAX_OWED);
        }
        for (j, port) in io.outputs.iter_mut().enumerate() {
            if port.name != "out" {
                continue;
            }
            let room = OutputPort::len(port);
            let Some(dst) = port.as_real_f32_mut() else {
                continue;
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = (self.owed.floor() as usize).min(room);
            #[allow(clippy::cast_precision_loss)]
            {
                self.owed -= n as f64;
            }
            self.playout.gc(self.now_s());
            self.playout.play(&mut dst[..n]);
            w.produced[j] = n;
        }
        drain_events_port(io, &mut self.events_out, &mut w);
        Ok(w)
    }

    fn health(&self) -> Option<Value> {
        let f = self.dec.frames.stats;
        let s = self.stats;
        let age = self.last_valid_cc.map(|t| (self.now_s() - t).max(0.0));
        let control = match age {
            Some(t) if t < CC_HUNT_S => "locked",
            Some(_) => "lost",
            None if !self.params.cc_hunt_hz.is_empty() => "hunting",
            None => "acquiring",
        };
        let calls: usize = self
            .carriers
            .values()
            .map(|c| c.calls.iter().flatten().count())
            .sum();
        Some(json!({
            "lo_hz": self.lo_hz,
            "cc_hz": self.params.cc_hz,
            "control": control,
            "last_valid_age_s": age,
            "voice_enabled": self.params.voice,
            "cc_offset_hz": self.params.cc_hz - self.lo_hz,
            "afc_hz": (self.afc_hz * 10.0).round() / 10.0,
            "afc_ppm": if self.params.cc_hz > 0.0 { (self.afc_hz / self.params.cc_hz * 1e8).round() / 100.0 } else { 0.0 },
            "syncs_cum": f.syncs,
            "tsbk_ok_cum": f.tsbk_ok,
            "tsbk_bad_cum": f.tsbk_bad,
            "cc_hunt_hz": self.params.cc_hunt_hz,
            "cc_hunts_cum": s.cc_hunts,
            "named_talkgroups": self.tg_text.len(),
            "talkgroups_by_tier": {
                "1": self.tiers.values().filter(|&&t| t == 1).count(),
                "2": self.tiers.values().filter(|&&t| t == 2).count(),
                "3": self.tiers.values().filter(|&&t| t == TIER_REST).count(),
                "lockout": self.tiers.values().filter(|&&t| t == TIER_LOCKOUT).count(),
            },
            "calls_cum": self.dec.tracker.stats.calls,
            "carriers": self.carriers.len(),
            "voice_calls": calls,
            "carriers_opened_cum": s.carriers_opened,
            "calls_followed_cum": s.calls_followed,
            "skipped_enc_cum": s.skipped_enc,
            "dropped_enc_cum": s.dropped_enc,
            "enc_talkgroups": self.enc_tgs.iter().collect::<Vec<_>>(),
            "skipped_window_cum": s.skipped_window,
            "skipped_busy_cum": s.skipped_busy,
            "voice_samples_cum": s.voice_samples,
            "tap_dropped_cum": s.tap_dropped,
            "carrier_hz": self.carriers.values().map(|c| c.freq_hz).collect::<Vec<_>>(),
            "carrier_frames": self.carriers.values().map(|c| {
                let p = c.worker.parse.lock().map(|p| json!({"freq_hz": c.freq_hz, "frames": p.frames, "syncs": p.sync_lines})).unwrap_or(Value::Null);
                p
            }).collect::<Vec<_>>(),
            "helpers_alive": self.carriers.values().filter(|c| c.worker.alive.load(std::sync::atomic::Ordering::Relaxed)).count(),
        }))
    }
}

impl BlockFactory for P25Trunk {
    fn construct(params: &Value) -> Result<Box<dyn Block>> {
        let p: P25TrunkParams = crate::block::deserialize_params(params)?;
        Ok(Box::new(P25Trunk::new(p)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddc_rejects_the_adjacent_channel() {
        // A tone 12.5 kHz from the channel centre (the next carrier) is
        // filtered out: the output power is far below an on-channel tone.
        let fs = 9_600_000.0;
        let power = |off: f64| {
            let mut d = Ddc::new(fs, 0.0).unwrap();
            let src: Vec<Complex<f32>> = (0..480_000)
                .map(|i| {
                    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                    let ph = (std::f64::consts::TAU * off * i as f64 / fs) as f32;
                    Complex::new(ph.cos(), ph.sin())
                })
                .collect();
            let mut out = Vec::new();
            d.push(&src, &mut out);
            // Measure before the discriminator: re-run the filter path.
            let mut d2 = Ddc::new(fs, 0.0).unwrap();
            let mut p = 0.0_f64;
            let mut k = 0;
            for chunk in src.chunks(d2.factor) {
                if chunk.len() < d2.factor {
                    break;
                }
                let c: Vec<(f32, f32)> = chunk
                    .iter()
                    .map(|x| d2.nco.mix_down_one(x.re, x.im))
                    .collect();
                let (yr, yi) = d2.decim.execute(&c);
                let y = d2.channel(Complex::new(yr, yi));
                k += 1;
                if k > 500 {
                    p += f64::from(y.norm_sqr());
                }
            }
            p
        };
        let on = power(1_000.0);
        let adj = power(12_500.0);
        assert!(
            10.0 * (on / adj).log10() > 40.0,
            "rejection {}",
            10.0 * (on / adj).log10()
        );
    }

    #[test]
    fn ddc_pulls_a_tone_to_its_offset_and_discriminates() {
        // A carrier 1 kHz above a 100 kHz shift: after the DDC it sits at
        // +1 kHz → discriminator ≈ 1000 / 5000 = 0.2.
        let fs = 9_600_000.0;
        let mut d = Ddc::new(fs, 100_000.0).unwrap();
        assert!((d.out_rate_hz() - 48_000.0).abs() < 1e-6);
        let n = 960_000;
        let src: Vec<Complex<f32>> = (0..n)
            .map(|i| {
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let ph = (std::f64::consts::TAU * 101_000.0 * i as f64 / fs) as f32;
                Complex::new(ph.cos(), ph.sin())
            })
            .collect();
        let mut out = Vec::new();
        d.push(&src, &mut out);
        assert_eq!(out.len(), 4_800);
        let tail = &out[1_000..];
        #[allow(clippy::cast_precision_loss)]
        let mean = tail.iter().sum::<f32>() / tail.len() as f32;
        assert!((mean - 0.2).abs() < 0.01, "mean {mean}");
    }

    /// Unit phasor at `ph` radians.
    fn phasor(ph: f64) -> Complex<f32> {
        #[allow(clippy::cast_possible_truncation)]
        Complex::new(ph.cos() as f32, ph.sin() as f32)
    }

    #[test]
    fn dqpsk_detector_reads_symbol_phase_steps_as_four_clean_levels() {
        // H-DQPSK at 6000 sym/s, RRC-shaped at 48 kHz, held up to 9.6 MS/s:
        // sampled at the best phase, the detector's output sits on the
        // four levels ±π/4 → ±0.15 and ±3π/4 → ±0.45 (×5 kHz full scale).
        use std::f64::consts::FRAC_PI_4;
        let fs = 9_600_000.0;
        let steps = [FRAC_PI_4, 3.0 * FRAC_PI_4, -FRAC_PI_4, -3.0 * FRAC_PI_4];
        let mut seed = 0x2545_f491_u32;
        let mut ph = 0.0;
        let mut syms = Vec::new();
        for _ in 0..1_500 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            ph += steps[(seed % 4) as usize];
            syms.push(ph);
        }
        let h = rrc_taps(8, RRC_ALPHA, RRC_SPAN);
        let up: Vec<Complex<f32>> = syms
            .iter()
            .flat_map(|&p| {
                std::iter::once(phasor(p)).chain(std::iter::repeat_n(Complex::default(), 7))
            })
            .collect();
        let shaped: Vec<Complex<f32>> = (0..up.len())
            .map(|n| {
                h.iter()
                    .enumerate()
                    .filter(|(k, _)| *k <= n)
                    .map(|(k, &t)| up[n - k] * t * 8.0)
                    .sum()
            })
            .collect();
        let src: Vec<Complex<f32>> = shaped
            .iter()
            .flat_map(|&v| std::iter::repeat_n(v, 200))
            .collect();
        let mut d = Ddc::with_detector(
            fs,
            0.0,
            Detector::Differential {
                symbol_rate_hz: P2_SYMBOL_RATE,
            },
        )
        .unwrap();
        let mut out = Vec::new();
        d.push(&src, &mut out);
        // Best sampling phase: the one whose samples sit nearest a level.
        let levels = [0.15_f32, 0.45, -0.15, -0.45];
        let err = |v: f32| {
            levels
                .iter()
                .map(|l| (v - l).abs())
                .fold(f32::MAX, f32::min)
        };
        let worst = (0..8)
            .map(|phase| {
                out[400 + phase..out.len() - 400]
                    .iter()
                    .step_by(8)
                    .map(|&v| err(v))
                    .fold(0.0_f32, f32::max)
            })
            .fold(f32::MAX, f32::min);
        assert!(worst < 0.05, "worst distance from a level {worst}");
    }

    #[test]
    fn afc_learns_the_radio_error_off_the_control_channel() {
        // The control channel arrives 600 Hz high (a crystal error): the
        // AFC converges on it and voice carriers inherit it, scaled.
        let fs = 480_000.0;
        let lo = 772_000_000.0;
        let cc = 772_100_000.0;
        let mut t = P25Trunk::new(P25TrunkParams {
            input_rate_hz: fs,
            cc_hz: cc,
            ..P25TrunkParams::default()
        })
        .unwrap();
        t.lo_hz = lo;
        t.retune();
        let f = cc - lo + 600.0;
        let n = (fs * 12.0) as usize;
        let src: Vec<Complex<f32>> = (0..n)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                phasor(std::f64::consts::TAU * f * i as f64 / fs)
            })
            .collect();
        for chunk in src.chunks(4_800) {
            t.disc.clear();
            t.cc.push(chunk, &mut t.disc);
            t.track_afc();
        }
        assert!((t.afc_hz - 600.0).abs() < 10.0, "afc {}", t.afc_hz);
        assert!((t.error_at(770_000_000.0) - 600.0 * 770.0 / 772.1).abs() < 10.0);
    }

    #[test]
    fn out_moves_to_the_best_tier_then_the_held_talkgroups_reply() {
        let waiting = [(3, 2451, 3), (5, 4777, 3), (7, 2801, 3)];
        assert_eq!(pick_talker(None, waiting.into_iter()), Some((3, 2451, 3)));
        assert_eq!(
            pick_talker(Some((2, 4777, 3)), waiting.into_iter()),
            Some((5, 4777, 3))
        );
        assert_eq!(
            pick_talker(Some((2, 1, 3)), waiting.into_iter()),
            Some((3, 2451, 3))
        );
        assert_eq!(pick_talker(Some((2, 1, 3)), std::iter::empty()), None);
        // A better tier beats the held talkgroup's reply.
        let mixed = [(5, 4777, 3), (9, 2801, 1)];
        assert_eq!(
            pick_talker(Some((2, 4777, 3)), mixed.into_iter()),
            Some((9, 2801, 1))
        );
    }

    /// `n` samples of `out`, as (non-silent count, first non-silent value).
    fn take(p: &mut Playout, n: usize) -> Vec<f32> {
        let mut v = vec![0.0; n];
        p.play(&mut v);
        v
    }

    #[test]
    fn playout_waits_for_its_jitter_buffer_then_plays_through() {
        let mut p = Playout::default();
        p.open(1, 2451, true, TIER_REST);
        p.push(1, &[0.5; 1_000]);
        assert!(
            take(&mut p, 500).iter().all(|&v| v == 0.0),
            "under the prebuffer: silent"
        );
        p.push(1, &[0.5; PREBUFFER]);
        let out = take(&mut p, 3_000);
        assert!(out.iter().filter(|&&v| v != 0.0).count() >= 3_000 - 1);
    }

    #[test]
    fn playout_holds_a_talker_and_hands_over_to_its_reply_first() {
        let mut p = Playout::default();
        p.open(1, 100, true, TIER_REST);
        p.push(1, &[0.1; PREBUFFER]);
        p.open(2, 200, true, TIER_REST);
        p.push(2, &[0.2; PREBUFFER]);
        let out = take(&mut p, PREBUFFER);
        assert!(
            out.iter().all(|&v| (v - 0.1).abs() < 1e-6),
            "oldest first, alone"
        );
        // Talk 1 ends; talkgroup 100's reply (talk 3) beats the waiting 200.
        p.end(1, 0.0);
        p.open(3, 100, true, TIER_REST);
        p.push(3, &[0.3; PREBUFFER]);
        let out = take(&mut p, 100);
        assert!(
            out.iter().skip(1).all(|&v| (v - 0.3).abs() < 1e-6),
            "{:?}",
            &out[..4]
        );
        // Once 100 has been quiet for the hold, 200 gets its turn.
        p.end(3, 0.0);
        let out = take(&mut p, PREBUFFER + HOLD_SAMPLES + 10);
        assert!(out.iter().any(|&v| (v - 0.2).abs() < 1e-6));
        assert!(
            out[PREBUFFER - 100..PREBUFFER - 100 + HOLD_SAMPLES - 1]
                .iter()
                .all(|&v| v == 0.0),
            "held quiet first"
        );
    }

    #[test]
    fn playout_plays_a_late_confirmed_call_from_its_start_and_drops_ciphertext() {
        let mut p = Playout::default();
        p.open(1, 100, false, TIER_REST);
        p.push(1, &[0.4; PREBUFFER]);
        assert!(
            take(&mut p, 100).iter().all(|&v| v == 0.0),
            "unverified: silent"
        );
        p.set_clear(1);
        assert_eq!(take(&mut p, 2)[1], 0.4);
        p.open(2, 200, false, TIER_REST);
        p.push(2, &[0.9; PREBUFFER]);
        p.drop_talk(2);
        p.end(1, 0.0);
        let out = take(&mut p, PREBUFFER + HOLD_SAMPLES + 100);
        assert!(out.iter().all(|&v| v != 0.9));
    }

    #[test]
    fn playout_keeps_an_ended_talk_for_the_helpers_late_speech() {
        let mut p = Playout::default();
        p.open(1, 100, true, TIER_REST);
        p.end(1, 10.0);
        p.gc(10.5);
        p.push(1, &[0.6; 800]);
        assert_eq!(
            take(&mut p, 2)[1],
            0.6,
            "ended → plays without the prebuffer"
        );
        p.gc(12.0);
        take(&mut p, 1_000);
        p.gc(12.0);
        assert!(p.talks.is_empty());
    }

    #[test]
    fn control_health_tracks_valid_blocks_independently_of_voice() {
        let mut t = P25Trunk::new(P25TrunkParams {
            voice: false,
            ..P25TrunkParams::default()
        })
        .unwrap();
        assert_eq!(t.health().unwrap()["control"], "acquiring");
        t.dec.frames.stats.tsbk_ok += 1;
        t.hunt_cc();
        assert_eq!(t.health().unwrap()["control"], "locked");
        assert_eq!(t.health().unwrap()["voice_enabled"], false);
        t.samples += (4.0 * t.params.input_rate_hz) as u64;
        assert_eq!(t.health().unwrap()["control"], "lost");
        t.retune();
        assert!(t.health().unwrap()["last_valid_age_s"].is_null());
    }

    #[test]
    fn a_silent_control_channel_hunts_through_the_sites_candidates() {
        let fs = 480_000.0;
        let mut t = P25Trunk::new(P25TrunkParams {
            input_rate_hz: fs,
            cc_hz: 772_080_000.0,
            cc_hunt_hz: vec![771_780_000.0, 772_080_000.0, 772_150_000.0],
            ..P25TrunkParams::default()
        })
        .unwrap();
        t.lo_hz = 772_000_000.0;
        t.retune();
        let quiet = vec![Complex::<f32>::default(); 48_000];
        let step = |t: &mut P25Trunk, secs: f64| {
            for _ in 0..(secs * 10.0) as usize {
                t.disc.clear();
                t.cc.push(&quiet, &mut t.disc);
                t.dec.push(&t.disc);
                t.samples += quiet.len() as u64;
                t.hunt_cc();
            }
        };
        step(&mut t, 2.0);
        assert_eq!(t.params.cc_hz, 772_080_000.0, "not yet");
        step(&mut t, 1.5);
        assert_eq!(t.params.cc_hz, 772_150_000.0, "next candidate");
        step(&mut t, 3.5);
        assert_eq!(t.params.cc_hz, 771_780_000.0, "wraps around");
        assert_eq!(t.stats.cc_hunts, 2);
    }

    fn text(alpha: &str, desc: &str, tag: &str, group: &str) -> String {
        format!("{alpha} | {desc} | {tag} | {group}")
    }

    #[test]
    fn the_default_rules_put_dispatch_first_and_public_safety_second() {
        let r = Rules::compile(
            DEFAULT_PRIORITY_1,
            DEFAULT_PRIORITY_2,
            r"\b(training|trng)\b",
        )
        .unwrap();
        let t = |a, d, g, c| r.tier(&text(a, d, g, c));
        assert_eq!(
            t(
                "SJFD Dispatch",
                "Fire Dispatch",
                "Fire Dispatch",
                "San Jose Fire"
            ),
            1
        );
        assert_eq!(
            t(
                "EMS DISP",
                "EMS Dispatch",
                "EMS Dispatch",
                "Santa Clara County EMS"
            ),
            1
        );
        assert_eq!(
            t(
                "MTV FD CMD51",
                "Fire Command 51",
                "Fire-Tac",
                "Mountain View"
            ),
            2
        );
        assert_eq!(t("BPD Main", "Police Main", "Law Tac", "Police"), 2);
        assert_eq!(
            t(
                "HOSPITAL GSH",
                "Good Samaritan Hospital",
                "Hospital",
                "Hospitals"
            ),
            2
        );
        assert_eq!(
            t("SCVTA Bus 1", "Bus Voice 1", "Transportation", "VTA"),
            TIER_REST
        );
        // Word boundaries: "systems" is not EMS.
        assert_eq!(
            t("COC TECH", "Radio systems", "Public Works", "County"),
            TIER_REST
        );
        // Lockout is checked first.
        assert_eq!(
            t(
                "SJFD Training 1",
                "Fire Training 1",
                "Fire-Talk",
                "San Jose Fire"
            ),
            TIER_LOCKOUT
        );
        assert!(Rules::compile("(", "", "").is_err());
    }

    #[test]
    fn a_better_tier_interrupts_and_the_interrupted_call_is_dropped() {
        let mut p = Playout::default();
        p.open(1, 4777, true, TIER_REST);
        p.push(1, &[0.3; PREBUFFER * 2]);
        assert!(take(&mut p, 100)
            .iter()
            .skip(1)
            .all(|&v| (v - 0.3).abs() < 1e-6));
        p.open(2, 2451, true, 1);
        p.push(2, &[0.1; PREBUFFER]);
        let out = take(&mut p, 10);
        assert!(
            out.iter().all(|&v| (v - 0.1).abs() < 1e-6),
            "tier 1 at once: {out:?}"
        );
        assert!(
            !p.talks.contains_key(&1),
            "the interrupted call is dropped from playback"
        );
        // An emergency beats tier 1.
        p.open(3, 1558, true, TIER_EMERGENCY);
        p.push(3, &[0.9; PREBUFFER]);
        assert_eq!(take(&mut p, 2)[0], 0.9);
    }

    #[test]
    fn lockout_never_plays_and_tier_three_can_be_muted() {
        let mut p = Playout::default();
        p.open(1, 100, true, TIER_LOCKOUT);
        p.push(1, &[0.5; PREBUFFER]);
        p.end(1, 0.0);
        assert!(take(&mut p, PREBUFFER + 10).iter().all(|&v| v == 0.0));
        p.play_rest = false;
        p.open(2, 200, true, TIER_REST);
        p.push(2, &[0.5; PREBUFFER]);
        assert!(
            take(&mut p, PREBUFFER + 10).iter().all(|&v| v == 0.0),
            "tier 3 muted"
        );
        p.play_rest = true;
        assert!(
            take(&mut p, 10).iter().skip(1).all(|&v| v == 0.5),
            "unmuted: it plays"
        );
    }

    #[test]
    fn rules_and_names_apply_live_and_a_bad_regex_is_refused() {
        let mut t = P25Trunk::new(P25TrunkParams::default()).unwrap();
        t.apply_live_params(&json!({"tg_text": {
            "2451": text("SJFD Dispatch", "Fire Dispatch", "Fire Dispatch", "San Jose Fire"),
            "4777": text("SCVTA LR 1", "Light Rail 1", "Transportation", "VTA"),
        }}))
        .unwrap();
        assert_eq!(
            (t.tier_of(2451), t.tier_of(4777), t.tier_of(9999)),
            (1, TIER_REST, TIER_REST)
        );
        t.apply_live_params(&json!({"priority_2": "light rail"}))
            .unwrap();
        assert_eq!(t.tier_of(4777), 2);
        assert!(t
            .apply_live_params(&json!({"priority_1": "(unclosed"}))
            .is_err());
        assert_eq!(t.tier_of(2451), 1, "the old rules stay");
        t.apply_live_params(&json!({"lockout": "dispatch"}))
            .unwrap();
        assert_eq!(t.tier_of(2451), TIER_LOCKOUT);
    }

    #[test]
    fn names_given_at_construction_are_tiered_too() {
        // Entering the mode stages `tg_text` into the preset before the
        // pipeline starts: the block is built with it.
        let mut t = P25Trunk::new(P25TrunkParams {
            tg_text: [(
                "2451".to_string(),
                text(
                    "SJFD Dispatch",
                    "Fire Dispatch",
                    "Fire Dispatch",
                    "San Jose Fire",
                ),
            )]
            .into(),
            ..P25TrunkParams::default()
        })
        .unwrap();
        assert_eq!(t.tier_of(2451), 1);
    }
}
