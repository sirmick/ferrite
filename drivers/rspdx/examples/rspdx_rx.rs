//! Capture IQ from an RSPdx with the open driver.
//!
//!   rspdx_rx --freq 100.3e6 --rate 2e6 --lna 0 --gr 40 --ant A --secs 2 --out cap.cs16
//!
//! Writes interleaved int16 I/Q (cs16) and prints throughput / loss stats.
//! `--step f1,f2,...` retunes through a list (one per --secs) to exercise
//! band changes while streaming.

use std::io::Write;
use std::time::{Duration, Instant};

use rspdx::{Antenna, Bandwidth, Config, FrontEnd, LoMode, RspDx};

fn arg<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger_init();
    let args: Vec<String> = std::env::args().collect();
    let ant = match arg(&args, "--ant", "A".to_string()).as_str() {
        "B" => Antenna::B,
        "C" => Antenna::C,
        _ => Antenna::A,
    };
    let cfg = Config {
        freq_hz: arg(&args, "--freq", 100.3e6),
        sample_rate_hz: arg(&args, "--rate", 2e6),
        lna_state: arg(&args, "--lna", 0),
        gr_db: arg(&args, "--gr", 40),
        hdr: args.iter().any(|a| a == "--hdr"),
        bandwidth: match arg(&args, "--bw", 0u32) {
            0 => None,
            200 => Some(Bandwidth::Khz200),
            300 => Some(Bandwidth::Khz300),
            600 => Some(Bandwidth::Khz600),
            1536 => Some(Bandwidth::Khz1536),
            5000 => Some(Bandwidth::Mhz5),
            6000 => Some(Bandwidth::Mhz6),
            7000 => Some(Bandwidth::Mhz7),
            _ => Some(Bandwidth::Mhz8),
        },
        front_end: FrontEnd {
            antenna: ant,
            fm_notch: args.iter().any(|a| a == "--fm-notch"),
            dab_notch: args.iter().any(|a| a == "--dab-notch"),
            bias_t: false,
        },
        lo_mode: match arg(&args, "--lo", "auto".to_string()).as_str() {
            "120" => LoMode::Mhz120,
            "144" => LoMode::Mhz144,
            "168" => LoMode::Mhz168,
            _ => LoMode::Auto,
        },
        ..Config::default()
    };
    let secs: f64 = arg(&args, "--secs", 2.0);
    let out_path: String = arg(&args, "--out", String::new());
    let steps: Vec<f64> = arg(&args, "--step", String::new())
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();

    let mut dev = RspDx::open(None)?;
    // Diagnostics: --vendor-out REQ[:VALUE[:INDEX]] (hex) before streaming.
    let vo: String = arg(&args, "--vendor-out", String::new());
    if !vo.is_empty() {
        let p: Vec<u16> = vo
            .split(':')
            .map(|x| u16::from_str_radix(x, 16).unwrap_or(0))
            .collect();
        let r = dev.raw_vendor_out(p[0] as u8, *p.get(1).unwrap_or(&0), *p.get(2).unwrap_or(&0));
        println!("vendor out {vo}: {r:?}");
        std::thread::sleep(Duration::from_millis(1500));
        if r.is_err() || args.iter().any(|a| a == "--reopen") {
            drop(dev);
            std::thread::sleep(Duration::from_millis(1500));
            dev = RspDx::open(None)?;
        }
    }
    println!("serial {} eeprom-id {:?}", dev.serial(), dev.eeprom_id()?);
    let mut rx = dev.start(cfg)?;
    println!(
        "streaming {:.3} MHz at {:.6} MS/s",
        cfg.freq_hz / 1e6,
        dev.actual_sample_rate() / 1e6
    );

    let mut out = if out_path.is_empty() {
        None
    } else {
        Some(std::io::BufWriter::new(std::fs::File::create(&out_path)?))
    };
    let mut buf = Vec::with_capacity(1 << 20);
    let mut total = 0usize;
    let mut lost = 0u64;
    let plan: Vec<f64> = if steps.is_empty() {
        vec![cfg.freq_hz]
    } else {
        steps
    };
    let t0 = Instant::now();
    // Device-counter rate over the steady state (after the first 0.5 s):
    // the true ADC rate, independent of primed buffers and start-up.
    let mut meter: Option<(Instant, u32)> = None;
    let mut meter_last: Option<(Instant, u32)> = None;
    for (i, &f) in plan.iter().enumerate() {
        if i > 0 {
            // Same marker format as the rspdx-re probe, so captures slice alike.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs_f64();
            println!("MARK {now:.6} freq {f}");
            dev.set_frequency(f)?;
        }
        let seg_start = Instant::now();
        while seg_start.elapsed().as_secs_f64() < secs {
            buf.clear();
            let b = rx.read(&mut buf, Duration::from_secs(1))?;
            total += b.samples;
            lost += b.lost;
            if t0.elapsed().as_secs_f64() > 0.5 {
                let now = (Instant::now(), b.first_sample);
                meter.get_or_insert(now);
                meter_last = Some(now);
            }
            if let Some(w) = out.as_mut() {
                let bytes: Vec<u8> = buf.iter().flat_map(|s| s.to_le_bytes()).collect();
                w.write_all(&bytes)?;
            }
        }
    }
    let el = t0.elapsed().as_secs_f64();
    dev.stop()?;
    if let (Some((ta, sa)), Some((tb, sb))) = (meter, meter_last) {
        let dt = tb.duration_since(ta).as_secs_f64();
        if dt > 0.2 {
            println!(
                "device counter rate {:.4} MS/s",
                f64::from(sb.wrapping_sub(sa)) / dt / 1e6
            );
        }
    }
    println!(
        "got {total} samples in {el:.2}s = {:.4} MS/s, lost {lost}, transfer errors {}",
        total as f64 / el / 1e6,
        dev.stats()
            .transfer_errors
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    Ok(())
}

fn env_logger_init() {
    struct L;
    impl log::Log for L {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::max_level()
        }
        fn log(&self, r: &log::Record) {
            eprintln!("[{}] {}", r.level(), r.args());
        }
        fn flush(&self) {}
    }
    static LOGGER: L = L;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(if std::env::var_os("RSPDX_TRACE").is_some() {
        log::LevelFilter::Trace
    } else {
        log::LevelFilter::Info
    });
}
