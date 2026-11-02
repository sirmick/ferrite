//! Streaming P25 Phase 1 frame decoder over FM-discriminator samples:
//! frame sync → NID → (for TSDUs) up to three CRC-checked TSBKs.
//!
//! The front end is the DMR decoder's (same 4800 Bd 4-level FSK): a short
//! moving average, a sliding correlation of the 24-symbol frame sync at
//! the symbol stride, and the sync's outer levels as the slicer reference
//! (cancels mistuning DC). Each sync is decoded on its own once enough of
//! the frame has arrived, so a control channel's back-to-back TSDUs need
//! no frame-to-frame lock.

use super::fec::{crc16_ccitt_inv, deinterleave, field, trellis_decode};

pub const SYMBOL_RATE_HZ: f64 = 4_800.0;
/// Frame sync, 24 symbols (all ±3).
const FS: u64 = 0x5575_F5FF_77FF;
/// Normalised correlation needed to call a sync.
const SYNC_THRESHOLD: f32 = 0.80;
/// Frame symbols needed for a TSDU with three TSBKs: 56 FS+NID data
/// dibits + 3 × 98, plus one status symbol per 35 data dibits.
const TSDU_SYMBOLS: usize = 364;
/// Data unit IDs.
pub const DUID_TSDU: u8 = 0x7;
const HIST: usize = 8_192;

/// One frame's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nid {
    pub nac: u16,
    pub duid: u8,
}

/// What the decoder hands up.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEvent {
    /// A frame sync and its NID (every frame type).
    Frame { t: u64, nid: Nid },
    /// One CRC-valid TSBK (96 bits) from a TSDU.
    Tsbk { t: u64, nac: u16, bits: [u8; 96] },
}

#[derive(Debug, Default, Clone, Copy)]
pub struct P25Stats {
    pub syncs: u64,
    pub tsdus: u64,
    pub tsbk_ok: u64,
    pub tsbk_bad: u64,
}

#[derive(Debug, Clone, Copy)]
struct SyncHit {
    t: u64,
    energy: f32,
    hi: f32,
    lo: f32,
}

/// Streaming P25 Phase 1 decoder. Pure, no I/O.
pub struct P25Decoder {
    sps: usize,
    /// Exact samples per symbol — a channelizer's integer decimation can
    /// leave the rate a little off 48 kHz, and over a 364-symbol TSDU an
    /// integer stride would walk off the symbol centres.
    sps_f: f64,
    invert: bool,
    ma: Vec<f32>,
    ma_sum: f32,
    ma_i: usize,
    hist: Vec<f32>,
    t: u64,
    signs: [f32; 24],
    cand: Option<SyncHit>,
    pending: Vec<SyncHit>,
    events: Vec<FrameEvent>,
    pub stats: P25Stats,
}

fn sync_signs(word: u64) -> [f32; 24] {
    let mut s = [0.0; 24];
    for (k, v) in s.iter_mut().enumerate() {
        *v = if (word >> (46 - 2 * k)) & 0b11 == 0b01 {
            1.0
        } else {
            -1.0
        };
    }
    s
}

impl P25Decoder {
    #[must_use]
    pub fn new(sample_rate_hz: f64, invert: bool) -> Self {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let sps = ((sample_rate_hz / SYMBOL_RATE_HZ).round() as usize).max(2);
        Self {
            sps,
            sps_f: (sample_rate_hz / SYMBOL_RATE_HZ).max(2.0),
            invert,
            ma: vec![0.0; (sps / 2).max(1)],
            ma_sum: 0.0,
            ma_i: 0,
            hist: vec![0.0; HIST],
            t: 0,
            signs: sync_signs(FS),
            cand: None,
            pending: Vec::new(),
            events: Vec::new(),
            stats: P25Stats::default(),
        }
    }

    /// Samples consumed so far (the decoder's clock).
    #[must_use]
    pub fn samples(&self) -> u64 {
        self.t
    }

    /// Events produced since the last call.
    pub fn drain_events(&mut self) -> Vec<FrameEvent> {
        std::mem::take(&mut self.events)
    }

    #[inline]
    fn h(&self, t: u64) -> f32 {
        #[allow(clippy::cast_possible_truncation)]
        self.hist[(t as usize) & (HIST - 1)]
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &x in samples {
            let x = if self.invert { -x } else { x };
            self.ma_sum += x - self.ma[self.ma_i];
            self.ma[self.ma_i] = x;
            self.ma_i = (self.ma_i + 1) % self.ma.len();
            #[allow(clippy::cast_precision_loss)]
            let y = self.ma_sum / self.ma.len() as f32;
            #[allow(clippy::cast_possible_truncation)]
            {
                self.hist[(self.t as usize) & (HIST - 1)] = y;
            }
            self.search_sync();
            self.decode_ready();
            self.t += 1;
        }
    }

