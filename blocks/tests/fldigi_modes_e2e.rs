//! Real-sample e2e for the per-mode fldigi blocks — full RX flowgraph.
//!
//! The canonical real-recording gate. The sigidwiki fixtures are
//! *audio* (what an SSB receiver hears), so each runs the production
//! path, not audio-straight-into-the-modem:
//!
//! ```text
//! FileAudioSource → SsbModulator → Channelizer → SsbDemod →
//! RealF32Resamp → <fldigi block>
//! ```
//!
//! The channelizer shift carries the tuning, the way an operator tunes:
//! each recording's measured centre lands on the blocks' default
//! `rx_freq_hz` (1500 Hz, [`FLDIGI_RX_FREQ_HZ`]) — one rule for every
//! mode, no per-mode bias (`fldigi_sweetspot_probe` shows why). The pangram gate
//! (`contains("QUICK BROWN FOX")`) is robust to lock-in garbage / case.
//!
//! 7 mandatory modes. `navtex` is `#[ignore]`d: it decodes nothing even
//! through the full chain at any swept shift (`fldigi_fullchain_probe`)
//! — its block is complete, but the lossy sigidwiki SITOR-B clip won't
//! satisfy the time-diversity FEC. Synthetic block+tracing coverage is
//! `fldigi_e2e` (RTTY).

#![cfg(feature = "fldigi")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::doc_markdown
)]

mod common;

use common::{
    full_chain_ssb, init_at, load_audio, pump_iq_to_iq, pump_iq_to_real, pump_real_to_iq,
    pump_real_to_real, sample_path,
};
use ferrite_blocks::block::{Block, BlockIo, InBuf, InputPort, OutputPort, PortMeta};
use ferrite_blocks::{
    estimate_center_hz, Channelizer, ChannelizerParams, ContestiaDemod, ContestiaDemodParams,
    CwDemod, CwDemodParams, DominoexDemod, DominoexDemodParams, Mt63Demod, Mt63DemodParams,
    NavtexDemod, NavtexDemodParams, OliviaDemod, OliviaDemodParams, Psk31Demod, Psk31DemodParams,
    RealF32Resamp, RealF32ResampParams, RttyDemod, RttyDemodParams, SsbDemod, SsbDemodParams,
    SsbModulator, SsbModulatorParams, ThrobDemod, ThrobDemodParams, FLDIGI_RX_FREQ_HZ,
};
use std::sync::{Mutex, MutexGuard, OnceLock};

const A_RATE: f64 = 8_000.0;
const IQ_RATE: f64 = 48_000.0;
/// Where SsbModulator places the suppressed carrier in the IQ band.
const OFFSET: f64 = 12_000.0;

/// Vendored fldigi keeps one active modem in C++ globals — serialize
/// every fldigi-touching test in this binary (block+modem construction
/// *and* decode; cross-binary is process-isolated).
fn fldigi_guard() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn with_fldigi_capture<F: FnOnce()>(f: F) -> String {
    use std::io::Write;
    use std::sync::Arc;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone)]
    struct VecWriter(Arc<Mutex<Vec<u8>>>);
    impl Write for VecWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for VecWriter {
        type Writer = VecWriter;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    let buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::fmt()
        .with_writer(VecWriter(Arc::clone(&buf)))
        .with_target(true)
        .with_ansi(false)
        .without_time()
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::with_default(subscriber, f);

    let bytes = buf.lock().unwrap();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|l| l.contains("decoder::fldigi"))
        .filter_map(|l| {
            let body = l.split("decoder::fldigi: ").nth(1)?;
            Some(
                body.rsplit_once(" mode=")
                    .map_or(body, |(t, _)| t)
                    .to_string(),
            )
        })
        .collect()
}

/// `FileAudioSource → SsbModulator → Channelizer(shift) → SsbDemod →
/// RealF32Resamp → <fldigi block>`. Construct + run under the fldigi
/// lock (modem creation touches C++ globals). The shift tunes the way an
/// operator would: the recording's measured centre lands on the blocks'
/// pinned carrier ([`FLDIGI_RX_FREQ_HZ`], 1500 Hz) — no per-mode bias.
fn decode(make: impl FnOnce() -> Box<dyn Block>, base: &str) -> String {
    let _g = fldigi_guard();
    let audio = chain_audio(base);
    feed(make(), &audio)
}

