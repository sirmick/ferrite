//! `POST /api/decode` — run a decoder preset over recorded IQ instead of
//! the live radio: a kept snapshot (`snapshot`, from `snapshot` /
//! `inspect`) or a capture file (`path`, a `.cf32` with its sidecar
//! JSON). Capture once, then try several decoders on the same seconds
//! without retuning or waiting for the next transmission — and a hunt
//! becomes reproducible.
//!
//! It builds a second, short-lived runtime (`FileIqSource` → the
//! preset's chain, every block node-side, no audio) in a blocking task,
//! collects what the decoders emit, and reports their health like
//! `listen`. The live pipeline is untouched.
//!
//! Two kinds of decoder need more than a second runtime:
//!
//! - UTC-slot decoders (FT8 / FT4 / WSPR) cut slots from the recording's
//!   own timeline — its sidecar `start_unix_ms` plus samples played —
//!   because the file plays faster than real time.
//! - fldigi modems share process-global state (`progdefaults`, the
//!   active-modem bridge) with any live fldigi block, so their run goes
//!   to a child `ferrited --offline-decode`, a separate address space.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use ferrite_blocks::event_store::{DecoderSink, EventStore};
use ferrite_blocks::file_source::FileIqSource;
use ferrite_runtime::{
    apply_profile, compose_source, inject_voice_transcribe, split_for_environment, AudioSplit,
    Environment, FlowgraphDoc, InventorySpecRegistry, Profile, Runtime, SourceConfig,
    DEFAULT_FRAMES_HINT,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::app_state::AppState;
use crate::error::AppError;

/// fldigi modems: process-global state, so they decode in a child
/// process (see the module docs).
const FLDIGI_BLOCKS: &[&str] = &[
    "FldigiAuto",
    "ContestiaDemod",
    "CwDemod",
    "DominoexDemod",
    "Mt63Demod",
    "NavtexDemod",
    "OliviaDemod",
    "Psk31Demod",
    "RttyDemod",
    "ThrobDemod",
];
/// How fast the file plays, × real time (subprocess helpers like dsd-fme
/// read a bounded socket buffer; faster drops input).
const DEFAULT_SPEED: f64 = 4.0;
/// Keep ticking this long after the file ends so asynchronous helpers
/// (dsd-fme over TCP) finish what they were given.
const DRAIN_AFTER_EOF: Duration = Duration::from_millis(1_500);
/// … and the speech recogniser its last segment (the sidecar endpoints
/// on trailing silence).
const DRAIN_AFTER_EOF_TRANSCRIBE: Duration = Duration::from_secs(5);
/// Hard ceiling on one offline run.
const MAX_RUN: Duration = Duration::from_secs(120);
/// Records returned per kind — per kind, so a chatty one (`rssi` at
/// 20/s) can't push a decoder's few records out of the reply.
const MAX_RECORDS: usize = 50;
/// Where `capture iq` writes by default.
const CAPTURE_TMP: &str = "/tmp/ferrite-captures";
/// Decoders that cut UTC slots, and need the recording's start time.
const SLOT_BLOCKS: &[&str] = &["Ft8Demod", "WsprDemod"];
/// The per-mode proof captures (`tests/modes/<slug>/`), relative to the
/// working directory like `./samples`; `FERRITE_PROOFS_DIR` overrides.
const PROOFS_DIR: &str = "./tests/modes";

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DecodeReq {
    /// A kept snapshot id (`snap-…`).
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Or a `.cf32` capture (its sidecar `.json` gives rate + centre),
    /// under the captures directory, the proofs dir (`tests/modes`) or
    /// /tmp/ferrite-captures.
    #[serde(default)]
    pub path: Option<String>,
    /// Decoder preset slug (`dsd-fme`, `dmr`, `rtl433-433`, `pager`, …).
    pub preset: String,
    /// Channel to decode, Hz (default: the recording's centre).
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Playback speed × real time (default 4, 1–50).
    #[serde(default)]
    pub speed: Option<f64>,
    /// Replace private message bodies (pager) in the reply.
    #[serde(default)]
    pub redact: bool,
    /// Keep the audio chain and transcribe it (node-side sherpa, as
    /// `transcribe on --placement node`) — `transcribe` records come back
    /// like any decode. The proof for a voice channel (am, nbfm, usb, nwr).
    #[serde(default)]
    pub transcribe: bool,
}

/// Collects what the offline graph's `EventStore`s emit.
#[derive(Default)]
struct Collector(Mutex<Vec<(String, Value)>>);

impl DecoderSink for Collector {
    fn emit(&self, kind: &str, mut data: Value) {
        crate::decoder_store::annotate_speech(kind, &mut data);
        if let Ok(mut v) = self.0.lock() {
            v.push((kind.to_string(), data));
        }
    }
    fn reset(&self, _kind: &str) {}
}

/// Recording to play: path, centre, rate.
struct Recording {
    label: String,
    path: PathBuf,
    center_hz: f64,
    rate_hz: f64,
    /// Unix ms of the first sample, when known.
    start_ms: Option<f64>,
}

fn allowed_roots(state: &AppState) -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from(CAPTURE_TMP),
        std::env::var_os("FERRITE_PROOFS_DIR")
            .map_or_else(|| PathBuf::from(PROOFS_DIR), PathBuf::from),
    ];
    if let Some(d) = state.captures_dir() {
        roots.push(d.to_path_buf());
    }
    roots
        .into_iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect()
}

