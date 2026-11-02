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
//!   (8 kHz mono) when `record_dir` is set, and mixed onto `out`. Its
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
/// Speech kept for the `out` mix per call (2 s).
const MIX_CAP: usize = 16_000;
/// Cap on owed `out` samples (1 s).
const MAX_OWED: f64 = 8_000.0;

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
}

impl Ddc {
    pub fn new(input_rate_hz: f64, shift_hz: f64) -> Result<Self> {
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
        let n = self.chan_taps.len();
        self.line[self.pos] = x;
        self.line[self.pos + n] = x;
        self.pos = (self.pos + 1) % n;
        // line[pos .. pos+n] is oldest → newest.
        let win = &self.line[self.pos..self.pos + n];
        let mut acc = Complex::new(0.0, 0.0);
        for (h, v) in self.chan_taps.iter().rev().zip(win) {
            acc += v * *h;
        }
        acc
    }

    /// Wideband samples in, discriminator samples (full scale = 5 kHz
    /// deviation) appended to `out`.
    pub fn push(&mut self, src: &[Complex<f32>], out: &mut Vec<f32>) {
        #[allow(clippy::cast_possible_truncation)]
        let k = (self.out_rate / (std::f64::consts::TAU * FULL_SCALE_DEV_HZ)) as f32;
        for x in src {
            self.chunk[self.n] = self.nco.mix_down_one(x.re, x.im);
            self.n += 1;
            if self.n == self.factor {
                self.n = 0;
                let (yr, yi) = self.decim.execute(&self.chunk);
                let y = self.channel(Complex::new(yr, yi));
                let d = y * self.prev.conj();
                self.prev = y;
                out.push((d.im.atan2(d.re) * k).clamp(-1.0, 1.0));
            }
        }
    }
}

/// A call's speech: the `out` mix queue and the optional WAV.
struct CallAudio {
    tg: u32,
    /// Ciphertext: the helper (or a later grant) said so. Its "speech" is
    /// vocoded noise — never played, never kept.
    enc: bool,
    /// Positively clear (explicit grant / voice-channel MAC). Until then
    /// speech is only recorded, not played; unverified recordings are
    /// discarded at the end.
    clear: bool,
    mix: VecDeque<f32>,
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
        for &s in samples.iter().filter(|_| self.clear) {
            if self.mix.len() >= MIX_CAP {
                self.mix.pop_front();
            }
            self.mix.push_back(s);
        }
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
        self.mix.clear();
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

/// One voice carrier: its DDC, its helper, and the call on each slot.
struct Carrier {
    freq_hz: f64,
    ddc: Ddc,
    worker: Worker,
    calls: [Option<CallAudio>; 2],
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
}

impl Default for P25TrunkParams {
    fn default() -> Self {
        Self {
            input_rate_hz: 9_600_000.0,
            cc_hz: 0.0,
            max_carriers: 4,
            voice: true,
            record_dir: String::new(),
            helper_path: String::new(),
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
}

pub struct P25Trunk {
    params: P25TrunkParams,
    /// The input stream's centre (the LO), Hz; 0 until the first call.
    lo_hz: f64,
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
}

/// Carrier key: the frequency to the Hz.
fn key(freq_hz: f64) -> u64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let k = freq_hz.round() as u64;
    k
}

impl P25Trunk {
    pub fn new(params: P25TrunkParams) -> Result<Self> {
        // The LO is unknown until the stream's first call; `retune` aims
        // the DDC once it is.
        let cc = Ddc::new(params.input_rate_hz, 0.0)?;
        let dec = P25ControlDecoder::new(cc.out_rate_hz(), false);
        Ok(Self {
            params,
            lo_hz: 0.0,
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
        })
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
        self.cc
            .set_shift(self.params.input_rate_hz, self.params.cc_hz - self.lo_hz);
        self.carriers.clear();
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
            let Ok(ddc) = Ddc::new(self.params.input_rate_hz, shift) else {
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
                    idle_since: None,
                    disc: Vec::new(),
                    dropped: 0,
                },
            );
        }
        let slot = usize::from(e.slot.unwrap_or(0).min(1));
        let wav = self.open_wav(tg);
        let Some(c) = self.carriers.get_mut(&k) else {
            return;
        };
        c.idle_since = None;
        if let Some(mut old) = c.calls[slot].take() {
            old.finish();
        }
        c.calls[slot] = Some(CallAudio {
            tg,
            enc: false,
            clear: e.enc == Some(false),
            mix: VecDeque::new(),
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
                                newly_enc.push(a.tg);
                                self.stats.dropped_enc += 1;
                            } else if !enc && voice {
                                a.clear = true;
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
            ],
            ai_notes: "Trunk follower: P25 Phase 1 control channel (native) + voice on every clear grant inside the window (dsd-fme per carrier; Phase II slots routed to their calls). Emits `ui:trunk` records (system / iden / site / call / end — `end` carries `voiced_s` and the WAV `path`), dsd-fme call / voice records tagged `carrier_hz`, and mixed 8 kHz speech on `out`.",
        }
    }

    fn init(&mut self, ctx: &mut InitCtx<'_>) -> Result<()> {
        if let Some(rate) = ctx.input_rate("in") {
            if rate > 0.0 && (rate - self.params.input_rate_hz).abs() > 1.0 {
                self.params.input_rate_hz = rate;
                self.cc = Ddc::new(rate, self.params.cc_hz - self.lo_hz)?;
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
                self.cc = Ddc::new(rate, self.params.cc_hz - self.lo_hz)?;
                self.dec = P25ControlDecoder::new(self.cc.out_rate_hz(), false);
                self.carriers.clear();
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
                    }
                }
                ("record_dir", Value::String(s)) => self.params.record_dir.clone_from(s),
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
                let evs = self.dec.push(&self.disc);
                for e in evs {
                    self.handle(e);
                }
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
            for d in &mut dst[..n] {
                let mut s = 0.0;
                for c in self.carriers.values_mut() {
                    for a in c.calls.iter_mut().flatten() {
                        s += a.mix.pop_front().unwrap_or(0.0);
                    }
                }
                *d = s.clamp(-1.0, 1.0);
            }
            w.produced[j] = n;
        }
        drain_events_port(io, &mut self.events_out, &mut w);
        Ok(w)
    }

    fn health(&self) -> Option<Value> {
        let f = self.dec.frames.stats;
        let s = self.stats;
        let calls: usize = self
            .carriers
            .values()
            .map(|c| c.calls.iter().flatten().count())
            .sum();
        Some(json!({
            "lo_hz": self.lo_hz,
            "cc_hz": self.params.cc_hz,
            "cc_offset_hz": self.params.cc_hz - self.lo_hz,
            "syncs_cum": f.syncs,
            "tsbk_ok_cum": f.tsbk_ok,
            "tsbk_bad_cum": f.tsbk_bad,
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
}
