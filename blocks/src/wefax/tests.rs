use super::{WefaxDemod, WefaxDemodParams};
use crate::block::{Block, BlockIo, InBuf, InputPort, OutBuf, OutputPort, PortMeta};

const FS: f64 = 8_000.0;

/// Phase-continuous FM: luminance → 1500…2300 Hz, one sample at a time.
struct Fm {
    phase: f64,
    out: Vec<f32>,
}

impl Fm {
    fn push(&mut self, lum: f64) {
        let f = 1_500.0 + 800.0 * lum.clamp(0.0, 1.0);
        self.phase += 2.0 * std::f64::consts::PI * f / FS;
        #[allow(clippy::cast_possible_truncation)]
        self.out.push((0.5 * self.phase.sin()) as f32);
    }
}

/// A WEFAX transmission at 120 LPM / IOC 576 whose line clock runs
/// `ppm` fast relative to `FS` (= image slant): start tone, `phasing_s`
/// of phasing lines (white 5 % pulse at the line start on black), `lines`
/// image lines (white with a black band at pixels 300..400), stop tone.
fn transmission(ppm: f64, phasing_s: f64, lines: usize) -> Vec<f32> {
    let spl = FS * 60.0 / 120.0 * (1.0 + ppm * 1e-6);
    let width = 1810.0;
    let mut fm = Fm {
        phase: 0.0,
        out: Vec::new(),
    };
    let secs = |s: f64| (s * FS) as usize;
    for _ in 0..secs(2.0) {
        fm.push(0.5); // idle carrier
    }
    // Start tone: black/white alternating at 300 Hz.
    for n in 0..secs(5.0) {
        fm.push(((n as f64 / FS * 600.0).floor() as u64 % 2) as f64);
    }
    // Phasing.
    let total_phasing = (phasing_s * FS / spl).round() as usize;
    for l in 0..total_phasing {
        let start = l as f64 * spl;
        for n in start.round() as usize..((l + 1) as f64 * spl).round() as usize {
            let x = (n as f64 - start) / spl;
            fm.push(if x < 0.05 { 1.0 } else { 0.0 });
        }
    }
    // Image.
    let base = fm.out.len() as f64;
    let _ = base;
    for l in 0..lines {
        let start = l as f64 * spl;
        for n in start.round() as usize..((l + 1) as f64 * spl).round() as usize {
            let px = (n as f64 - start) / spl * width;
            fm.push(if (300.0..400.0).contains(&px) {
                0.0
            } else {
                1.0
            });
        }
    }
    // Stop tone: 450 Hz alternation, then black.
    for n in 0..secs(5.0) {
        fm.push(((n as f64 / FS * 900.0).floor() as u64 % 2) as f64);
    }
    for _ in 0..secs(3.0) {
        fm.push(0.0);
    }
    fm.out
}

/// Run the block over `audio`; returns the event records.
fn run(block: &mut WefaxDemod, audio: &[f32]) -> Vec<serde_json::Value> {
    let mut events = Vec::new();
    for chunk in audio.chunks(1024) {
        let mut ev = vec![0u8; 64 * 1024];
        let mut inputs = [InputPort {
            name: "in",
            meta: PortMeta::default(),
            buf: InBuf::RealF32(chunk),
        }];
        let mut outputs = [OutputPort {
            name: "events",
            meta: PortMeta::default(),
            buf: OutBuf::Events(&mut ev),
        }];
        let w = block
            .process(&mut BlockIo {
                inputs: &mut inputs,
                outputs: &mut outputs,
            })
            .unwrap();
        let text = String::from_utf8_lossy(&ev[..w.produced[0]]).to_string();
        events.extend(
            text.lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()),
        );
    }
    events
}

fn read_png(path: &str) -> (usize, usize, Vec<u8>) {
    let dec = png::Decoder::new(std::fs::File::open(path).unwrap());
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (info.width as usize, info.height as usize, buf)
}

/// Centre (pixels) of the dark band in one row.
fn band_centre(row: &[u8]) -> f64 {
    let dark: Vec<usize> = (0..row.len()).filter(|&x| row[x] < 100).collect();
    if dark.is_empty() {
        return f64::NAN;
    }
    dark.iter().sum::<usize>() as f64 / dark.len() as f64
}

