//! Probe: where each fldigi mode wants its signal, in audio Hz.
//!
//! The fixture runs the real RX chain (`SsbModulator → Channelizer →
//! SsbDemod → RealF32Resamp → block`) with the channelizer shift chosen
//! to land the recording's measured centre on `F`, for a sweep of `F`,
//! with `rx_freq_hz` = 0 (each modem's own default) and pinned to `F`.
//! Measured 2026-10-17: unpinned, each mode decodes only within ~±100 Hz
//! of a default that differs by mode (MT63 1000 Hz, RTTY / PSK / Throb /
//! DominoEX 1500); pinned, every mode decodes wherever it is pinned —
//! hence `FLDIGI_RX_FREQ_HZ`. Audio gain (6 vs the presets' 30) makes no
//! difference. Prints a table; always passes.
//!
//! `cargo test -p ferrite-blocks --features fldigi --test
//! fldigi_sweetspot_probe -- --ignored --nocapture`

#![cfg(feature = "fldigi")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::doc_markdown
)]

mod common;

use common::{
    init_at, load_audio, pump_iq_to_iq, pump_iq_to_real, pump_real_to_iq, pump_real_to_real,
};
use ferrite_blocks::block::{Block, BlockIo, InBuf, InputPort, OutputPort, PortMeta};
use ferrite_blocks::{
    estimate_center_hz, Channelizer, ChannelizerParams, ContestiaDemod, ContestiaDemodParams,
    DominoexDemod, DominoexDemodParams, Mt63Demod, Mt63DemodParams, OliviaDemod, OliviaDemodParams,
    Psk31Demod, Psk31DemodParams, RealF32Resamp, RealF32ResampParams, RttyDemod, RttyDemodParams,
    SsbDemod, SsbDemodParams, SsbModulator, SsbModulatorParams, ThrobDemod, ThrobDemodParams,
};
use std::sync::{Arc, Mutex};

const A_RATE: f64 = 8_000.0;
const IQ_RATE: f64 = 48_000.0;
const OFFSET: f64 = 12_000.0;

fn modulate(audio: &[f32]) -> Vec<num_complex::Complex<f32>> {
    let mut m = SsbModulator::new(SsbModulatorParams {
        input_rate_hz: A_RATE as f32,
        output_rate_hz: IQ_RATE as f32,
        offset_hz: OFFSET as f32,
        sideband: ferrite_blocks::ssb_modulator::Sideband::Usb,
    })
    .unwrap();
    pump_real_to_iq(&mut m, audio)
}

fn channel(iq: &[num_complex::Complex<f32>], shift: f64) -> Vec<num_complex::Complex<f32>> {
    let mut ch = Channelizer::new(ChannelizerParams::new(IQ_RATE, shift, A_RATE)).unwrap();
    init_at(&mut ch, IQ_RATE);
    pump_iq_to_iq(&mut ch, iq)
}

/// Channel IQ → the audio a preset's decoder sees.
fn demod(chan: &[num_complex::Complex<f32>], gain: f32) -> Vec<f32> {
    let mut sd = SsbDemod::new(SsbDemodParams {
        sample_rate_hz: A_RATE as f32,
        sideband: ferrite_blocks::Sideband::Usb,
        audio_gain: gain,
    })
    .unwrap();
    init_at(&mut sd, A_RATE);
    let a = pump_iq_to_real(&mut sd, chan);
    let mut rs = RealF32Resamp::new(RealF32ResampParams {
        output_rate_hz: A_RATE,
        stopband_db: 60.0,
    })
    .unwrap();
    init_at(&mut rs, A_RATE);
    pump_real_to_real(&mut rs, &a)
}