/// `(centre, rate, start)` from the capture's sidecar. The start falls
/// back to the `iq-<unix_ms>-…` stem `capture iq` names files with.
fn read_sidecar(path: &Path) -> Option<(f64, f64, Option<f64>)> {
    // Captures write `foo.json`; the curated `samples/` tree uses
    // `foo.cf32.json` / `foo.wav.json`. Accept either.
    let mut long = path.as_os_str().to_owned();
    long.push(".json");
    let text = std::fs::read_to_string(path.with_extension("json"))
        .or_else(|_| std::fs::read_to_string(PathBuf::from(long)))
        .ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let side = v.get("sidecar").unwrap_or(&v);
    let start = side
        .get("start_unix_ms")
        .and_then(Value::as_f64)
        .or_else(|| {
            let stem = path.file_stem()?.to_str()?;
            stem.strip_prefix("iq-")?.split('-').next()?.parse().ok()
        });
    Some((
        side.get("center_freq_hz")?.as_f64()?,
        side.get("sample_rate_hz")?.as_f64()?,
        start,
    ))
}

fn replay_metadata(path: &Path, slotted: bool) -> Result<(f64, f64, Option<f64>), String> {
    let mut issues = Vec::new();
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
    {
        let wav = std::fs::File::open(path)
            .map_err(anyhow::Error::from)
            .and_then(|mut f| ferrite_blocks::wav::parse_wav_header(&mut f));
        match wav {
            Ok(w) if w.channels == 2 && w.bits_per_sample == 16 && w.format_tag == ferrite_blocks::wav::WAVE_FORMAT_PCM => {}
            Ok(_) => issues.push("WAV must be stereo PCM16 IQ (left I, right Q). For mono 12 kHz FT audio use decode-ft8-wav".to_string()),
            Err(e) => issues.push(format!("WAV header: {e:#}")),
        }
    }
    let metadata = read_sidecar(path);
    if metadata.is_none() {
        issues.push("Provide a sibling .json with center_freq_hz and sample_rate_hz".into());
    }
    if slotted && metadata.and_then(|m| m.2).is_none() {
        issues.push("UTC slots require start_unix_ms in the recording metadata".into());
    }
    if !issues.is_empty() {
        return Err(issues.join(". "));
    }
    metadata.ok_or_else(|| "missing recording metadata".into())
}

async fn recording(
    state: &AppState,
    req: &DecodeReq,
    slotted: bool,
) -> Result<Recording, AppError> {
    if let Some(id) = &req.snapshot {
        let (info, path) = state.snapshot_for(Some(id), None).await?;
        return Ok(Recording {
            label: id.clone(),
            path,
            center_hz: info.center_hz,
            rate_hz: info.rate_hz,
            #[allow(clippy::cast_precision_loss)]
            start_ms: Some(info.start_ms as f64),
        });
    }
    let Some(p) = &req.path else {
        return Err(AppError::bad_request(
            "DECODE_REJECTED",
            "give `snapshot` (an id from snapshot / inspect) or `path` (a .cf32 capture)",
        ));
    };
    let path = std::fs::canonicalize(p)
        .map_err(|e| AppError::not_found("DECODE_NO_FILE", format!("{p}: {e}")))?;
    if !allowed_roots(state).iter().any(|r| path.starts_with(r)) {
        return Err(AppError::bad_request(
            "DECODE_REJECTED",
            "path must be under the captures directory, tests/modes or /tmp/ferrite-captures",
        ));
    }
    let (center_hz, rate_hz, start_ms) =
        replay_metadata(&path, slotted).map_err(|e| AppError::bad_request("DECODE_REJECTED", e))?;
    Ok(Recording {
        label: path.display().to_string(),
        path,
        center_hz,
        rate_hz,
        start_ms,
    })
}