/// The fixture through the RX chain, tuned onto the pinned carrier —
/// the audio a preset's fldigi block sees.
fn chain_audio(base: &str) -> Vec<f32> {
    chain_audio_with_polarity(base, false)
}

fn chain_audio_with_polarity(base: &str, inverted: bool) -> Vec<f32> {
    let rel = format!("sigidwiki/8000_mono/{base}.wav");
    assert!(
        sample_path(&rel).exists(),
        "{rel} missing — run samples/sigidwiki/to_fldigi_8k.sh"
    );
    let (audio, rate) = load_audio(&rel);
    assert!((rate - A_RATE).abs() < 1.0, "{base}: expected 8 kHz");

    let mut modu = SsbModulator::new(SsbModulatorParams {
        input_rate_hz: A_RATE as f32,
        output_rate_hz: IQ_RATE as f32,
        offset_hz: OFFSET as f32,
        sideband: ferrite_blocks::ssb_modulator::Sideband::Usb,
    })
    .unwrap();
    let iq = pump_real_to_iq(&mut modu, &audio);

    // Where the recording sits in audio: channel it unshifted and look.
    let mut look = Channelizer::new(ChannelizerParams::new(IQ_RATE, OFFSET, A_RATE)).unwrap();
    init_at(&mut look, IQ_RATE);
    let centre = f64::from(
        estimate_center_hz(
            &pump_iq_to_iq(&mut look, &iq),
            A_RATE as f32,
            200.0,
            3_500.0,
        )
        .expect("fixture has a signal"),
    );
    let shift_hz = OFFSET - (f64::from(FLDIGI_RX_FREQ_HZ) - centre);

    let mut ch = Channelizer::new(ChannelizerParams::new(IQ_RATE, shift_hz, A_RATE)).unwrap();
    init_at(&mut ch, IQ_RATE);
    let mut chan = pump_iq_to_iq(&mut ch, &iq);
    if inverted {
        // Reflect the complex spectrum about the tuned carrier. The same
        // USB demod now produces the tones in the opposite order.
        for (i, z) in chan.iter_mut().enumerate() {
            let phase =
                std::f64::consts::TAU * 2.0 * f64::from(FLDIGI_RX_FREQ_HZ) * i as f64 / A_RATE;
            *z = z.conj() * num_complex::Complex32::from_polar(1.0, phase as f32);
        }
    }

    let mut sdem = SsbDemod::new(SsbDemodParams {
        sample_rate_hz: A_RATE as f32,
        sideband: ferrite_blocks::Sideband::Usb,
        audio_gain: 6.0,
    })
    .unwrap();
    init_at(&mut sdem, A_RATE);
    let demod_audio = pump_iq_to_real(&mut sdem, &chan);

    let mut rs = RealF32Resamp::new(RealF32ResampParams {
        output_rate_hz: A_RATE,
        stopband_db: 60.0,
    })
    .unwrap();
    init_at(&mut rs, A_RATE);
    pump_real_to_real(&mut rs, &demod_audio)
}

/// Run `block` over `rx_audio`; what it decoded.
fn feed(mut block: Box<dyn Block>, rx_audio: &[f32]) -> String {
    with_fldigi_capture(|| {
        let mut idx = 0;
        while idx < rx_audio.len() {
            let take = 2_048.min(rx_audio.len() - idx);
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(&rx_audio[idx..idx + take]),
            }];
            let mut outputs: [OutputPort; 0] = [];
            block
                .process(&mut BlockIo {
                    inputs: &mut inputs,
                    outputs: &mut outputs,
                })
                .unwrap();
            idx += take;
        }
    })
}

fn assert_pangram(got: &str, who: &str) {
    assert!(
        got.to_uppercase().contains("QUICK BROWN FOX"),
        "{who}: full-chain decode missing the pangram (got {got:?})"
    );
}