/// Run `block` over `audio` and return what it printed to decoder::fldigi.
fn run(mut block: Box<dyn Block>, audio: &[f32]) -> String {
    use tracing_subscriber::fmt::MakeWriter;
    #[derive(Clone)]
    struct W(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for W {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for W {
        type Writer = W;
        fn make_writer(&'a self) -> W {
            self.clone()
        }
    }
    let buf = Arc::new(Mutex::new(Vec::new()));
    let sub = tracing_subscriber::fmt()
        .with_writer(W(buf.clone()))
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(sub, || {
        init_at(block.as_mut(), A_RATE);
        let mut i = 0;
        while i < audio.len() {
            let n = 2_048.min(audio.len() - i);
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(&audio[i..i + n]),
            }];
            let mut outputs: [OutputPort; 0] = [];
            block
                .process(&mut BlockIo {
                    inputs: &mut inputs,
                    outputs: &mut outputs,
                })
                .unwrap();
            i += n;
        }
    });
    let bytes = buf.lock().unwrap();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| l.split("decoder::fldigi: ").nth(1))
        .map(|b| b.rsplit_once(" mode=").map_or(b, |(t, _)| t).to_string())
        .collect()
}

fn hits(text: &str) -> usize {
    text.to_uppercase().matches("QUICK BROWN").count()
}

type Make = fn(f32) -> Box<dyn Block>;

#[test]
#[ignore = "measurement — run with --ignored --nocapture"]
fn fldigi_audio_sweet_spots() {
    let modes: &[(&str, &str, Make)] = &[
        ("rtty45", "RTTY_170Hz_45.45bd", |f| {
            Box::new(
                RttyDemod::new(RttyDemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
        ("psk31", "BPSK31", |f| {
            Box::new(
                Psk31Demod::new(Psk31DemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
        ("olivia", "Olivia_8-500", |f| {
            Box::new(
                OliviaDemod::new(OliviaDemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
        ("contestia", "Contestia_8-500", |f| {
            Box::new(
                ContestiaDemod::new(ContestiaDemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
        ("throb4", "THROB4", |f| {
            Box::new(
                ThrobDemod::new(ThrobDemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
        ("mt63", "MT63-1000L", |f| {
            Box::new(
                Mt63Demod::new(Mt63DemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
        ("dominoex16", "DominoEX_16Bd", |f| {
            Box::new(
                DominoexDemod::new(DominoexDemodParams {
                    speed: 16.0,
                    rx_freq_hz: f,
                    reverse: true,
                    ..Default::default()
                })
                .unwrap(),
            )
        }),
    ];
    let spots = [750.0, 1000.0, 1250.0, 1500.0, 1750.0, 2000.0];
    println!("\nhits of the pangram; columns = where the signal centre lands in audio (Hz)");
    println!(
        "{:<11} {:>7}  {:<44} {:<44}",
        "mode", "centre", "rx_freq 0 (modem default)", "rx_freq pinned = F"
    );
    for (label, base, make) in modes {
        let (audio, rate) = load_audio(&format!("sigidwiki/8000_mono/{base}.wav"));
        assert!((rate - A_RATE).abs() < 1.0);
        let iq = modulate(&audio);
        // The recording's own centre: channel it unshifted and look.
        let c = estimate_center_hz(&channel(&iq, OFFSET), A_RATE as f32, 200.0, 3_500.0)
            .expect("fixture centre") as f64;
        let mut def = String::new();
        let mut pin = String::new();
        for &f in &spots {
            let audio_f = demod(&channel(&iq, OFFSET - (f - c)), 6.0);
            def += &format!("{:>4}:{:<2} ", f as u32, hits(&run(make(0.0), &audio_f)));
            pin += &format!(
                "{:>4}:{:<2} ",
                f as u32,
                hits(&run(make(f as f32), &audio_f))
            );
        }
        println!("{label:<11} {c:>7.0}  {def:<44} {pin:<44}");
        // Preset audio gain (30) vs the e2e's 6, at the best default spot.
        let audio30 = demod(&channel(&iq, OFFSET), 30.0);
        let audio6 = demod(&channel(&iq, OFFSET), 6.0);
        println!(
            "{:<11} unshifted: gain 6 → {} hits, gain 30 → {} hits (peak |x| {:.2} / {:.2})",
            "",
            hits(&run(make(0.0), &audio6)),
            hits(&run(make(0.0), &audio30)),
            audio6.iter().fold(0f32, |m, v| m.max(v.abs())),
            audio30.iter().fold(0f32, |m, v| m.max(v.abs())),
        );
    }
}