/// The preset recomposed to play `rec` with every block node-side, no
/// audio, its channelizers aimed at `freq_hz`.
fn offline_doc(
    preset: &FlowgraphDoc,
    rec: &Recording,
    freq_hz: f64,
    transcribe: bool,
) -> Result<FlowgraphDoc, String> {
    let source = SourceConfig {
        type_name: "FileIqSource".into(),
        params: json!({
            "path": rec.path,
            "rate_hz_hint": rec.rate_hz,
            "center_freq_hz": rec.center_hz,
            "loop_playback": false,
        }),
    };
    let mut doc = compose_source(preset, &source).map_err(|e| format!("compose: {e}"))?;
    // A multi-channel preset (ais) keeps its members' spacing around
    // `freq_hz`, exactly as a live tune does.
    let shifts: std::collections::HashMap<String, f64> =
        crate::source_policy::ChanGroup::from_doc(&doc)
            .map(|g| {
                g.shifts_for_anchor(freq_hz - rec.center_hz)
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default();
    for decl in doc.blocks.values_mut() {
        if SLOT_BLOCKS.contains(&decl.type_name.as_str()) {
            let start = rec.start_ms.ok_or_else(|| {
                format!(
                    "{} cuts UTC slots and the recording has no start time (sidecar `start_unix_ms`)",
                    decl.type_name
                )
            })?;
            let mut p = match decl.params.take() {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            };
            p.insert("clock_start_unix_ms".into(), json!(start));
            decl.params = Some(Value::Object(p));
        }
    }
    for (id, decl) in &mut doc.blocks {
        if decl.type_name == "Channelizer" {
            let mut p = match decl.params.take() {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            };
            let shift = shifts.get(id).copied().unwrap_or(freq_hz - rec.center_hz);
            p.insert("freq_shift_hz".into(), json!(shift));
            p.insert("input_rate_hz".into(), json!(rec.rate_hz));
            decl.params = Some(Value::Object(p));
        }
    }
    // Audio stays only to feed the transcriber; `Server` puts the whole
    // chain node-side, so the tap is the sherpa one.
    let profile = Profile {
        audio: transcribe,
        transcribe,
        audio_split: AudioSplit::Server,
    };
    apply_profile(&mut doc, &profile, &InventorySpecRegistry);
    inject_voice_transcribe(&mut doc, &profile);
    split_for_environment(&doc, Environment::Node, &InventorySpecRegistry)
        .map_err(|e| format!("env_split: {e}"))
}

/// `(kind or block id, JSON)` pairs.
type Tagged = Vec<(String, Value)>;

/// What one offline run produced.
#[derive(Serialize, Deserialize)]
struct OfflineRun {
    /// `(kind, data)` per emitted record.
    records: Tagged,
    /// `(block id, health)` at the end.
    health: Tagged,
    /// Seconds of recording played.
    secs: f64,
}

/// Play the file through `doc`; returns the emitted records and the
/// final flowdiag health per block.
fn run_offline(
    doc: &FlowgraphDoc,
    rate_hz: f64,
    speed: f64,
    drain: Duration,
) -> anyhow::Result<OfflineRun> {
    let mut rt = Runtime::load_doc(
        doc,
        Environment::Node,
        DEFAULT_FRAMES_HINT,
        Duration::from_millis(10),
    )?;
    let sink = Arc::new(Collector::default());
    let store_ids: Vec<String> = doc
        .blocks
        .iter()
        .filter(|(_, d)| d.type_name == "EventStore")
        .map(|(id, _)| id.clone())
        .collect();
    for id in &store_ids {
        if let Some(es) = rt.block_typed::<EventStore>(id) {
            es.attach_store(Arc::clone(&sink) as Arc<dyn DecoderSink>);
        }
    }
    rt.init()?;
    rt.start()?;
    let t0 = Instant::now();
    let mut eof_at: Option<Instant> = None;
    let src_samples = |rt: &Runtime| -> u64 {
        rt.diag_snapshot()
            .blocks
            .iter()
            .find(|b| b.id == ferrite_runtime::SOURCE_ID)
            .and_then(|b| b.outputs.first())
            .map_or(0, |p| p.samples_cum)
    };
    loop {
        rt.tick()?;
        let eof = rt
            .block_typed::<FileIqSource>(ferrite_runtime::SOURCE_ID)
            .is_none_or(|s| s.is_eof());
        if eof && eof_at.is_none() {
            eof_at = Some(Instant::now());
        }
        if eof_at.is_some_and(|t| t.elapsed() >= drain) || t0.elapsed() >= MAX_RUN {
            break;
        }
        // Pace to `speed` × real time.
        #[allow(clippy::cast_precision_loss)]
        let played = src_samples(&rt) as f64 / rate_hz;
        let due = Duration::from_secs_f64(played / speed);
        if let Some(wait) = due.checked_sub(t0.elapsed()) {
            std::thread::sleep(wait.min(Duration::from_millis(50)));
        } else if eof_at.is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let secs = src_samples(&rt) as f64 / rate_hz;
    let health = rt
        .diag_snapshot()
        .blocks
        .into_iter()
        .filter_map(|b| {
            let mut h = b.health?;
            h["type"] = json!(b.type_name);
            Some((b.id, h))
        })
        .collect();
    let _ = rt.stop();
    let records = std::mem::take(
        &mut *sink
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    Ok(OfflineRun {
        records,
        health,
        secs,
    })
}

/// The reply's records — the first [`MAX_RECORDS`] of each kind — and,
/// for character-stream decoders (fldigi: one record per character), the
/// whole decoded text joined per kind, which is what proves the decode.
fn shown_records(records: &Tagged) -> (Vec<Value>, Map<String, Value>) {
    let mut per_kind: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut shown = Vec::new();
    let mut text: Map<String, Value> = Map::new();
    for (k, d) in records {
        let n = per_kind.entry(k.as_str()).or_default();
        if *n < MAX_RECORDS {
            shown.push(json!({ "kind": k, "data": d }));
        }
        *n += 1;
        if k == "fldigi" || k == "cw" {
            if let Some(t) = d.get("text").and_then(Value::as_str) {
                let joined = text.entry(k.clone()).or_insert_with(|| json!(""));
                if let Value::String(s) = joined {
                    s.push_str(t);
                }
            }
        }
    }
    (shown, text)
}

/// One offline run, as handed to a child `ferrited --offline-decode`.
#[derive(Serialize, Deserialize)]
struct ChildJob {
    doc: FlowgraphDoc,
    rate_hz: f64,
    speed: f64,
    drain_ms: u64,
}

/// Where a child writes its [`OfflineRun`] for job file `job`.
fn child_out(job: &Path) -> PathBuf {
    job.with_extension("out.json")
}

/// `ferrited --offline-decode <job.json>`: run the job, write the result
/// beside it. The parent owns both files.
pub fn offline_decode_main(job: &Path) -> anyhow::Result<()> {
    let j: ChildJob = serde_json::from_slice(&std::fs::read(job)?)?;
    let run = run_offline(
        &j.doc,
        j.rate_hz,
        j.speed,
        Duration::from_millis(j.drain_ms),
    )?;
    std::fs::write(child_out(job), serde_json::to_vec(&run)?)?;
    Ok(())
}

/// Run `doc` in a child process — for decoders whose process-global
/// state would collide with the live receiver's. `FERRITE_OFFLINE_EXE`
/// names the binary when this isn't `ferrited` itself (test harnesses).
async fn run_in_child(
    doc: FlowgraphDoc,
    rate_hz: f64,
    speed: f64,
    drain: Duration,
) -> anyhow::Result<OfflineRun> {
    use anyhow::Context as _;
    let exe = match std::env::var_os("FERRITE_OFFLINE_EXE") {
        Some(p) => PathBuf::from(p),
        None => std::env::current_exe().context("locating ferrited")?,
    };
    // Multiple trials of the same snapshot can start in one millisecond.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let job = std::env::temp_dir().join(format!(
        "ferrite-decode-{}-{}-{}.json",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        std::process::id(),
        crate::capture::now_ms()
    ));
    let out = child_out(&job);
    tokio::fs::write(
        &job,
        serde_json::to_vec(&ChildJob {
            doc,
            rate_hz,
            speed,
            #[allow(clippy::cast_possible_truncation)]
            drain_ms: drain.as_millis() as u64,
        })?,
    )
    .await?;
    let status = tokio::time::timeout(
        MAX_RUN + Duration::from_secs(30),
        tokio::process::Command::new(&exe)
            .arg("--offline-decode")
            .arg(&job)
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .status(),
    )
    .await;
    let result = async {
        let status = status
            .context("offline decode child timed out")?
            .with_context(|| format!("spawning {}", exe.display()))?;
        anyhow::ensure!(status.success(), "offline decode child exited {status}");
        Ok(serde_json::from_slice(&tokio::fs::read(&out).await?)?)
    }
    .await;
    let _ = tokio::fs::remove_file(&job).await;
    let _ = tokio::fs::remove_file(&out).await;
    result
}

/// `POST /api/decode`.
pub async fn post_decode(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DecodeReq>,
) -> Result<Json<Value>, AppError> {
    let by = headers
        .get("x-ferrite-via")
        .and_then(|v| v.to_str().ok())
        .map_or_else(|| "ui".to_string(), str::to_string);
    let raw = state
        .read_preset_doc(&req.preset)
        .await
        .map_err(|e| AppError::not_found("DECODE_NO_PRESET", format!("{e:#}")))?;
    let preset: FlowgraphDoc = serde_json::from_value(raw)
        .map_err(|e| AppError::bad_request("DECODE_REJECTED", format!("preset: {e}")))?;
    if ferrite_runtime::wants_stepped(&preset) {
        return Err(AppError::bad_request(
            "DECODE_REJECTED",
            "that's the spectrum analyzer, not a decoder",
        ));
    }
    let slotted = preset
        .blocks
        .values()
        .any(|b| SLOT_BLOCKS.contains(&b.type_name.as_str()));
    let rec = recording(&state, &req, slotted).await?;
    let in_child = preset
        .blocks
        .values()
        .any(|b| FLDIGI_BLOCKS.contains(&b.type_name.as_str()));
    let freq_hz = req.freq_hz.unwrap_or(rec.center_hz);
    if (freq_hz - rec.center_hz).abs() > rec.rate_hz / 2.0 {
        return Err(AppError::bad_request(
            "DECODE_REJECTED",
            format!(
                "{:.4} MHz is outside the recording ({:.4} MHz ± {:.0} kHz)",
                freq_hz / 1e6,
                rec.center_hz / 1e6,
                rec.rate_hz / 2e3
            ),
        ));
    }
    let drain = if req.transcribe {
        DRAIN_AFTER_EOF_TRANSCRIBE
    } else {
        DRAIN_AFTER_EOF
    };
    let mut doc = offline_doc(&preset, &rec, freq_hz, req.transcribe)
        .map_err(|e| AppError::bad_request("DECODE_REJECTED", e))?;
    crate::images::set_image_dirs(&mut doc, &state);
    let speed = req.speed.unwrap_or(DEFAULT_SPEED).clamp(1.0, 50.0);
    let rate = rec.rate_hz;
    let OfflineRun {
        records,
        health,
        secs,
    } = if in_child {
        run_in_child(doc, rate, speed, drain).await
    } else {
        tokio::task::spawn_blocking(move || run_offline(&doc, rate, speed, drain))
            .await
            .map_err(|e| AppError::internal("DECODE_FAILED", format!("{e}")))?
    }
    .map_err(|e| AppError::internal("DECODE_FAILED", format!("{e:#}")))?;
    let mut by_kind = Map::new();
    for (k, _) in &records {
        let n = by_kind.get(k).and_then(Value::as_u64).unwrap_or(0);
        by_kind.insert(k.clone(), json!(n + 1));
    }
    let total = records.len();
    let health: Map<String, Value> = health
        .into_iter()
        .map(|(id, h)| (id, crate::listen_api::health_delta(None, &h)))
        .collect();
    let mut lines = vec![if total > 0 {
        format!(
            "{total} record(s) from {secs:.1} s of {}: {}",
            rec.label,
            by_kind
                .iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else {
        format!("nothing decoded from {secs:.1} s of {}", rec.label)
    }];
    lines.extend(
        health
            .iter()
            .filter_map(|(id, h)| crate::listen_api::decoder_verdict(id, h, secs)),
    );
    let verdict = lines.join("\n");
    let (mut shown, text) = shown_records(&records);
    crate::decoder_store::redact_records(&mut shown, req.redact);
    let out = json!({
        "recording": rec.label,
        "preset": req.preset,
        "freq_hz": freq_hz,
        "center_hz": rec.center_hz,
        "rate_hz": rec.rate_hz,
        "secs": secs,
        "decodes": { "count": total, "by_kind": by_kind, "records": shown, "text": text },
        "health": health,
        "verdict": verdict,
    });
    state.decoder_store().apply(
        "analysis",
        json!({
            "id": format!("decode-{}", crate::capture::now_ms()),
            "tool": "decode",
            "by": by,
            "params": { "recording": out["recording"], "preset": req.preset, "freq_hz": freq_hz },
            "result": { "decodes": total, "by_kind": out["decodes"]["by_kind"] },
            "text": verdict,
        }),
    );
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dtmf_preset_decodes_narrow_fm_in_order() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("tones.cf32");
        let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
        let mut phase = 0.0_f64;
        let rate = 50_000.0;
        let tau = std::f64::consts::TAU;
        // Four independent row/column pairs with release gaps, plus a
        // lone tone that must never become a digit.
        for (row, col) in [
            (697., 1209.),
            (770., 1336.),
            (852., 1477.),
            (941., 1477.),
            (770., 0.),
        ] {
            for i in 0..20_000 {
                let t = f64::from(i) / rate;
                if (0.08..0.32).contains(&t) {
                    phase += tau * 1350.0 * ((tau * row * t).sin() + (tau * col * t).sin()) / rate;
                }
                #[allow(clippy::cast_possible_truncation)]
                for sample in [phase.cos() as f32, phase.sin() as f32] {
                    file.write_all(&sample.to_le_bytes()).unwrap();
                }
            }
        }
        file.flush().unwrap();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../flowgraphs");
        let preset = crate::app_state::resolve_preset_doc(&dir, "dtmf").unwrap();
        let rec = Recording {
            path,
            label: "synthetic FM".into(),
            center_hz: 146_000_000.0,
            rate_hz: rate,
            start_ms: None,
        };
        let doc = offline_doc(&preset, &rec, rec.center_hz, false).unwrap();
        let run = run_offline(&doc, rate, 20.0, DRAIN_AFTER_EOF).unwrap();
        let digits: String = run
            .records
            .iter()
            .filter(|(k, _)| k == "dtmf")
            .map(|(_, v)| {
                assert!((200..=275).contains(&v["duration_ms"].as_u64().unwrap()));
                v["digit"].as_str().unwrap()
            })
            .collect();
        assert_eq!(digits, "159#");
    }

    /// The shipped dsd-fme preset recomposed for a recording: the file
    /// source stands in for the radio, the channelizer is aimed at the
    /// requested channel, and the audio chain is gone.
    #[test]
    fn offline_doc_plays_the_file_through_the_preset() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../flowgraphs/dsd-fme.json");
        let preset: FlowgraphDoc =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let rec = Recording {
            label: "t".into(),
            path: PathBuf::from("/tmp/x.cf32"),
            center_hz: 454.3e6,
            rate_hz: 2.4e6,
            start_ms: None,
        };
        let doc = offline_doc(&preset, &rec, 454.3443e6, false).unwrap();
        assert_eq!(doc.blocks["src"].type_name, "FileIqSource");
        let chan = doc.blocks["chan"].params.as_ref().unwrap();
        assert!((chan["freq_shift_hz"].as_f64().unwrap() - 44_300.0).abs() < 1.0);
        assert!(doc.blocks.values().all(|b| b.type_name != "AudioSink"));
        assert!(doc.blocks.values().any(|b| b.type_name == "DsdHelper"));
    }

    /// A slot decoder replays on the recording's timeline: its clock
    /// starts at the capture's first sample, and a recording without a
    /// start time is refused rather than decoded against the wall clock.
    #[test]
    fn offline_doc_starts_slot_decoders_at_the_recording() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../flowgraphs/wspr.json");
        let preset: FlowgraphDoc =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut rec = Recording {
            label: "t".into(),
            path: PathBuf::from("/tmp/x.cf32"),
            center_hz: 14.0956e6,
            rate_hz: 2.0e6,
            start_ms: Some(1_762_000_000_000.0),
        };
        let doc = offline_doc(&preset, &rec, 14.0956e6, false).unwrap();
        let wspr = doc
            .blocks
            .values()
            .find(|b| b.type_name == "WsprDemod")
            .unwrap();
        let start = wspr.params.as_ref().unwrap()["clock_start_unix_ms"].as_f64();
        assert_eq!(start, Some(1_762_000_000_000.0));

        rec.start_ms = None;
        let err = offline_doc(&preset, &rec, 14.0956e6, false).unwrap_err();
        assert!(err.contains("start_unix_ms"), "{err}");
    }

    /// `capture iq` stems (`iq-<unix_ms>-<freq>mhz`) date a sidecar that
    /// predates `start_unix_ms`.
    #[test]
    fn mono_without_metadata_reports_all_prerequisites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mono.wav");
        let mut file = std::fs::File::create(&path).unwrap();
        ferrite_blocks::wav::write_pcm_s16_stub_header(&mut file, 12000.0, 1).unwrap();
        let err = replay_metadata(&path, true).unwrap_err();
        for part in [
            "stereo PCM16",
            "center_freq_hz",
            "sample_rate_hz",
            "start_unix_ms",
        ] {
            assert!(err.contains(part), "{err}");
        }
        assert!(!replay_metadata(&path, false)
            .unwrap_err()
            .contains("start_unix_ms"));
    }

    #[test]
    fn sidecar_start_falls_back_to_the_capture_stem() {
        let dir = std::env::temp_dir().join(format!("ferrite-decode-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("iq-1762000000123-14mhz.cf32");
        std::fs::write(
            bin.with_extension("json"),
            r#"{"center_freq_hz": 14.074e6, "sample_rate_hz": 48000}"#,
        )
        .unwrap();
        assert_eq!(
            read_sidecar(&bin),
            Some((14.074e6, 48_000.0, Some(1_762_000_000_123.0)))
        );
        std::fs::write(
            bin.with_extension("json"),
            r#"{"center_freq_hz": 1, "sample_rate_hz": 2, "start_unix_ms": 5}"#,
        )
        .unwrap();
        assert_eq!(read_sidecar(&bin), Some((1.0, 2.0, Some(5.0))));
        // The samples/ convention: `foo.cf32.json`.
        let other = dir.join("x.cf32");
        std::fs::write(
            dir.join("x.cf32.json"),
            r#"{"center_freq_hz": 3, "sample_rate_hz": 4}"#,
        )
        .unwrap();
        assert_eq!(read_sidecar(&other), Some((3.0, 4.0, None)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chatty kind can't crowd the others out, and a character stream
    /// comes back as its text.
    #[test]
    fn shown_records_cap_per_kind_and_join_text() {
        let mut recs: Tagged = (0..200)
            .map(|i| ("rssi".to_string(), json!({ "rssi_dbfs": i })))
            .collect();
        recs.push(("rds".into(), json!({ "ps": "RNV" })));
        for c in ["Q", "R", "Z"] {
            recs.push(("fldigi".into(), json!({ "text": c })));
        }
        let (shown, text) = shown_records(&recs);
        let n = |k: &str| shown.iter().filter(|r| r["kind"] == k).count();
        assert_eq!((n("rssi"), n("rds"), n("fldigi")), (MAX_RECORDS, 1, 3));
        assert_eq!(text["fldigi"], "QRZ");
    }

    /// Every committed per-mode fixture (`tests/modes/<slug>/fixture.wav`
    /// with its `expect.json`) replayed through the same offline graph
    /// `decode` builds, checked against what the live run decoded.
    /// Fixtures are Git LFS: a checkout without `git lfs pull` has pointer
    /// files, which are skipped. Voice fixtures need the sherpa sidecar
    /// (`FERRITE_TEST_SHERPA=1`, with it on ws://127.0.0.1:10003).
    #[test]
    fn mode_proof_fixtures_replay() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let modes = root.join("tests/modes");
        let presets = root.join("flowgraphs");
        let images =
            std::env::temp_dir().join(format!("ferrite-fixture-images-{}", std::process::id()));
        let mut ran = Vec::new();
        let mut failures = Vec::new();
        let mut dirs: Vec<_> = std::fs::read_dir(&modes)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for dir in dirs {
            let Ok(text) = std::fs::read_to_string(dir.join("expect.json")) else {
                continue;
            };
            let slug = dir.file_name().unwrap().to_string_lossy().to_string();
            // `FERRITE_FIXTURES=wbam,nwr` replays just those.
            if let Ok(only) = std::env::var("FERRITE_FIXTURES") {
                if !only.split(',').any(|o| o.trim() == slug) {
                    continue;
                }
            }
            let e: Value = serde_json::from_str(&text).unwrap();
            let fixture = dir.join(e["fixture"].as_str().unwrap_or("fixture.wav"));
            let size = std::fs::metadata(&fixture).map(|m| m.len()).unwrap_or(0);
            if size < 1024 {
                eprintln!("{slug}: fixture missing or an LFS pointer — skipped (git lfs pull)");
                continue;
            }
            let needs_sherpa = e["needs"]
                .as_array()
                .is_some_and(|n| n.iter().any(|x| x == "sherpa"));
            if needs_sherpa && std::env::var_os("FERRITE_TEST_SHERPA").is_none() {
                eprintln!("{slug}: needs the sherpa sidecar — skipped (FERRITE_TEST_SHERPA=1)");
                continue;
            }
            let name = e["preset"].as_str().unwrap();
            let preset: FlowgraphDoc = match std::fs::read(presets.join(format!("{name}.json"))) {
                Ok(b) => serde_json::from_slice(&b).unwrap(),
                Err(_) => crate::app_state::resolve_preset_doc(&presets, name).unwrap(),
            };
            let (center_hz, rate_hz, start_ms) = read_sidecar(&fixture).expect("fixture sidecar");
            let rec = Recording {
                label: slug.clone(),
                path: fixture.clone(),
                center_hz,
                rate_hz,
                start_ms,
            };
            let transcribe = e["transcribe"].as_bool().unwrap_or(false);
            let freq = e["freq_hz"].as_f64().unwrap_or(center_hz);
            let mut doc = offline_doc(&preset, &rec, freq, transcribe).unwrap();
            for b in doc.blocks.values_mut() {
                if b.type_name == "WefaxDemod" {
                    if let Some(Value::Object(p)) = b.params.as_mut() {
                        p.insert("image_dir".into(), json!(images.join(&slug)));
                    }
                }
            }
            let speed = e["speed"].as_f64().unwrap_or(50.0);
            let drain = if transcribe {
                DRAIN_AFTER_EOF_TRANSCRIBE
            } else {
                DRAIN_AFTER_EOF
            };
            let run = run_offline(&doc, rate_hz, speed, drain).unwrap();
            ran.push(slug.clone());
            let mut fail = |m: String| failures.push(format!("{slug}: {m}"));
            let count = |k: &str| run.records.iter().filter(|(kind, _)| kind == k).count();
            for (k, min) in e["min_by_kind"].as_object().into_iter().flatten() {
                let (n, min) = (count(k), min.as_u64().unwrap_or(1));
                if (n as u64) < min {
                    fail(format!("{k}: {n} records, want ≥ {min}"));
                }
            }
            for (k, wants) in e["text_contains"].as_object().into_iter().flatten() {
                let text: String = run
                    .records
                    .iter()
                    .filter(|(kind, _)| kind == k)
                    .filter_map(|(_, d)| d["text"].as_str())
                    .collect();
                for w in wants
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if !text.contains(w) {
                        fail(format!("{k} text lacks {w:?}"));
                    }
                }
            }
            for fv in e["field_values"].as_array().into_iter().flatten() {
                let (k, f) = (fv["kind"].as_str().unwrap(), fv["field"].as_str().unwrap());
                for want in fv["values"].as_array().into_iter().flatten() {
                    if !run
                        .records
                        .iter()
                        .any(|(kind, d)| kind == k && &d[f] == want)
                    {
                        fail(format!("no {k} record with {f} = {want}"));
                    }
                }
            }
            for fm in e["field_min"].as_array().into_iter().flatten() {
                let (k, f) = (fm["kind"].as_str().unwrap(), fm["field"].as_str().unwrap());
                let best = run
                    .records
                    .iter()
                    .filter(|(kind, _)| kind == k)
                    .filter_map(|(_, d)| d[f].as_f64())
                    .fold(f64::NEG_INFINITY, f64::max);
                if best < fm["min"].as_f64().unwrap_or(0.0) {
                    fail(format!("{k}.{f} reached {best}, want ≥ {}", fm["min"]));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&images);
        eprintln!("replayed: {}", ran.join(", "));
        assert!(
            failures.is_empty(),
            "fixture mismatches:\n{}",
            failures.join("\n")
        );
    }
}