// Every mode is tuned the same way: signal centre on 1500 Hz audio,
// the blocks' default carrier (`fldigi_sweetspot_probe`).

#[test]
fn rtty_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(RttyDemod::new(RttyDemodParams::default()).unwrap()),
            "RTTY_170Hz_45.45bd",
        ),
        "RttyDemod",
    );
}

#[test]
fn psk31_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(Psk31Demod::new(Psk31DemodParams::default()).unwrap()),
            "BPSK31",
        ),
        "Psk31Demod",
    );
}

#[test]
fn olivia_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(OliviaDemod::new(OliviaDemodParams::default()).unwrap()),
            "Olivia_8-500",
        ),
        "OliviaDemod",
    );
}

#[test]
fn contestia_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(ContestiaDemod::new(ContestiaDemodParams::default()).unwrap()),
            "Contestia_8-500",
        ),
        "ContestiaDemod",
    );
}

#[test]
fn throb_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(ThrobDemod::new(ThrobDemodParams::default()).unwrap()),
            "THROB4",
        ),
        "ThrobDemod",
    );
}

#[test]
fn mt63_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(Mt63Demod::new(Mt63DemodParams::default()).unwrap()),
            "MT63-1000L",
        ),
        "Mt63Demod",
    );
}

#[test]
fn dominoex_demod_decodes_full_chain() {
    let _g = fldigi_guard();
    for reverse in [false, true] {
        let audio = chain_audio_with_polarity("DominoEX_16Bd", reverse);
        let make = |polarity| {
            Box::new(
                DominoexDemod::new(DominoexDemodParams {
                    speed: 16.0,
                    afc: true,
                    rx_freq_hz: 0.0,
                    reverse: polarity,
                })
                .unwrap(),
            )
        };
        assert_pangram(&feed(make(reverse), &audio), "DominoexDemod");
        assert!(!feed(make(!reverse), &audio)
            .to_uppercase()
            .contains("QUICK BROWN FOX"));
    }
}

/// The clip's tone pair sits at 1904/2104 Hz (centre 2004 Hz); like
/// every mode it is tuned onto the 1500 Hz carrier. This was
/// `#[ignore]`d as "the lossy clip won't satisfy the FEC" until
/// 2026-10-13: the real cause was the vendored navtex modem keeping its
/// 11025 Hz bit timing after the shim set 8 kHz (see `navtex::restart`
/// in vendor/navtex.cxx), found when a live 518 kHz NMQ broadcast at
/// +13 dB decoded nothing.
#[test]
fn navtex_demod_decodes_full_chain() {
    assert_pangram(
        &decode(
            || Box::new(NavtexDemod::new(NavtexDemodParams::default()).unwrap()),
            "NAVTEX_SITOR-B",
        ),
        "NavtexDemod",
    );
}

/// The `cw` preset's decoder on real off-air CW (the sigidwiki Morse
/// recording, tone ≈ 790 Hz): full SSB chain at 22 050 Hz, resampled to
/// the modem's 8 kHz, `CwDemod` pinned on the tone with AFC off — the
/// exact settings the preset ships. Word mode must hand back whole
/// words, and a working chain must produce a real run of letters.
#[test]
fn cw_demod_decodes_real_recording_full_chain() {
    let _g = fldigi_guard();
    let rel = "sigidwiki/22050_mono/Cw_morse.wav";
    assert!(
        sample_path(rel).exists(),
        "{rel} missing — run samples/sigidwiki/convert.py"
    );
    let (audio, rate) = load_audio(rel);
    let rx = full_chain_ssb(&audio, rate);
    let mut rs = RealF32Resamp::new(RealF32ResampParams {
        output_rate_hz: A_RATE,
        stopband_db: 60.0,
    })
    .unwrap();
    init_at(&mut rs, rate);
    let rx8k = pump_real_to_real(&mut rs, &rx);

    let mut block = CwDemod::new(CwDemodParams {
        afc: false,
        rx_freq_hz: 790.0,
        ..CwDemodParams::default()
    })
    .unwrap();
    let got = with_fldigi_capture(|| {
        let mut idx = 0;
        while idx < rx8k.len() {
            let take = 2_048.min(rx8k.len() - idx);
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(&rx8k[idx..idx + take]),
            }];
            let mut outputs: [OutputPort; 0] = [];
            block
                .process(&mut BlockIo {
                    inputs: &mut inputs,
                    outputs: &mut outputs,
                })
                .unwrap();
            idx += take;
        }
        // 3 s of silence flushes the last held word.
        let quiet = vec![0.0_f32; 24_000];
        for chunk in quiet.chunks(2_048) {
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(chunk),
            }];
            let mut outputs: [OutputPort; 0] = [];
            block
                .process(&mut BlockIo {
                    inputs: &mut inputs,
                    outputs: &mut outputs,
                })
                .unwrap();
        }
    });
    let letters: String = got.chars().filter(char::is_ascii_alphanumeric).collect();
    println!("CwDemod decoded: {got:?}");
    assert!(
        letters.len() >= 8,
        "expected a substantial CW decode from the real recording, got {got:?}"
    );
}

