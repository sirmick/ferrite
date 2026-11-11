//! Per-call transcripts for trunk following: every clear call the
//! follower records (`trunk` `end` with a WAV `path`) is sent whole to
//! the ASR sidecar's offline model (NVIDIA Parakeet TDT, see
//! tools/sherpa-asr/server.py), and its text lands in the `trunk_text`
//! store kind — the Trunk transcript pane, MCP `decodes`, the AI.
//!
//! Calls are independent recordings, so overlapping calls just run side
//! by side: [`JOBS`] at once, the rest queued (oldest dropped past
//! [`QUEUE_CAP`]). A sidecar without the offline model answers with an
//! error and the call is skipped (logged once). `trunk_text` is its own
//! kind so the transcript history outlives the `trunk` log's reset on
//! re-entering the mode.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio_tungstenite::tungstenite::Message;

use crate::decoder_store::{DecoderStore, DeltaOp};

/// The store kind transcripts land in.
pub const KIND: &str = "trunk_text";
/// Calls transcribed at once.
const JOBS: usize = 2;
/// Calls waiting past this drop the oldest.
const QUEUE_CAP: usize = 200;
/// Per-call ceiling on the sidecar round trip.
const TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const DEFAULT_URL: &str = "ws://127.0.0.1:10003";

/// One recorded call to transcribe: its `end` record and when it ended.
#[derive(Debug, Clone)]
struct Job {
    end: Value,
    ended_ms: u64,
}

/// A clear, recorded call's `end` record → a job (`None` for anything else).
fn job_for(data: &Value, at_ms: u64) -> Option<Job> {
    let clear = data["t"] == "trunk"
        && data["event"] == "end"
        && data["voice"] == "clear"
        && data["path"].as_str().is_some_and(|p| p.ends_with(".wav"));
    clear.then(|| Job {
        end: data.clone(),
        ended_ms: at_ms,
    })
}

/// The `trunk_text` record for a call and the sidecar's reply.
fn transcript_record(job: &Job, reply: &Value) -> Value {
    let e = &job.end;
    let path = e["path"].as_str().unwrap_or("");
    let file = path.rsplit('/').next().unwrap_or(path);
    // `<start ms>-tg<TG>.wav`
    let started_ms = file.split('-').next().and_then(|s| s.parse::<u64>().ok());
    let mut r = json!({
        "t": "trunk_text",
        "file": file,
        "tg": e["tg"],
        "src": e["src"],
        "freq_hz": e["freq_hz"],
        "slot": e["slot"],
        "duration_s": e["duration_s"],
        "voiced_s": e["voiced_s"],
        "started_ms": started_ms,
        "ended_ms": job.ended_ms,
        "text": reply["text"].as_str().unwrap_or("").trim(),
        "segments": reply["segments"].clone(),
        "model": "parakeet-tdt-0.6b-v2",
    });
    for k in [
        "tg_name",
        "tg_desc",
        "tg_tag",
        "tg_group",
        "tier",
        "lockout",
        "emergency",
    ] {
        if !e[k].is_null() {
            r[k] = e[k].clone();
        }
    }
    r
}

/// The 16-bit PCM WAV's samples as f32, and its rate.
pub(crate) fn read_wav(bytes: &[u8]) -> Option<(Vec<f32>, u32)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut rate, mut bits, mut i) = (0u32, 0u16, 12usize);
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        let body = i + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().ok()?);
            bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().ok()?);
        } else if id == b"data" {
            if bits != 16 || rate == 0 {
                return None;
            }
            let end = (body + len).min(bytes.len());
            let pcm = bytes[body..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32_768.0)
                .collect();
            return Some((pcm, rate));
        }
        i = body + len + (len & 1);
    }
    None
}

/// One round trip to the sidecar's offline mode (`model`: `parakeet`,
/// or `whisper` for multilingual language ID + native text).
pub(crate) async fn transcribe(
    url: &str,
    pcm: &[f32],
    rate: u32,
    model: &str,
) -> anyhow::Result<Value> {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await?;
    ws.send(Message::Text(
        json!({"offline": true, "sample_rate": rate, "model": model}).to_string(),
    ))
    .await?;
    for chunk in pcm.chunks(8_000) {
        let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
        ws.send(Message::Binary(bytes)).await?;
    }
    ws.send(Message::Text(json!({"end": true}).to_string()))
        .await?;
    while let Some(msg) = ws.next().await {
        if let Message::Text(t) = msg? {
            let v: Value = serde_json::from_str(&t)?;
            if v["offline"] == true {
                let _ = ws.close(None).await;
                if let Some(err) = v["error"].as_str() {
                    anyhow::bail!("{err}");
                }
                return Ok(v);
            }
        }
    }
    anyhow::bail!("sidecar closed without a reply")
}

