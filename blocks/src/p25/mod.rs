//! P25 (APCO Project 25) in pure Rust — runs node-side and in the browser.
//!
//! Stage 1 of trunk following (`docs/plans/trunking.md`): the Phase 1
//! control channel. [`frame`] finds frames and decodes TSDUs to
//! CRC-checked TSBKs ([`fec`]: interleave, ½-rate trellis, CRC);
//! [`tsbk`] parses the messages; [`tracker`] folds them into the channel
//! plan, the system identity and calls. [`P25Control`] is the block.

pub mod fec;
pub mod frame;
pub mod tracker;
#[cfg(not(target_arch = "wasm32"))]
pub mod trunk;
pub mod tsbk;

use anyhow::Result;
use serde::Deserialize;

use crate::block::{
    drain_events_port, Block, BlockFactory, BlockIo, BlockSpec, InitCtx, InputPort, ParamKind,
    ParamSpec, Placement, PortSpec, PortType, ReconfigureScope, Work,
};

pub use frame::{FrameEvent, P25Decoder};
pub use tracker::{TrunkEvent, TrunkTracker};

/// A control-channel decoder + tracker over discriminator samples: what
/// the block and the tests share.
pub struct P25ControlDecoder {
    pub frames: P25Decoder,
    pub tracker: TrunkTracker,
    fs: f64,
}

impl P25ControlDecoder {
    #[must_use]
    pub fn new(sample_rate_hz: f64, invert: bool) -> Self {
        Self {
            frames: P25Decoder::new(sample_rate_hz, invert),
            tracker: TrunkTracker::new(),
            fs: sample_rate_hz,
        }
    }

    /// Feed discriminator samples; returns the tracker events they caused.
    pub fn push(&mut self, samples: &[f32]) -> Vec<TrunkEvent> {
        self.frames.push(samples);
        for ev in self.frames.drain_events() {
            if let FrameEvent::Tsbk { t, nac, bits } = ev {
                #[allow(clippy::cast_precision_loss)]
                let now = t as f64 / self.fs;
                self.tracker.push(now, nac, &tsbk::parse(&bits));
            }
        }
        #[allow(clippy::cast_precision_loss)]
        self.tracker.expire(self.frames.samples() as f64 / self.fs);
        self.tracker.drain_events()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct P25ControlParams {
    /// Input (discriminator) sample rate; init's live rate wins.
    pub sample_rate_hz: f64,
    /// Negate the discriminator.
    pub invert: bool,
}

impl Default for P25ControlParams {
    fn default() -> Self {
        Self {
            sample_rate_hz: 48_000.0,
            invert: false,
        }
    }
}

pub struct P25Control {
    params: P25ControlParams,
    dec: P25ControlDecoder,
    events_out: Vec<u8>,
}

impl P25Control {
    #[must_use]
    pub fn new(params: P25ControlParams) -> Self {
        let dec = P25ControlDecoder::new(params.sample_rate_hz, params.invert);
        Self {
            params,
            dec,
            events_out: Vec::new(),
        }
    }
}

#[ferrite_blocks_macros::ferrite_block]
impl Block for P25Control {
    fn spec() -> BlockSpec {
        BlockSpec {
            type_name: "P25Control",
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
                    key: "sample_rate_hz",
                    label: "Input sample rate",
                    kind: ParamKind::Range {
                        min: 19_200.0,
                        max: 96_000.0,
                        step: 4_800.0,
                        default: 48_000.0,
                        unit: "Hz",
                    },
                    reconfig_scope: ReconfigureScope::SourceRestart,
                    ai_notes: "Discriminator rate; a multiple of 4800 (48 kHz = 10 samples/symbol). The live input rate wins at init.",
                },
                ParamSpec {
                    key: "invert",
                    label: "Invert",
                    kind: ParamKind::Toggle { default: false },
                    reconfig_scope: ReconfigureScope::SourceRestart,
                    ai_notes: "Negate the discriminator — only if syncs are found but no TSBK passes CRC.",
                },
            ],
            ai_notes: "Native P25 Phase 1 control-channel decoder (pure Rust, node or browser). Feed a 48 kHz FmDemod (max_deviation_hz 5000) tap of a P25 control channel. Emits `ui:trunk` records: system (WACN / SYSID / NAC / RFSS / site), iden (channel plan: base, spacing, TDMA slots), site (adjacent / secondary control channels), call (a talkgroup granted a voice channel: tg, src when known, freq_hz, slot for Phase II, enc), end (no refresh for 2 s, with duration). Every TSBK is CRC-checked.",
        }
    }

    fn init(&mut self, ctx: &mut InitCtx<'_>) -> Result<()> {
        if let Some(rate) = ctx.input_rate("in") {
            if rate > 0.0 && (rate - self.params.sample_rate_hz).abs() > 1.0 {
                self.params.sample_rate_hz = rate;
                self.dec = P25ControlDecoder::new(rate, self.params.invert);
            }
        }
        Ok(())
    }

    fn process(&mut self, io: &mut BlockIo<'_>) -> Result<Work> {
        let consumed = match io
            .inputs
            .iter()
            .find(|p| p.name == "in")
            .and_then(InputPort::as_real_f32)
        {
            Some(src) => {
                for ev in self.dec.push(src) {
                    if let Ok(s) = serde_json::to_string(&ev) {
                        tracing::info!(target: "decoder::p25", "{}", ev.text);
                        self.events_out.extend_from_slice(s.as_bytes());
                        self.events_out.push(b'\n');
                    }
                }
                src.len()
            }
            None => 0,
        };
        let mut w = Work::new();
        w.consumed[0] = consumed;
        drain_events_port(io, &mut self.events_out, &mut w);
        Ok(w)
    }

    fn health(&self) -> Option<serde_json::Value> {
        let f = self.dec.frames.stats;
        let t = self.dec.tracker.stats;
        Some(serde_json::json!({
            "syncs_cum": f.syncs,
            "tsdus_cum": f.tsdus,
            "tsbk_ok_cum": f.tsbk_ok,
            "tsbk_bad_cum": f.tsbk_bad,
            "calls_cum": t.calls,
            "grants_cum": t.grants,
            "active_calls": self.dec.tracker.active_calls(),
        }))
    }
}

impl BlockFactory for P25Control {
    fn construct(params: &serde_json::Value) -> Result<Box<dyn Block>> {
        let p: P25ControlParams = crate::block::deserialize_params(params)?;
        Ok(Box::new(P25Control::new(p)))
    }
}