    fn search_sync(&mut self) {
        let span = (23 * self.sps) as u64;
        if self.t < span {
            return;
        }
        let mut v = [0.0_f32; 24];
        for (k, vk) in v.iter_mut().enumerate() {
            *vk = self.h(self.t - ((23 - k) * self.sps) as u64);
        }
        let mean = v.iter().sum::<f32>() / 24.0;
        let mag: f32 = v.iter().map(|x| (x - mean).abs()).sum();
        if mag > 1e-6 {
            let raw: f32 = self
                .signs
                .iter()
                .zip(v.iter())
                .map(|(s, x)| s * (x - mean))
                .sum();
            if raw / mag >= SYNC_THRESHOLD {
                let (mut hs, mut hn, mut ls, mut ln) = (0.0, 0_u8, 0.0, 0_u8);
                for (s, x) in self.signs.iter().zip(v.iter()) {
                    if *s > 0.0 {
                        hs += x;
                        hn += 1;
                    } else {
                        ls += x;
                        ln += 1;
                    }
                }
                let hit = SyncHit {
                    t: self.t,
                    energy: raw,
                    hi: hs / f32::from(hn),
                    lo: ls / f32::from(ln),
                };
                // Raw energy peaks at the symbol centre; the normalised
                // score saturates over several phases (the DMR lesson).
                if self.cand.is_none_or(|c| hit.energy > c.energy) {
                    self.cand = Some(hit);
                }
            }
        }
        if let Some(c) = self.cand {
            if self.t >= c.t + self.sps as u64 {
                self.cand = None;
                self.stats.syncs += 1;
                self.pending.push(c);
            }
        }
    }

    fn decode_ready(&mut self) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let need = ((TSDU_SYMBOLS - 23) as f64 * self.sps_f).ceil() as u64 + 1;
        while let Some(&s) = self.pending.first() {
            if self.t < s.t + need {
                break;
            }
            self.pending.remove(0);
            self.decode_frame(s);
        }
    }

    /// Data dibits of the frame whose sync ends at `s.t`, status
    /// symbols dropped, up to `n` of them.
    fn data_dibits(&self, s: &SyncHit, n: usize) -> Vec<u8> {
        let c = (s.hi + s.lo) / 2.0;
        let half = ((s.hi - s.lo) / 2.0).max(1e-6);
        let mut out = Vec::with_capacity(n);
        let mut k = 0usize;
        while out.len() < n {
            if k % 36 != 35 {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    clippy::cast_precision_loss
                )]
                let p = (s.t as f64 + (k as f64 - 23.0) * self.sps_f).round() as u64;
                let u = (self.h(p) - c) / half;
                out.push(if u > 2.0 / 3.0 {
                    0b01
                } else if u > 0.0 {
                    0b00
                } else if u > -2.0 / 3.0 {
                    0b10
                } else {
                    0b11
                });
            }
            k += 1;
        }
        out
    }

    fn decode_frame(&mut self, s: SyncHit) {
        let d = self.data_dibits(&s, 56 + 3 * 98);
        let mut nid_bits = [0_u8; 16];
        for (i, &dib) in d[24..32].iter().enumerate() {
            nid_bits[2 * i] = dib >> 1;
            nid_bits[2 * i + 1] = dib & 1;
        }
        #[allow(clippy::cast_possible_truncation)]
        let nid = Nid {
            nac: field(&nid_bits, 0, 12) as u16,
            duid: field(&nid_bits, 12, 4) as u8,
        };
        self.events.push(FrameEvent::Frame { t: s.t, nid });
        if nid.duid != DUID_TSDU {
            return;
        }
        self.stats.tsdus += 1;
        for k in 0..3 {
            let mut blk = [0_u8; 98];
            blk.copy_from_slice(&d[56 + 98 * k..56 + 98 * (k + 1)]);
            let (dibits, _) = trellis_decode(&deinterleave(&blk));
            let mut bits = [0_u8; 96];
            for (i, &dib) in dibits.iter().enumerate() {
                bits[2 * i] = dib >> 1;
                bits[2 * i + 1] = dib & 1;
            }
            #[allow(clippy::cast_possible_truncation)]
            if crc16_ccitt_inv(&bits[..80]) != field(&bits, 80, 16) as u16 {
                self.stats.tsbk_bad += 1;
                break;
            }
            self.stats.tsbk_ok += 1;
            self.events.push(FrameEvent::Tsbk {
                t: s.t,
                nac: nid.nac,
                bits,
            });
            if bits[0] == 1 {
                break;
            }
        }
    }
}
