//! Probe: the usb preset's NR chain on weak HF SSB audio. Live, with the
//! neural stage on, a weak 20 m signal came out as exact digital zeros
//! (speaker, transcription and capture all silent).
//!
//! `NR_WAV=/tmp/x.wav cargo test -p ferrite-blocks --test
//! audio_nr_level_probe -- --ignored --nocapture`

mod common;

use common::{init_at, load_audio, pump_real_to_real};
use ferrite_blocks::registry;

#[test]
#[ignore = "diagnostic — needs NR_WAV (48 kHz mono)"]
fn usb_preset_nr_vs_input_level() {
    let Ok(path) = std::env::var("NR_WAV") else {
        return;
    };
    let (audio, rate) = load_audio(&path);
    let peak = audio.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-9);
    let usb = serde_json::json!({
        "sample_rate_hz": 48_000.0, "blanker_enable": true, "blanker_hold_ms": 0.5,
        "blanker_threshold_db": 15.0, "neural_attenuation_db": 24.0, "notch_delay": 16,
        "notch_enable": true, "notch_mu": 0.01, "notch_taps": 64, "spectral_block_size": 512,
        "spectral_enable": true, "spectral_floor": 0.1, "spectral_method": "mmse_lsa",
        "spectral_oversub": 2.0
    });
    let db = |x: &[f32]| {
        let p = x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64;
        10.0 * p.max(1e-30).log10()
    };
    for target_peak in [0.0016_f32, 0.01, 0.1, 0.5] {
        let x: Vec<f32> = audio.iter().map(|v| v / peak * target_peak).collect();
        let mut row = format!("in peak {target_peak:<7} ({:6.1} dBFS rms):", db(&x));
        for neural in [false, true] {
            let mut p = usb.clone();
            p["neural_enable"] = serde_json::json!(neural);
            let mut b = registry::find("AudioNrMono")
                .unwrap()
                .construct(&p)
                .unwrap();
            init_at(b.as_mut(), rate);
            let y = pump_real_to_real(b.as_mut(), &x);
            let tail = &y[y.len() / 2..];
            let zeros = tail.iter().filter(|v| **v == 0.0).count() as f64 / tail.len() as f64;
            row += &format!(
                "  neural {neural}: {:6.1} dBFS, {:3.0}% exact zeros",
                db(tail),
                zeros * 100.0
            );
        }
        println!("{row}");
    }
}

