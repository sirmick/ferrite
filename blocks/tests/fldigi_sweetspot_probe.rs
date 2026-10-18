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

/// Decode any WAV (e.g. `capture audio` of a live session) with MT63 at
/// the pinned carrier: `FLDIGI_WAV=/tmp/x.wav cargo test … -- --ignored
/// decode_wav_mt63 --nocapture`. Splits "the audio is bad" from "the
/// block misbehaves live".
#[test]
#[ignore = "diagnostic — needs FLDIGI_WAV"]
fn decode_wav_mt63() {
    let Ok(path) = std::env::var("FLDIGI_WAV") else {
        return;
    };
    let (audio, rate) = load_audio(&path); // absolute path wins the join
    let mut rs = RealF32Resamp::new(RealF32ResampParams {
        output_rate_hz: A_RATE,
        stopband_db: 60.0,
    })
    .unwrap();
    init_at(&mut rs, rate);
    let a8 = pump_real_to_real(&mut rs, &audio);
    for f in [1250.0, 1500.0, 1750.0] {
        let t = run(
            Box::new(
                Mt63Demod::new(Mt63DemodParams {
                    rx_freq_hz: f,
                    ..Default::default()
                })
                .unwrap(),
            ),
            &a8,
        );
        println!(
            "rx {f}: {} hits, {} chars: {:?}",
            hits(&t),
            t.len(),
            t.chars().take(80).collect::<String>()
        );
    }
}

fn run_with(block: &mut Box<dyn Block>, audio: &[f32], sizes: &[usize]) -> String {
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
        let (mut i, mut k) = (0, 0);
        while i < audio.len() {
            let n = sizes[k % sizes.len()].min(audio.len() - i);
            k += 1;
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(&audio[i..i + n]),
            }];
            let mut outputs: [OutputPort; 0] = [];
            let w = block
                .process(&mut BlockIo {
                    inputs: &mut inputs,
                    outputs: &mut outputs,
                })
                .unwrap();
            // Honour partial consumption like the scheduler does.
            let used = w.consumed.first().copied().unwrap_or(n).min(n);
            i += if used == 0 { n } else { used };
        }
    });
    let bytes = buf.lock().unwrap();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| l.split("decoder::fldigi: ").nth(1))
        .map(|b| b.rsplit_once(" mode=").map_or(b, |(t, _)| t).to_string())
        .collect()
}

/// Same audio, same params, fresh instance each time: is MT63 decoding
/// deterministic? (Erratic pass/fail across instances = state leaking
/// between modems, or uninitialised memory.)
#[test]
#[ignore = "diagnostic — needs FLDIGI_WAV"]
fn mt63_repeatability() {
    let Ok(path) = std::env::var("FLDIGI_WAV") else {
        return;
    };
    let (audio, _) = load_audio(&path);
    let entry = ferrite_blocks::registry::find("Mt63Demod").unwrap();
    let mut row = Vec::new();
    for _ in 0..8 {
        let mut b = entry
            .construct(&serde_json::json!({ "rx_freq_hz": 1500.0 }))
            .unwrap();
        let t = run_with(&mut b, &audio, &[34]);
        row.push(format!("{}/{}", hits(&t), t.len()));
    }
    println!("hits/chars per fresh instance: {row:?}");
}

/// Channelizer magnitude response across the 8 kHz channel: unit tones at
/// offset f from the shift, through the block, output power in dB.
#[test]
#[ignore = "measurement — run with --ignored --nocapture"]
fn channelizer_passband_flatness() {
    for in_rate in [48_000.0_f64, 240_000.0, 2_400_000.0] {
        let mut row = String::new();
        for f in [
            0.0, 500.0, 1_000.0, 1_500.0, 2_000.0, 2_500.0, 3_000.0, 3_500.0,
        ] {
            let n = (in_rate * 0.5) as usize;
            let w = 2.0 * std::f64::consts::PI * (10_000.0 + f) / in_rate;
            let x: Vec<num_complex::Complex<f32>> = (0..n)
                .map(|i| {
                    num_complex::Complex::new(
                        (w * i as f64).cos() as f32,
                        (w * i as f64).sin() as f32,
                    )
                })
                .collect();
            let mut ch =
                Channelizer::new(ChannelizerParams::new(in_rate, 10_000.0, A_RATE)).unwrap();
            init_at(&mut ch, in_rate);
            let y = pump_iq_to_iq(&mut ch, &x);
            let tail = &y[y.len() / 2..];
            let p: f64 =
                tail.iter().map(|v| f64::from(v.norm_sqr())).sum::<f64>() / tail.len() as f64;
            row += &format!(" {:>5.0}:{:+5.1}", f, 10.0 * p.log10());
        }
        println!("in {:>8.0} Hz →{row}", in_rate);
    }
}

/// End-to-end audio response of the replay chain (SsbModulator →
/// Channelizer → SsbDemod) at the IQ rates the tests and replay use.
#[test]
#[ignore = "measurement — run with --ignored --nocapture"]
fn ssb_chain_audio_response() {
    for iq_rate in [48_000.0_f64, 240_000.0] {
        let mut row = String::new();
        for f in [300.0, 700.0, 1_000.0, 1_500.0, 2_000.0, 2_500.0, 3_000.0] {
            let tone: Vec<f32> = (0..16_000)
                .map(|i| (0.3 * (2.0 * std::f64::consts::PI * f * i as f64 / A_RATE).sin()) as f32)
                .collect();
            let mut m = SsbModulator::new(SsbModulatorParams {
                input_rate_hz: A_RATE as f32,
                output_rate_hz: iq_rate as f32,
                offset_hz: OFFSET as f32,
                sideband: ferrite_blocks::ssb_modulator::Sideband::Usb,
            })
            .unwrap();
            let iq = pump_real_to_iq(&mut m, &tone);
            let mut ch = Channelizer::new(ChannelizerParams::new(iq_rate, OFFSET, A_RATE)).unwrap();
            init_at(&mut ch, iq_rate);
            let a = demod(&pump_iq_to_iq(&mut ch, &iq), 1.0);
            let tail = &a[a.len() / 2..];
            let p: f64 = tail
                .iter()
                .map(|v| f64::from(*v) * f64::from(*v))
                .sum::<f64>()
                / tail.len() as f64;
            row += &format!(" {:>4.0}:{:+5.1}", f, 10.0 * (p / 0.045).log10());
        }
        println!("iq {:>6.0} →{row}", iq_rate);
    }
}

/// SsbDemod alone: a complex tone at +f in 8 kHz IQ → audio level (USB).
#[test]
#[ignore = "measurement — run with --ignored --nocapture"]
fn ssb_demod_response() {
    let mut row = String::new();
    for f in [
        300.0, 700.0, 1_000.0, 1_500.0, 2_000.0, 2_500.0, 3_000.0, 3_500.0,
    ] {
        let iq: Vec<num_complex::Complex<f32>> = (0..16_000)
            .map(|i| {
                let ph = 2.0 * std::f64::consts::PI * f * i as f64 / A_RATE;
                num_complex::Complex::new((0.1 * ph.cos()) as f32, (0.1 * ph.sin()) as f32)
            })
            .collect();
        let a = demod(&iq, 1.0);
        let tail = &a[a.len() / 2..];
        let p: f64 = tail.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / tail.len() as f64;
        row += &format!(" {:>4.0}:{:+5.1}", f, 10.0 * p.log10());
    }
    println!("SsbDemod (dB, relative) →{row}");
}
