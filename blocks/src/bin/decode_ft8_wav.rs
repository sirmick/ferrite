//! Decode slot-aligned mono audio without a daemon, receiver or IQ sidecar.
use anyhow::{bail, ensure, Context, Result};
use ferrite_blocks::wav::{parse_wav_header, WAVE_FORMAT_PCM};
use ferrite_ft8::{Monitor, MonitorConfig};
use std::io::{BufReader, Read};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let ft4 = first.as_deref() == Some(std::ffi::OsStr::new("--ft4"));
    let path = if ft4 { args.next() } else { first };
    let Some(path) = path.filter(|_| args.next().is_none()) else {
        bail!("usage: decode-ft8-wav [--ft4] FILE.wav (slot-aligned mono 12 kHz PCM16)");
    };
    let mut reader = BufReader::new(std::fs::File::open(path)?);
    let info = parse_wav_header(&mut reader)?;
    ensure!(
        info.channels == 1
            && info.format_tag == WAVE_FORMAT_PCM
            && info.bits_per_sample == 16
            && info.rate_hz == 12_000,
        "expected mono 12 kHz PCM16 audio. For stereo IQ use /api/decode with a JSON sidecar"
    );
    ensure!(
        info.data_len > 0 && info.data_len % 2 == 0,
        "empty or incomplete PCM16 audio"
    );
    let (cfg, samples) = if ft4 {
        (MonitorConfig::ft4_default(), 90_000)
    } else {
        (MonitorConfig::ft8_default(), 180_000)
    };
    let mut monitor = Monitor::new(&cfg).context("create monitor")?;
    let mut bytes = vec![0; samples * 2];
    let mut remaining = info.data_len as usize;
    let mut slot = 0;
    let mut count = 0;
    while remaining > 0 {
        let n = remaining.min(bytes.len());
        reader.read_exact(&mut bytes[..n])?;
        remaining -= n;
        let audio: Vec<_> = bytes[..n]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| f32::from(i16::from_le_bytes(*v)) / 32768.0)
            .collect();
        monitor.reset();
        for block in audio.chunks_exact(monitor.block_size()) {
            monitor.process_block(block).map_err(anyhow::Error::msg)?;
        }
        if monitor.blocks_filled() > 0 {
            for msg in monitor.decode_slot(40) {
                println!("slot {slot}  {:.1} Hz  {}", msg.freq_hz, msg.text);
                count += 1;
            }
        }
        slot += 1;
    }
    eprintln!("{slot} slot(s) read, {count} message(s)");
    Ok(())
}