/// Does the NR chain's own behaviour depend on absolute level? Speech
/// (`SPEECH_WAV`, 48 kHz) + 300–3000 Hz noise at 10 dB SNR, scaled to
/// a weak (-72 dBFS) and a normal (-22 dBFS) level, through the usb
/// preset's NR; each output normalised and written to
/// `/tmp/nr_out_<level>_<neural>.wav` for the recogniser.
#[test]
#[ignore = "diagnostic — needs SPEECH_WAV"]
fn usb_nr_on_weak_vs_normal_speech() {
    let Ok(path) = std::env::var("SPEECH_WAV") else {
        return;
    };
    let (speech, rate) = load_audio(&path);
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    // Deterministic noise, crudely band-limited by a 2-pole band-pass.
    let mut seed = 12345u32;
    let mut noise: Vec<f32> = (0..speech.len())
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        })
        .collect();
    let (mut lp, mut hp_prev_in, mut hp) = (0.0f32, 0.0f32, 0.0f32);
    for v in &mut noise {
        lp += 0.33 * (*v - lp); // ~3 kHz low-pass at 48 kHz
        hp = 0.96 * (hp + lp - hp_prev_in); // ~300 Hz high-pass
        hp_prev_in = lp;
        *v = hp;
    }
    let (sr, nr) = (rms(&speech), rms(&noise));
    // TONE_DB adds a steady 1 kHz heterodyne (dB re speech) — what the
    // notch exists to remove.
    let tone_db: Option<f32> = std::env::var("TONE_DB").ok().and_then(|v| v.parse().ok());
    let mix: Vec<f32> = speech
        .iter()
        .zip(&noise)
        .enumerate()
        .map(|(i, (s, n))| {
            let t = tone_db.map_or(0.0, |db| {
                10f32.powf(db / 20.0)
                    * 1.414
                    * (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / rate as f32).sin()
            });
            s / sr + n / nr * 10f32.powf(-10.0 / 20.0) + t
        })
        .collect();
    let mr = rms(&mix);
    let usb = serde_json::json!({
        "sample_rate_hz": 48_000.0, "blanker_enable": true, "blanker_hold_ms": 0.5,
        "blanker_threshold_db": 15.0, "neural_attenuation_db": 24.0, "notch_delay": 16,
        "notch_enable": true, "notch_mu": 0.01, "notch_taps": 64, "spectral_block_size": 512,
        "spectral_enable": true, "spectral_floor": 0.1, "spectral_method": "mmse_lsa",
        "spectral_oversub": 2.0
    });
    let stages = std::env::var("STAGES").unwrap_or_default();
    for level_db in [-72.0f32, -22.0] {
        let g = 10f32.powf(level_db / 20.0) / mr;
        let x: Vec<f32> = mix.iter().map(|v| v * g).collect();
        for neural in [false, true] {
            let mut p = usb.clone();
            p["neural_enable"] = serde_json::json!(neural);
            // NR_SET=key=val,key=val overrides the usb params (numbers / bools).
            if let Ok(set) = std::env::var("NR_SET") {
                for kv in set.split(',').filter(|kv| !kv.is_empty()) {
                    let (k, v) = kv.split_once('=').unwrap();
                    p[k] = serde_json::from_str(v).unwrap_or(serde_json::json!(v));
                }
            }
            if let Ok(d) = std::env::var("NOTCH_DELAY") {
                p["notch_delay"] = serde_json::json!(d.parse::<u32>().unwrap());
            }
            // STAGES=only:<stage> keeps one stage on (none = all off).
            if let Some(only) = stages.strip_prefix("only:") {
                for k in [
                    "blanker_enable",
                    "notch_enable",
                    "spectral_enable",
                    "neural_enable",
                ] {
                    p[k] = serde_json::json!(k.starts_with(only));
                }
            }
            let mut b = registry::find("AudioNrMono")
                .unwrap()
                .construct(&p)
                .unwrap();
            init_at(b.as_mut(), rate);
            let y = pump_real_to_real(b.as_mut(), &x);
            let peak = y.iter().fold(0f32, |m, v| m.max(v.abs())).max(1e-30);
            let out = format!("/tmp/nr_out_{}_{neural}.wav", -level_db as i32);
            let mut w = std::io::BufWriter::new(std::fs::File::create(&out).unwrap());
            use std::io::Write;
            let data: Vec<u8> = y
                .iter()
                .flat_map(|v| (((v / peak) * 0.5 * 32767.0) as i16).to_le_bytes())
                .collect();
            let hdr = |w: &mut dyn Write| {
                w.write_all(b"RIFF").unwrap();
                w.write_all(&(36 + data.len() as u32).to_le_bytes())
                    .unwrap();
                w.write_all(b"WAVEfmt ").unwrap();
                w.write_all(&16u32.to_le_bytes()).unwrap();
                w.write_all(&1u16.to_le_bytes()).unwrap();
                w.write_all(&1u16.to_le_bytes()).unwrap();
                w.write_all(&48_000u32.to_le_bytes()).unwrap();
                w.write_all(&96_000u32.to_le_bytes()).unwrap();
                w.write_all(&2u16.to_le_bytes()).unwrap();
                w.write_all(&16u16.to_le_bytes()).unwrap();
                w.write_all(b"data").unwrap();
                w.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
            };
            hdr(&mut w);
            w.write_all(&data).unwrap();
            // Residual 1 kHz tone vs the rest, by Goertzel over the tail.
            let tail = &y[y.len() / 2..];
            let w = 2.0 * std::f32::consts::PI * 1_000.0 / rate as f32;
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, v) in tail.iter().enumerate() {
                re += v * (w * i as f32).cos();
                im += v * (w * i as f32).sin();
            }
            let tone_amp = 2.0 * (re * re + im * im).sqrt() / tail.len() as f32;
            println!(
                "input {level_db} dBFS, neural {neural}: out {:.1} dBFS, 1 kHz tone {:.1} dB re out → {out}",
                20.0 * rms(&y[y.len() / 4..]).max(1e-30).log10(),
                20.0 * (tone_amp / 1.414 / rms(tail).max(1e-30)).max(1e-30).log10()
            );
        }
    }
}