fn decode(ppm: f64) -> (Vec<serde_json::Value>, usize, usize, Vec<u8>) {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ferrite-wefax-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let mut block = WefaxDemod::new(WefaxDemodParams {
        image_dir: dir.display().to_string(),
        ..WefaxDemodParams::default()
    })
    .unwrap();
    let events = run(&mut block, &transmission(ppm, 30.0, 120));
    let end = events
        .iter()
        .find(|e| e["event"] == "end")
        .expect("chart ended");
    let (w, h, px) = read_png(end["path"].as_str().expect("png path"));
    let _ = std::fs::remove_dir_all(&dir);
    (events, w, h, px)
}

#[test]
fn start_tone_picks_ioc_and_the_chart_runs_start_to_stop() {
    let (events, w, h, _) = decode(0.0);
    let kinds: Vec<&str> = events.iter().filter_map(|e| e["event"].as_str()).collect();
    assert_eq!(kinds.first(), Some(&"start"), "{kinds:?}");
    assert!(kinds.contains(&"phased"), "{kinds:?}");
    assert_eq!(kinds.last(), Some(&"end"), "{kinds:?}");
    assert_eq!(events[0]["ioc"], 576.0);
    assert_eq!(w, 1810, "IOC 576 × π");
    // 120 image lines (phasing lines aren't painted; stop-tone rows are
    // trimmed) — allow a couple at the boundaries.
    assert!((h as i64 - 120).abs() <= 3, "{h} rows");
}

#[test]
fn phasing_locks_the_left_edge() {
    let (_, w, h, px) = decode(0.0);
    for r in [5, h / 2, h - 5] {
        let c = band_centre(&px[r * w..(r + 1) * w]);
        assert!((c - 350.0).abs() < 8.0, "row {r}: band at {c:.1}, want 350");
    }
}

#[test]
fn phasing_measures_and_removes_slant() {
    // 300 ppm: uncorrected, the band would drift 300e-6 × 4000 samples
    // per line ≈ 1.2 samples/line ≈ 0.5 px/line → ~60 px over 120 lines.
    let (events, w, h, px) = decode(300.0);
    let phased = events.iter().find(|e| e["event"] == "phased").unwrap();
    let ppm = phased["slant_ppm"].as_f64().unwrap();
    assert!((ppm - 300.0).abs() < 40.0, "measured {ppm} ppm");
    let top = band_centre(&px[5 * w..6 * w]);
    let bottom = band_centre(&px[(h - 5) * w..(h - 4) * w]);
    assert!(
        (top - bottom).abs() < 10.0,
        "band drifts {top:.1} → {bottom:.1}"
    );
    assert!((top - 350.0).abs() < 12.0, "band at {top:.1}");
}

#[test]
fn noise_starts_no_chart() {
    let mut block = WefaxDemod::new(WefaxDemodParams::default()).unwrap();
    let mut x: u32 = 12345;
    let noise: Vec<f32> = (0..(FS as usize * 30))
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32) - 0.5
        })
        .collect();
    assert!(run(&mut block, &noise).is_empty());
}

/// Tuned in mid-chart: no start tone, no phasing — the decoder joins on
/// the line structure alone and paints at nominal timing.
#[test]
fn joins_a_chart_already_in_progress() {
    let full = transmission(0.0, 30.0, 120);
    // Skip the idle carrier, start tone and phasing: begin 10 lines into
    // the image.
    let skip = ((2.0 + 5.0 + 30.0) * FS + 10.0 * 4000.0) as usize;
    let mut block = WefaxDemod::new(WefaxDemodParams::default()).unwrap();
    let events = run(&mut block, &full[skip..]);
    let joined = events
        .iter()
        .find(|e| e["event"] == "joined")
        .expect("joined");
    assert_eq!(joined["joined"], true);
    let end = events
        .iter()
        .find(|e| e["event"] == "end")
        .expect("ended on the stop tone");
    assert!(end["lines"].as_u64().unwrap() > 80, "{end}");
}