/// Watch the store for recorded clear calls and transcribe them.
pub fn spawn(store: Arc<DecoderStore>) {
    let url = std::env::var("FERRITE_SHERPA_ASR_URL").unwrap_or_else(|_| DEFAULT_URL.into());
    let queue: Arc<Mutex<VecDeque<Job>>> = Arc::new(Mutex::new(VecDeque::new()));
    let wake = Arc::new(Notify::new());
    let gate = Arc::new(Semaphore::new(JOBS));
    let warned = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // Feed: `trunk` end records → the queue.
    let mut rx = store.subscribe();
    let (q, w) = (queue.clone(), wake.clone());
    tokio::spawn(async move {
        loop {
            let delta = match rx.recv().await {
                Ok(d) => d,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(missed = n, "call transcripts: store deltas lagged");
                    continue;
                }
                Err(_) => return,
            };
            if delta.kind != "trunk" {
                continue;
            }
            let DeltaOp::Add { record } = &delta.op else {
                continue;
            };
            if let Some(job) = job_for(&record.data, record.at_ms) {
                let mut g = q.lock().await;
                if g.len() >= QUEUE_CAP {
                    g.pop_front();
                }
                g.push_back(job);
                drop(g);
                w.notify_one();
            }
        }
    });

    // Drain: up to JOBS calls at once.
    tokio::spawn(async move {
        loop {
            let job = loop {
                if let Some(j) = queue.lock().await.pop_front() {
                    break j;
                }
                wake.notified().await;
            };
            let permit = gate.clone().acquire_owned().await;
            let (store, url, warned) = (store.clone(), url.clone(), warned.clone());
            tokio::spawn(async move {
                let _permit = permit;
                let path = job.end["path"].as_str().unwrap_or("").to_string();
                let Some((pcm, rate)) =
                    tokio::fs::read(&path).await.ok().and_then(|b| read_wav(&b))
                else {
                    tracing::debug!(path, "call transcripts: unreadable WAV");
                    return;
                };
                match tokio::time::timeout(TIMEOUT, transcribe(&url, &pcm, rate, "parakeet")).await
                {
                    Ok(Ok(reply)) => {
                        let rec = transcript_record(&job, &reply);
                        tracing::info!(target: "decoder::trunk_text", tg = %rec["tg"], text = %rec["text"], "call transcribed");
                        store.apply(KIND, rec);
                    }
                    Ok(Err(e)) => {
                        if !warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            tracing::warn!(error = %e, url, "call transcripts unavailable (is the sidecar's offline model loaded?)");
                        }
                    }
                    Err(_) => tracing::warn!(path, "call transcript timed out"),
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recorded_clear_calls_are_transcribed() {
        let end = json!({"t":"trunk","event":"end","tg":2451,"voice":"clear","path":"/c/1794366987805-tg2451.wav","tg_name":"SJFD Dispatch","tier":1});
        assert!(job_for(&end, 5).is_some());
        for bad in [
            json!({"t":"trunk","event":"end","tg":1551,"voice":"encrypted"}),
            json!({"t":"trunk","event":"end","tg":4772,"voice":"unverified","path":"/c/x.wav"}),
            json!({"t":"trunk","event":"call","tg":2451,"voice":"clear","path":"/c/x.wav"}),
            json!({"t":"dsd","event":"end","voice":"clear","path":"/c/x.wav"}),
        ] {
            assert!(job_for(&bad, 5).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_record_carries_the_call_its_names_and_the_text() {
        let end = json!({"t":"trunk","event":"end","tg":2451,"voice":"clear","path":"/c/1794366987805-tg2451.wav","tg_name":"SJFD Dispatch","tg_group":"San Jose Fire","tier":1,"duration_s":11.1});
        let job = job_for(&end, 1_794_366_999_000).unwrap();
        let r = transcript_record(
            &job,
            &json!({"text":" Engine 8, Santa Clara County fire. ","segments":[{"t0":0.2,"t1":1.9,"text":"Engine 8, Santa Clara County fire."}]}),
        );
        assert_eq!(r["file"], "1794366987805-tg2451.wav");
        assert_eq!(r["started_ms"], 1_794_366_987_805_u64);
        assert_eq!(r["ended_ms"], 1_794_366_999_000_u64);
        assert_eq!(r["text"], "Engine 8, Santa Clara County fire.");
        assert_eq!(r["tg_name"], "SJFD Dispatch");
        assert_eq!(r["tier"], 1);
        assert!(r.get("lockout").is_none());
    }

    #[test]
    fn reads_the_followers_call_wavs() {
        let pcm: Vec<i16> = vec![0, 16_384, -16_384, 32_767];
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + 8u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&8_000u32.to_le_bytes());
        b.extend_from_slice(&16_000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&8u32.to_le_bytes());
        for s in &pcm {
            b.extend_from_slice(&s.to_le_bytes());
        }
        let (x, rate) = read_wav(&b).unwrap();
        assert_eq!(rate, 8_000);
        assert_eq!(x.len(), 4);
        assert!((x[1] - 0.5).abs() < 1e-4);
        assert!(read_wav(b"not a wav").is_none());
    }
}