/// A preset swap builds the new graph before the old one is dropped, so
/// the new modem is created while the previous one is still alive and
/// the old one is destroyed after. The new one must still decode (live,
/// dominoex → mt63 went silent until a daemon restart).
#[test]
fn modem_swap_leaves_the_new_modem_decoding() {
    let _g = fldigi_guard();
    let dom_audio = chain_audio("DominoEX_16Bd");
    let mt_audio = chain_audio("MT63-1000L");
    let mut old: Box<dyn Block> = Box::new(
        DominoexDemod::new(DominoexDemodParams {
            speed: 16.0,
            reverse: false,
            ..Default::default()
        })
        .unwrap(),
    );
    init_at(old.as_mut(), A_RATE);
    let first = feed_ref(old.as_mut(), &dom_audio);
    assert_pangram(&first, "DominoexDemod (before the swap)");
    let new: Box<dyn Block> = Box::new(Mt63Demod::new(Mt63DemodParams::default()).unwrap());
    drop(old);
    assert_pangram(&feed(new, &mt_audio), "Mt63Demod (after the swap)");
}

fn feed_ref(block: &mut dyn Block, rx_audio: &[f32]) -> String {
    with_fldigi_capture(|| {
        for chunk in rx_audio.chunks(2_048) {
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(chunk),
            }];
            let mut outputs: [OutputPort; 0] = [];
            block
                .process(&mut BlockIo {
                    inputs: &mut inputs,
                    outputs: &mut outputs,
                })
                .unwrap();
        }
    })
}

/// The runtime hands decoders variable-size chunks, and each larger one
/// grows the modem's internal sample buffers mid-stream. fldigi's
/// `dspSeq::EnsureSpace` dropped a buffer's contents on growth, so MT63
/// (phase-coherent) decoded nothing in the daemon — or not, depending
/// on what the heap held. Growing chunks must not matter.
#[test]
fn mt63_decodes_with_growing_chunks() {
    let _g = fldigi_guard();
    let audio = chain_audio("MT63-1000L");
    let block = Mt63Demod::new(Mt63DemodParams::default()).unwrap();
    let mut b: Box<dyn Block> = Box::new(block);
    let mut sizes = Vec::new();
    let (mut i, mut n) = (0, 1);
    while i < audio.len() {
        let take = n.min(audio.len() - i);
        sizes.push((i, take));
        i += take;
        n = if n >= 4_096 { 3 } else { n * 2 + 1 }; // keep growing past every prior size
    }
    let text = with_fldigi_capture(|| {
        for (start, len) in sizes {
            let mut inputs = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(&audio[start..start + len]),
            }];
            let mut outputs: [OutputPort; 0] = [];
            b.process(&mut BlockIo {
                inputs: &mut inputs,
                outputs: &mut outputs,
            })
            .unwrap();
        }
    });
    assert_pangram(&text, "Mt63Demod (growing chunks)");
}
