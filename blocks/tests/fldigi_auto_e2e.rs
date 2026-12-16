//! e2e: FldigiAuto RSID-driven mode switch through the full RX chain.
//!
//! `FileAudioSource(Olivia) → SsbModulator → Channelizer → SsbDemod →
//! RealF32Resamp → FldigiAuto`, with FldigiAuto **started in the wrong
//! mode** (`rtty45`). An encoded 15-symbol RSID burst goes through the
//! same RF path as the following Olivia signal. Require both a real
//! detector hit and successful decoding after the modem switch.

#![cfg(feature = "fldigi")]
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::doc_markdown
)]

mod common;

use common::{
    init_at, load_audio, pump_iq_to_iq, pump_iq_to_real, pump_real_to_iq, pump_real_to_real,
    sample_path,
};
use ferrite_blocks::block::{Block, BlockIo, InBuf, InputPort, OutputPort, PortMeta};
use ferrite_blocks::{
    Channelizer, ChannelizerParams, FldigiAuto, FldigiAutoParams, RealF32Resamp,
    RealF32ResampParams, SsbDemod, SsbDemodParams, SsbModulator, SsbModulatorParams,
};

const A_RATE: f64 = 8_000.0;
const IQ_RATE: f64 = 48_000.0;
const OFFSET: f64 = 12_000.0;

fn capture<F: FnOnce()>(f: F) -> (bool, String) {
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::MakeWriter;
    #[derive(Clone)]
    struct W(Arc<Mutex<Vec<u8>>>);
    impl Write for W {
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
    let buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let sub = tracing_subscriber::fmt()
        .with_writer(W(Arc::clone(&buf)))
        .with_target(true)
        .with_ansi(false)
        .without_time()
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::with_default(sub, f);
    let s = String::from_utf8_lossy(&buf.lock().unwrap()).into_owned();
    // RSID switch line: `decoder::rsid: RSID from=rtty45 to=olivia-8-500`
    let switched = s
        .lines()
        .any(|l| l.contains("decoder::rsid") && l.contains("to=olivia-8-500"));
    let text: String = s
        .lines()
        .filter(|l| l.contains("decoder::fldigi"))
        .filter_map(|l| {
            l.split("decoder::fldigi: ")
                .nth(1)
                .map(|b| b.rsplit_once(" mode=").map_or(b, |(t, _)| t).to_string())
        })
        .collect();
    (switched, text)
}

#[test]
fn fldigi_auto_rsid_switches_and_decodes() {
    let rel = "sigidwiki/8000_mono/Olivia_8-500.wav";
    assert!(
        sample_path(rel).exists(),
        "{rel} missing — run samples/sigidwiki/to_fldigi_8k.sh"
    );
    let (audio, rate) = load_audio(rel);
    assert!((rate - A_RATE).abs() < 1.0);

    // Olivia 8/500, ID 72. Frozen cRsId::Encode vector from the vendored
    // rsid.cxx, expressed as tone numbers rather than a detected mode.
    let symbol_samples = (A_RATE * 1024.0 / 11025.0).round() as usize;
    let mut burst = vec![0.0_f32; 5 * symbol_samples];
    let mut phase = 0.0_f64;
    for k in [0, 11, 12, 9, 4, 2, 3, 7, 14, 1, 15, 5, 6, 10, 8] {
        let hz = 1500.0 + f64::from(k - 7) * 11025.0 / 1024.0;
        for _ in 0..symbol_samples {
            phase += std::f64::consts::TAU * hz / A_RATE;
            burst.push(0.5 * phase.sin() as f32);
        }
    }
    burst.resize(burst.len() + 8 * symbol_samples, 0.0);
    burst.extend_from_slice(&audio);

    // Full RX chain (Olivia decodes at shift = OFFSET — bias 0).
    let mut modu = SsbModulator::new(SsbModulatorParams {
        input_rate_hz: A_RATE as f32,
        output_rate_hz: IQ_RATE as f32,
        offset_hz: OFFSET as f32,
        sideband: ferrite_blocks::ssb_modulator::Sideband::Usb,
    })
    .unwrap();
    let iq = pump_real_to_iq(&mut modu, &burst);
    let mut ch = Channelizer::new(ChannelizerParams::new(IQ_RATE, OFFSET, A_RATE)).unwrap();
    init_at(&mut ch, IQ_RATE);
    let chan = pump_iq_to_iq(&mut ch, &iq);
    let mut sd = SsbDemod::new(SsbDemodParams {
        sample_rate_hz: A_RATE as f32,
        sideband: ferrite_blocks::Sideband::Usb,
        audio_gain: 6.0,
    })
    .unwrap();
    init_at(&mut sd, A_RATE);
    let da = pump_iq_to_real(&mut sd, &chan);
    let mut rs = RealF32Resamp::new(RealF32ResampParams {
        output_rate_hz: A_RATE,
        stopband_db: 60.0,
    })
    .unwrap();
    init_at(&mut rs, A_RATE);
    let rx = pump_real_to_real(&mut rs, &da);

    let feed = rx;
    let mut auto = FldigiAuto::new(FldigiAutoParams {
        start_mode: "rtty45".to_string(),
        afc: true,
        rx_freq_hz: 0.0,
    })
    .unwrap();
    let (switched, text) = capture(|| {
        let mut i = 0;
        while i < feed.len() {
            let t = 2_048.min(feed.len() - i);
            let mut ins = [InputPort {
                name: "in",
                meta: PortMeta::default(),
                buf: InBuf::RealF32(&feed[i..i + t]),
            }];
            let mut outs: [OutputPort; 0] = [];
            auto.process(&mut BlockIo {
                inputs: &mut ins,
                outputs: &mut outs,
            })
            .unwrap();
            i += t;
        }
    });

    assert!(
        switched,
        "FldigiAuto did not log the rtty45→olivia-8-500 RSID switch"
    );
    assert!(
        text.to_uppercase().contains("QUICK BROWN FOX"),
        "auto-switched Olivia did not decode the pangram (got {text:?})"
    );
}
