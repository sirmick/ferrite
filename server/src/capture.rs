//! Server-side capture orchestration.
//!
//! ferrited owns the capture job registry and the two capture state
//! machines. `POST /api/capture/{iq,fft,audio}` register a job, return
//! it immediately, and spawn a background task that drives the running
//! pipeline; every status change is a `jobs` store record. ferrite-ctl's
//! MCP verbs are thin wrappers over these endpoints.
//!
//! This placement is deliberate. The orchestration used to live in
//! ferrite-ctl (a *separate process*), which drove captures by looping
//! HTTP calls back into ferrited and then reading the recording block's
//! sidecar JSON off ferrited's local disk. Two problems fell out of
//! that:
//!
//!   1. **The antenna-inherit trap** ([`capture_source_config`]): the
//!      preset-swap path rebuilt the capture source from scratch
//!      (freq/rate/bw/gain), silently dropping the operator's live
//!      antenna port + broadcast notch. Server-side we reuse the live
//!      [`SourceConfig`] verbatim and override only the tuning knobs, so
//!      the capture reads the same front-end the operator was on.
//!   2. **The sidecar-filesystem coupling**: ferrite-ctl read the
//!      sidecar over its own filesystem view (broken the moment it runs
//!      off-box) and, worse, guessed the wrong sidecar name — it looked
//!      for `<path>.<ext>.json` while every recording block writes
//!      `<path>.json` ([`sidecar_path_for`]). The `sidecar` field of a
//!      finished job was therefore always `null`. ferrited reads its own
//!      sidecar with the block's naming and folds it into the job.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ferrite_runtime::{AudioSplit, SourceConfig};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::app_state::AppState;

/// LRU cap on the per-process job registry.
const JOBS_CAP: usize = 20;

/// What a capture job is recording. `Iq`/`Fft` use the non-disruptive
/// live-record tee (`chan`/`logmag`); `Audio` tees the node→browser
/// audio bridge (`WsBridgeTxF32`, found by type at request time) and
/// only falls back to a preset swap when the graph has no browser audio;
/// wideband `Iq` always swaps in a recording preset and runs a
/// `Source → FileSink` slice.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureKind {
    Iq,
    Fft,
    Audio,
}

impl CaptureKind {
    /// Live-record block id for the tee path. Meaningful for `Fft` (a
    /// fixed preset block id); narrowband `Iq` resolves its channelizer
    /// per graph (`iq_tee_block`) and `Audio` tees an env_split-inserted
    /// bridge discovered at request time (`audio_bridge_block_id`), so
    /// those arms are placeholders.
    fn live_block_id(self) -> &'static str {
        match self {
            Self::Iq => "chan",
            Self::Fft => "logmag",
            Self::Audio => "audio",
        }
    }
    fn ext(self) -> &'static str {
        match self {
            Self::Iq => "cf32",
            Self::Fft => "bin",
            Self::Audio => "wav",
        }
    }
}

/// State of one async capture. Registered `Running`; the spawned task
/// transitions it to `Done` (path + sidecar ready) or `Failed`.
#[derive(Debug, Clone)]
enum JobStatus {
    Running,
    Done,
    Failed { error: String },
}

/// One capture job in the registry.
#[derive(Debug, Clone)]
pub struct CaptureJob {
    job_id: String,
    kind: CaptureKind,
    status: JobStatus,
    output_path: String,
    duration_s: f64,
    /// Unix ms — set when the job is registered.
    started_at: u128,
    recording_at: Option<u128>,
    source_center_hz: Option<f64>,
    /// Unix ms — set when the task leaves `Running`.
    finished_at: Option<u128>,
    /// Sidecar JSON the recording block wrote next to `output_path`;
    /// populated on success.
    sidecar: Option<Value>,
    /// What the live decoders emitted while this recording ran (live
    /// tees only — the receiver keeps decoding): `{count, by_kind,
    /// records:[{kind, at_ms, data}]}`. Lets a caller check a replay of
    /// the capture against what was heard live, in one call.
    live_decodes: Option<Value>,
}

// Manual `Serialize` so `status` is a flat string ("running"/"done"/
// "failed") with a sibling `error`, matching what `capture_status`
// promises and what the ferrite-ctl poll loop reads.
impl Serialize for CaptureJob {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let (status, error) = match &self.status {
            JobStatus::Running => ("running", None),
            JobStatus::Done => ("done", None),
            JobStatus::Failed { error } => ("failed", Some(error.as_str())),
        };
        let mut st = s.serialize_struct("CaptureJob", 13)?;
        let phase = match self.status {
            JobStatus::Running if self.recording_at.is_none() => "preparing",
            JobStatus::Running => "recording",
            _ => status,
        };
        st.serialize_field("phase", phase)?;
        st.serialize_field("recording_at", &self.recording_at)?;
        st.serialize_field("source_center_hz", &self.source_center_hz)?;
        st.serialize_field("job_id", &self.job_id)?;
        st.serialize_field("kind", &self.kind)?;
        st.serialize_field("status", status)?;
        st.serialize_field("error", &error)?;
        st.serialize_field("output_path", &self.output_path)?;
        st.serialize_field("duration_s", &self.duration_s)?;
        st.serialize_field("started_at", &self.started_at)?;
        st.serialize_field("finished_at", &self.finished_at)?;
        st.serialize_field("sidecar", &self.sidecar)?;
        st.serialize_field("live_decodes", &self.live_decodes)?;
        st.end()
    }
}

/// Per-process capture job registry (jobs vec + monotonic id counter).
/// Lives in [`AppState`]; survives start/stop like the frame bus.
#[derive(Debug)]
pub struct CaptureRegistry {
    jobs: RwLock<Vec<CaptureJob>>,
    next_job: AtomicU64,
    /// Every job change is also folded into the state store's `jobs`
    /// kind (keyed by `job_id`), so the UI, the CLI and an agent all see
    /// progress + completion as records — no jobs view needed. `None`
    /// only in harnesses that build a bare registry.
    store: Option<Arc<crate::decoder_store::DecoderStore>>,
}

impl CaptureRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self {
            jobs: RwLock::new(Vec::new()),
            next_job: AtomicU64::new(1),
            store: None,
        }
    }

    /// The production constructor: publish every job record to `store`.
    #[must_use]
    pub fn with_store(store: Arc<crate::decoder_store::DecoderStore>) -> Self {
        Self {
            jobs: RwLock::new(Vec::new()),
            next_job: AtomicU64::new(1),
            store: Some(store),
        }
    }

    /// After a store restore, continue job ids past the highest restored
    /// `cap-N` so a new job never overwrites a persisted one's record.
    pub fn reseed_from_store(&self) {
        let Some(store) = &self.store else { return };
        let max = store
            .snapshot()
            .kinds
            .get("jobs")
            .map(|k| {
                k.current
                    .keys()
                    .filter_map(|id| id.strip_prefix("cap-")?.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0);
        self.next_job.fetch_max(max + 1, Ordering::SeqCst);
    }

    async fn upsert(&self, job: CaptureJob) {
        let record = serde_json::to_value(&job).unwrap_or(Value::Null);
        {
            let mut guard = self.jobs.write().await;
            if let Some(pos) = guard.iter().position(|j| j.job_id == job.job_id) {
                guard[pos] = job;
            } else {
                guard.insert(0, job);
                guard.truncate(JOBS_CAP);
            }
        }
        if let Some(store) = &self.store {
            store.apply("jobs", record);
        }
    }

    /// Register a fresh `Running` job and return it.
    async fn register(&self, kind: CaptureKind, out: &Path, duration_s: f64) -> CaptureJob {
        let job = CaptureJob {
            job_id: format!("cap-{}", self.next_job.fetch_add(1, Ordering::SeqCst)),
            kind,
            status: JobStatus::Running,
            output_path: out.display().to_string(),
            duration_s,
            started_at: now_ms(),
            recording_at: None,
            source_center_hz: None,
            finished_at: None,
            sidecar: None,
            live_decodes: None,
        };
        self.upsert(job.clone()).await;
        job
    }

    /// The task owns transitions. Publish the recording LO only after the
    /// tune and recording patch succeed. Narrowband IQ has a separate dial.
    async fn recording(&self, id: &str, at: u128, source: &SourceConfig) {
        if let Some(mut job) = self.get(id).await {
            job.recording_at = Some(at);
            job.source_center_hz = source.params.get("center_freq_hz").and_then(Value::as_f64);
            self.upsert(job).await;
        }
    }

    /// Mark a job `Done`/`Failed`, attach the sidecar, stamp
    /// `finished_at`. Shared tail of every capture task.
    async fn finish(
        &self,
        job_id: &str,
        result: Result<(), String>,
        sidecar: Option<Value>,
        live_decodes: Option<Value>,
    ) {
        let status = match &result {
            Ok(()) => JobStatus::Done,
            Err(e) => JobStatus::Failed { error: e.clone() },
        };
        let existing = {
            let g = self.jobs.read().await;
            g.iter().find(|j| j.job_id == job_id).cloned()
        };
        if let Some(mut j) = existing {
            j.status = status;
            j.finished_at = Some(now_ms());
            if let Some(side) = &sidecar {
                if side["wideband"] == true {
                    j.source_center_hz = side["center_freq_hz"].as_f64().or(j.source_center_hz);
                }
            }
            j.sidecar = sidecar;
            j.live_decodes = live_decodes;
            // Close the loop on the operator's AI transcript. The
            // middleware already logged the *start* (`capture-fft: …`)
            // under `ai::activity`; without this line the UI never
            // learns whether the recording landed or where. Same target
            // so it threads into the same panel — no jobs view needed.
            let kind = format!("{:?}", j.kind).to_lowercase();
            match &j.status {
                JobStatus::Done => tracing::info!(
                    target: "ai::activity",
                    command = format!("capture-{kind}"),
                    job_id = %j.job_id,
                    path = %j.output_path,
                    "capture-{kind} done ({:.1} s) → {}",
                    j.duration_s,
                    j.output_path,
                ),
                JobStatus::Failed { error } => tracing::warn!(
                    target: "ai::activity",
                    command = format!("capture-{kind}"),
                    job_id = %j.job_id,
                    "capture-{kind} failed: {error}",
                ),
                JobStatus::Running => {}
            }
            self.upsert(j).await;
        }
    }

    /// One job by id.
    pub async fn get(&self, job_id: &str) -> Option<CaptureJob> {
        self.jobs
            .read()
            .await
            .iter()
            .find(|j| j.job_id == job_id)
            .cloned()
    }
}

impl Default for CaptureRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a `POST /api/capture/*` was rejected *before* a job was spawned.
/// (Failures once the job is running land in `job.status = failed`, not
/// here.)
#[derive(Debug)]
pub enum CaptureError {
    /// Bad args or a refused precondition → 400.
    Invalid(String),
    /// Server-side setup failure (e.g. couldn't create the output dir)
    /// → 500.
    Internal(String),
}

// ─── request bodies ─────────────────────────────────────────────────────
//
// The wire contract with ferrite-ctl's `StartCapture*Args`. Field names
// match; every optional field is `#[serde(default)]` so a `null` (what
// ferrite-ctl serializes for an unset `Option`) deserializes to `None`.

#[derive(Debug, Default, Deserialize)]
pub struct CaptureIqReq {
    pub duration_s: f64,
    #[serde(default)]
    pub freq_hz: Option<f64>,
    #[serde(default)]
    pub out: Option<String>,
    /// IQ only. `false` = non-disruptive live narrowband tee; `true` =
    /// full-rate hardware tee (or a forced software preset swap).
    #[serde(default)]
    pub wideband: bool,
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub force: bool,
    /// Narrowband IQ only: the channelizer to tee. `None` = `chan`, or
    /// the graph's only channelizer.
    #[serde(default)]
    pub block: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CaptureAudioReq {
    /// Optional. Omitted = record the live session as-is (no retune);
    /// given = retune to it first. Required only when the graph has no
    /// audio bridge to tee and the preset-swap fallback is used.
    #[serde(default)]
    pub freq_hz: Option<f64>,
    #[serde(default)]
    pub duration_s: Option<f64>,
    #[serde(default)]
    pub sample_rate_hz: Option<f64>,
    #[serde(default)]
    pub bandwidth_hz: Option<f64>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub out: Option<String>,
    #[serde(default)]
    pub force: bool,
}

// ─── pure helpers ───────────────────────────────────────────────────────

pub(crate) fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn default_capture_path(kind: CaptureKind, freq_hz: f64) -> PathBuf {
    let mhz = (freq_hz / 1e6).round();
    let stem = format!("{kind:?}-{}-{mhz:.0}mhz", now_ms()).to_lowercase();
    PathBuf::from("/tmp/ferrite-captures").join(format!("{stem}.{}", kind.ext()))
}

/// The sidecar path a recording block writes for `bin_path`: replace the
/// final extension with `json`, or append `.json` when there is none.
/// **Must match** the block-side `sidecar_path_for` in
/// `blocks/src/{channelizer,log_mag_u8,file_sink}.rs` — a capture writes
/// `foo.cf32` and its sidecar lands at `foo.json`, not `foo.cf32.json`.
pub(crate) fn sidecar_path_for(bin_path: &Path) -> PathBuf {
    let mut p = bin_path.to_path_buf();
    if p.extension().is_some() {
        p.set_extension("json");
    } else {
        let mut s = p.into_os_string();
        s.push(".json");
        p = PathBuf::from(s);
    }
    p
}

/// Read the sidecar JSON the recording block wrote next to `out_path`.
/// Best-effort — `None` if absent / unparseable.
pub(crate) async fn read_sidecar(out_path: &Path) -> Option<Value> {
    let side = sidecar_path_for(out_path);
    match tokio::fs::read(&side).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
        Err(_) => None,
    }
}

/// Records the live decoders emitted in `[from_ms, to_ms]`, shaped like
/// `decode`'s reply (first 50 per kind) so the two compare directly.
fn live_decodes_json(state: &AppState, from_ms: u64, to_ms: u64) -> Value {
    let recs = state.decoder_store().decodes_between(from_ms, to_ms);
    let mut by_kind = serde_json::Map::new();
    let mut records = Vec::new();
    for (k, r) in &recs {
        let n = by_kind.get(k).and_then(Value::as_u64).unwrap_or(0);
        by_kind.insert(k.clone(), json!(n + 1));
        if n < 50 {
            records.push(json!({ "kind": k, "at_ms": r.at_ms, "data": r.data }));
        }
    }
    // A capture job record is stored and published — never with private
    // message bodies in it.
    crate::decoder_store::redact_records(&mut records, true);
    json!({ "count": recs.len(), "by_kind": by_kind, "records": records })
}

/// Fold what the recording block can't know into its sidecar on disk:
/// `start_unix_ms` (when samples began — slot decoders like FT8 / WSPR
/// replay against it) and the `source` that produced them (driver,
/// antenna, gain, settings), so a capture documents its own conditions.
/// Returns the merged sidecar; best-effort like [`read_sidecar`].
pub(crate) async fn stamp_sidecar(
    out_path: &Path,
    start_ms: u128,
    source: &SourceConfig,
) -> Option<Value> {
    let mut side = read_sidecar(out_path).await?;
    let obj = side.as_object_mut()?;
    obj.insert("start_unix_ms".into(), json!(start_ms));
    obj.insert(
        "capture_source".into(),
        json!({ "type": source.type_name, "params": source.params }),
    );
    if let Ok(text) = serde_json::to_string_pretty(&side) {
        if let Err(e) = tokio::fs::write(sidecar_path_for(out_path), text).await {
            tracing::warn!(path = %out_path.display(), error = %e, "capture: stamping sidecar failed");
        }
    }
    Some(side)
}

/// Build the source config for a preset-swap capture by **reusing the
/// live source** — antenna port, SDRplay broadcast-notch `settings`,
/// driver args, everything — and overriding only the tuning knobs the
/// capture pins. This is the structural fix for the capture-antenna-
/// inherit bug: the old path rebuilt a source from `{center, rate, bw,
/// gain}` alone, so a wideband capture silently dropped the operator's
/// Antenna C + MW notch and came back as noise. `gain_db = None` keeps
/// the live gain.
#[must_use]
pub fn capture_source_config(
    live: &SourceConfig,
    freq_hz: f64,
    sample_rate_hz: f64,
    bandwidth_hz: f64,
    gain_db: Option<f64>,
) -> SourceConfig {
    let mut src = live.clone();
    // SourceConfig.params is a free-form Value; normalise to an object so
    // the overrides always land even if the live source had `null` params.
    let mut params = src.params.as_object().cloned().unwrap_or_default();
    params.insert("center_freq_hz".into(), json!(freq_hz));
    params.insert("sample_rate_hz".into(), json!(sample_rate_hz));
    params.insert("bandwidth_hz".into(), json!(bandwidth_hz));
    if let Some(g) = gain_db {
        params.insert("gain_db".into(), json!(g));
    }
    src.params = Value::Object(params);
    src
}

async fn ensure_parent(out: &Path) -> Result<(), CaptureError> {
    if let Some(parent) = out.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| CaptureError::Internal(format!("create {}: {e}", parent.display())))?;
    }
    Ok(())
}

fn validate_duration(d: f64) -> Result<(), CaptureError> {
    if d.is_finite() && d > 0.0 {
        Ok(())
    } else {
        Err(CaptureError::Invalid(format!(
            "duration_s must be a finite positive number, got {d}"
        )))
    }
}

// ─── task runners ───────────────────────────────────────────────────────

/// Live-record tee (`Iq`/`Fft`): patch the block's `record_path` +
/// `record_max_seconds`, sleep, clear it. Non-disruptive — the UI
/// session keeps running. Auto-starts a stopped pipeline first (the live
/// patch hits a block instance, which only exists while sampling).
async fn run_live_capture(
    state: AppState,
    job_id: String,
    kind: CaptureKind,
    block: String,
    duration_s: f64,
    freq_hz: Option<f64>,
    out_path: PathBuf,
) {
    let path_str = out_path.display().to_string();
    let result: Result<(u128, SourceConfig), String> = async {
        if let (Some(_), Some(mode)) = (freq_hz, state.mode_active().await) {
            return Err(format!(
                "{} owns the radio — capture without a frequency (records the mode's \
                 own stream) or leave the mode first",
                crate::app_state::mode_label(&mode)
            ));
        }
        if let Some(f) = freq_hz {
            // IQ/FFT tees ride the raw channel, so land the retune
            // on-centre (offset_ratio 0). The audio tee records what the
            // operator *hears*, so it tunes exactly as a listener would —
            // the daemon's per-driver DC dodge applies.
            let offset = match kind {
                CaptureKind::Audio => None,
                CaptureKind::Iq | CaptureKind::Fft => Some(0.0),
            };
            state
                .tune(f, None, offset, false)
                .await
                .map_err(|e| format!("retune: {e:#}"))?;
        }
        // The live patch needs a running pipeline — auto-start if stopped.
        if state.status().await != crate::app_state::PipelineStatus::Running {
            state
                .start()
                .await
                .map_err(|e| format!("auto-start pipeline: {e:#}"))?;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let record_source = state.get_source().await;
        let started = now_ms();
        state
            .apply_block_params(
                &block,
                json!({ "record_path": path_str, "record_max_seconds": duration_s }),
            )
            .await
            .map_err(|e| format!("start recording on `{block}`: {e:#}"))?;
        state
            .captures()
            .recording(&job_id, started, &record_source)
            .await;
        tokio::time::sleep(Duration::from_secs_f64(duration_s + 0.5)).await;
        // Belt-and-braces stop in case a missed tick left it recording.
        let _ = state
            .apply_block_params(
                &block,
                json!({ "record_path": "", "record_max_seconds": 0.0 }),
            )
            .await;
        Ok((started, record_source))
    }
    .await;
    let (started, record_source) = match result {
        Ok(pair) => pair,
        Err(error) => {
            state
                .captures()
                .finish(&job_id, Err(error), None, None)
                .await;
            return;
        }
    };
    let (sidecar, live) = {
        let start_ms = u64::try_from(started).unwrap_or(u64::MAX);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        // + 1 s: a record is folded after its decoder finished the burst,
        // so a burst at the very end of the recording lands just past it.
        let end = start_ms
            .saturating_add((duration_s * 1e3) as u64)
            .saturating_add(1_000);
        (
            stamp_sidecar(&out_path, started, &record_source).await,
            Some(live_decodes_json(&state, start_ms, end)),
        )
    };
    state
        .captures()
        .finish(&job_id, Ok(()), sidecar, live)
        .await;
}

/// Preset-swap (`Audio`, wideband `Iq`): load a recording preset, apply
/// the live-source-derived capture source + the sink params, start,
/// sleep, stop — then put the operator's session back. The swap is
/// visible in the UI for the duration (waterfall + audio pause on the
/// recording preset) but it is a *transaction*: preset, source and
/// running state are restored whether the recording succeeded or not,
/// so the AI never leaves the operator parked on a headless record
/// graph with a stopped pipeline.
#[allow(clippy::too_many_arguments)]
async fn run_preset_capture(
    state: AppState,
    job_id: String,
    kind: CaptureKind,
    preset: String,
    cap_source: SourceConfig,
    block_id: String,
    block_patch: Value,
    duration_s: f64,
    out_path: PathBuf,
) {
    // Snapshot the session before touching anything. The doc, not the
    // slug: a variant preset's loadable name isn't recoverable from the
    // doc, and `patch_flowgraph` round-trips the doc as-is.
    let prev_doc = state.get_flowgraph().await;
    let prev_source = state.get_source().await;
    let was_running = state.status().await == crate::app_state::PipelineStatus::Running;
    let mut started = now_ms();
    let record_source = cap_source.clone();

    let result: Result<(), String> = async {
        state
            .load_preset_by_name(&preset)
            .await
            .map_err(|e| format!("load preset `{preset}`: {e:#}"))?;
        state
            .patch_source(cap_source)
            .await
            .map_err(|e| format!("patch source: {e:#}"))?;
        state
            .apply_block_params(&block_id, block_patch)
            .await
            .map_err(|e| format!("patch `{block_id}`: {e:#}"))?;
        started = now_ms();
        state
            .start()
            .await
            .map_err(|e| format!("start pipeline: {e:#}"))?;
        state
            .captures()
            .recording(&job_id, started, &record_source)
            .await;
        tokio::time::sleep(Duration::from_secs_f64(duration_s + 0.5)).await;
        state.stop().await;
        Ok(())
    }
    .await;

    // Restore, best-effort, in the same order a human would: graph,
    // then source, then run state. A restore failure is reported on the
    // activity log but doesn't mask the capture's own result.
    let restore: Result<(), String> = async {
        state
            .patch_flowgraph(prev_doc)
            .await
            .map_err(|e| format!("restore preset: {e:#}"))?;
        state
            .patch_source(prev_source)
            .await
            .map_err(|e| format!("restore source: {e:#}"))?;
        if was_running {
            state
                .start()
                .await
                .map_err(|e| format!("restart pipeline: {e:#}"))?;
        }
        Ok(())
    }
    .await;
    if let Err(e) = restore {
        tracing::warn!(target: "ai::activity", job_id = %job_id, "capture session restore failed: {e}");
    }
    let sidecar = if result.is_ok() {
        stamp_sidecar(&out_path, started, &record_source).await
    } else {
        None
    };
    let _ = kind; // kind is carried for symmetry / future per-kind sidecar hints
    state
        .captures()
        .finish(&job_id, result, sidecar, None)
        .await;
}

// ─── orchestration entry points (called by routes) ──────────────────────

impl AppState {
    /// One capture job by id (harness accessor — clients read the
    /// `jobs` kind from the store / event plane).
    #[allow(dead_code)]
    pub async fn capture_job(&self, job_id: &str) -> Option<CaptureJob> {
        self.captures().get(job_id).await
    }

    /// `POST /api/capture/iq`. Non-wideband tees the live post-channelizer
    /// stream. Wideband tees the hardware source or swaps on software.
    pub async fn start_capture_iq(&self, req: CaptureIqReq) -> Result<CaptureJob, CaptureError> {
        validate_duration(req.duration_s)?;
        if req.wideband {
            return self.start_wideband_iq(req).await;
        }
        let block = self.iq_tee_block(req.block.as_deref()).await?;
        let out = self
            .resolve_out(req.out, CaptureKind::Iq, req.freq_hz)
            .await;
        ensure_parent(&out).await?;
        let job = self
            .captures()
            .register(CaptureKind::Iq, &out, req.duration_s)
            .await;
        let (state, job_id) = (self.clone(), job.job_id.clone());
        let duration_s = req.duration_s;
        let freq_hz = req.freq_hz;
        tokio::spawn(async move {
            run_live_capture(
                state,
                job_id,
                CaptureKind::Iq,
                block,
                duration_s,
                freq_hz,
                out,
            )
            .await;
        });
        Ok(job)
    }

    /// `POST /api/capture/fft`. Always the non-disruptive `logmag` tee.
    pub async fn start_capture_fft(&self, req: CaptureIqReq) -> Result<CaptureJob, CaptureError> {
        validate_duration(req.duration_s)?;
        let out = self
            .resolve_out(req.out, CaptureKind::Fft, req.freq_hz)
            .await;
        ensure_parent(&out).await?;
        let job = self
            .captures()
            .register(CaptureKind::Fft, &out, req.duration_s)
            .await;
        let (state, job_id) = (self.clone(), job.job_id.clone());
        let duration_s = req.duration_s;
        let freq_hz = req.freq_hz;
        tokio::spawn(async move {
            run_live_capture(
                state,
                job_id,
                CaptureKind::Fft,
                CaptureKind::Fft.live_block_id().to_string(),
                duration_s,
                freq_hz,
                out,
            )
            .await;
        });
        Ok(job)
    }

    /// `POST /api/capture/audio`. A live WAV tee of what the operator
    /// hears — the node→browser audio bridge — resampled to 48 kHz. Non-
    /// disruptive: no preset swap, and no retune unless `freq_hz` is
    /// given (then it tunes exactly as a listener would). Falls back to
    /// the preset-swap recording only when the running graph has no
    /// audio bridge (a headless record preset); that path needs
    /// `freq_hz` and is restored afterwards like any preset-swap job.
    pub async fn start_capture_audio(
        &self,
        req: CaptureAudioReq,
    ) -> Result<CaptureJob, CaptureError> {
        let duration = req.duration_s.unwrap_or(10.0);
        validate_duration(duration)?;
        // Demod in the browser (`balanced` / `browser` split on a preset
        // that places it there) leaves no node audio to tee — only the
        // channel IQ crosses. Pull the audio chain node-side for the
        // recording (`audio_split = server`: same preset, same demod + NR
        // the operator hears, still played in the browser) and put the
        // split back afterwards.
        let mut restore_split = None;
        let mut bridge = self.audio_bridge_block_id().await;
        let profile = self.get_profile().await;
        if bridge.is_none() && profile.audio && profile.audio_split != AudioSplit::Server {
            let mut server_side = profile.clone();
            server_side.audio_split = AudioSplit::Server;
            if self.apply_profile(server_side).await.is_ok() {
                restore_split = Some(profile.audio_split);
                bridge = self.audio_bridge_block_id().await;
            }
        }
        if let Some(block) = bridge {
            // Record whatever is playing — a replayed sample or a test
            // tone included; the hardware guard is for the swap path
            // where a synthetic source would masquerade as RF.
            let out = self
                .resolve_out(req.out, CaptureKind::Audio, req.freq_hz)
                .await;
            if let Err(e) = ensure_parent(&out).await {
                self.restore_audio_split(restore_split).await;
                return Err(e);
            }
            let job = self
                .captures()
                .register(CaptureKind::Audio, &out, duration)
                .await;
            let (state, job_id) = (self.clone(), job.job_id.clone());
            let freq_hz = req.freq_hz;
            tokio::spawn(async move {
                run_live_capture(
                    state.clone(),
                    job_id,
                    CaptureKind::Audio,
                    block,
                    duration,
                    freq_hz,
                    out,
                )
                .await;
                state.restore_audio_split(restore_split).await;
            });
            return Ok(job);
        }
        self.restore_audio_split(restore_split).await;
        let freq = req.freq_hz.ok_or_else(|| {
            CaptureError::Invalid(
                "the running graph has no browser audio bridge to tee (headless preset); \
                 the preset-swap fallback needs `freq_hz`"
                    .into(),
            )
        })?;
        self.guard_active_audio_profile(req.force, "start_capture_audio")
            .await?;
        self.guard_hardware_source(req.force, "audio capture")
            .await?;
        let rate = req.sample_rate_hz.unwrap_or(2_400_000.0);
        let bw = req.bandwidth_hz.unwrap_or(rate);
        let preset = req.preset.unwrap_or_else(|| "fm-audio-record".into());
        let out = match req.out {
            Some(s) => PathBuf::from(s),
            None => default_capture_path(CaptureKind::Audio, freq),
        };
        ensure_parent(&out).await?;
        let cap_source =
            capture_source_config(&self.get_source().await, freq, rate, bw, req.gain_db);
        let block_patch = json!({ "path": out.display().to_string(), "max_seconds": duration });
        let job = self
            .captures()
            .register(CaptureKind::Audio, &out, duration)
            .await;
        let (state, job_id) = (self.clone(), job.job_id.clone());
        tokio::spawn(async move {
            run_preset_capture(
                state,
                job_id,
                CaptureKind::Audio,
                preset,
                cap_source,
                "audio".into(),
                block_patch,
                duration,
                out,
            )
            .await;
        });
        Ok(job)
    }

    /// Wideband IQ: swap in `capture_fm`, run a `Source → FileIqSink`
    /// slice off the (live-inherited) source. Needs `freq_hz`.
    async fn start_wideband_iq(&self, req: CaptureIqReq) -> Result<CaptureJob, CaptureError> {
        // Hardware source → live tee on `src` (the raw full-span stream
        // off the radio), no preset swap, no retune unless asked. Rate /
        // bandwidth / gain overrides are deliberately not applied here:
        // they would silently change the operator's live session — use
        // `set_block_param(src, …)` first if a different rate is wanted.
        if self.get_source().await.type_name == "SoapySource" {
            let out = self
                .resolve_out(req.out, CaptureKind::Iq, req.freq_hz)
                .await;
            ensure_parent(&out).await?;
            let job = self
                .captures()
                .register(CaptureKind::Iq, &out, req.duration_s)
                .await;
            let (state, job_id) = (self.clone(), job.job_id.clone());
            let (duration_s, freq_hz) = (req.duration_s, req.freq_hz);
            tokio::spawn(async move {
                run_live_capture(
                    state,
                    job_id,
                    CaptureKind::Iq,
                    "src".to_string(),
                    duration_s,
                    freq_hz,
                    out,
                )
                .await;
            });
            return Ok(job);
        }
        // Software/test source: the tee lives in SoapySource only. The
        // preset-swap recording remains as the forced fallback (it
        // restores the session afterwards).
        let freq = req.freq_hz.ok_or_else(|| {
            CaptureError::Invalid(
                "wideband IQ capture against a software source needs the preset-swap \
                 fallback, which requires `freq_hz` (and `force:true`)"
                    .into(),
            )
        })?;
        self.guard_active_audio_profile(req.force, "wideband IQ capture")
            .await?;
        self.guard_hardware_source(req.force, "wideband IQ capture")
            .await?;
        let rate = req.sample_rate_hz.unwrap_or(2_000_000.0);
        let bw = req.bandwidth_hz.unwrap_or(rate);
        let format = req.format.unwrap_or_else(|| "cf32".into());
        let out = match req.out {
            Some(s) => PathBuf::from(s),
            None => default_capture_path(CaptureKind::Iq, freq),
        };
        ensure_parent(&out).await?;
        let cap_source =
            capture_source_config(&self.get_source().await, freq, rate, bw, req.gain_db);
        let block_patch = json!({
            "path": out.display().to_string(),
            "format": format,
            "rate_hz": rate,
            "center_freq_hz": freq,
            "max_seconds": req.duration_s,
            "write_sidecar": true,
        });
        let job = self
            .captures()
            .register(CaptureKind::Iq, &out, req.duration_s)
            .await;
        let (state, job_id) = (self.clone(), job.job_id.clone());
        let duration = req.duration_s;
        tokio::spawn(async move {
            run_preset_capture(
                state,
                job_id,
                CaptureKind::Iq,
                "capture_fm".into(),
                cap_source,
                "cap".into(),
                block_patch,
                duration,
                out,
            )
            .await;
        });
        Ok(job)
    }

    /// Resolve a capture output path, defaulting to the live source freq
    /// (so the filename carries a useful hint) when none is supplied.
    async fn resolve_out(
        &self,
        out: Option<String>,
        kind: CaptureKind,
        freq_hz: Option<f64>,
    ) -> PathBuf {
        if let Some(s) = out {
            return PathBuf::from(s);
        }
        let freq = if let Some(f) = freq_hz {
            f
        } else {
            self.get_source()
                .await
                .params
                .get("center_freq_hz")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        default_capture_path(kind, freq)
    }

    /// The channelizer a narrowband IQ capture tees: `requested` when it
    /// names one in the running preset, else `chan` / the only one. A
    /// multi-channel preset without `chan` (`ais`) must say which.
    pub(crate) async fn iq_tee_block(
        &self,
        requested: Option<&str>,
    ) -> Result<String, CaptureError> {
        let doc = self.get_flowgraph().await;
        let group = crate::source_policy::ChanGroup::from_doc(&doc).ok_or_else(|| {
            CaptureError::Invalid(
                "the running preset has no channelizer to tee; use wideband (the raw `src` span)"
                    .into(),
            )
        })?;
        let ids = || {
            group
                .members
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        match requested {
            Some(id) if group.members.iter().any(|m| m.id == id) => Ok(id.to_string()),
            Some(id) => Err(CaptureError::Invalid(format!(
                "`{id}` is not a channelizer in the running preset (channelizers: {})",
                ids()
            ))),
            None => group.primary_id().map(str::to_string).ok_or_else(|| {
                CaptureError::Invalid(format!(
                    "the running preset has several channels ({}); pick one with `block`, or capture wideband",
                    ids()
                ))
            }),
        }
    }

    /// Id of the node→browser audio bridge — the block the audio tee
    /// records from. Bridges are inserted by `env_split` when the mount
    /// is spawned, so they live only in the runtime's *applied* doc
    /// (never in the composed listing); a stopped pipeline is started
    /// first, exactly as the IQ/FFT tees auto-start. `None` for headless
    /// record presets (FileAudioSink-terminated, no browser audio).
    async fn audio_bridge_block_id(&self) -> Option<String> {
        if self.status().await != crate::app_state::PipelineStatus::Running {
            self.start().await.ok()?;
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let doc = self.applied_doc_if_running().await?;
        doc.blocks
            .iter()
            .find(|(_, b)| b.type_name == "WsBridgeTxF32")
            .map(|(id, _)| id.clone())
    }

    /// Undo an audio capture's temporary `audio_split = server` — only if
    /// it is still in force (an operator who changed the split meanwhile
    /// keeps their choice).
    async fn restore_audio_split(&self, split: Option<AudioSplit>) {
        let Some(split) = split else { return };
        let mut profile = self.get_profile().await;
        if profile.audio_split != AudioSplit::Server {
            return;
        }
        profile.audio_split = split;
        if let Err(e) = self.apply_profile(profile).await {
            tracing::warn!(error = %format!("{e:#}"), "audio capture: restoring audio_split failed");
        }
    }

    /// Refuse a preset-swapping capture that would silently tear down an
    /// active transcription session (the recording preset replaces the
    /// whole running graph, dropping the injected `VoiceTranscribe` tap).
    async fn guard_active_audio_profile(
        &self,
        force: bool,
        what: &str,
    ) -> Result<(), CaptureError> {
        if force {
            return Ok(());
        }
        if self.get_profile().await.transcribe {
            return Err(CaptureError::Invalid(format!(
                "{what} loads a recording preset, which would tear down the active \
                 transcription session (the running graph is replaced). Stop transcription \
                 first (`transcribe` enabled=false) or pass `force: true` to proceed anyway."
            )));
        }
        Ok(())
    }

    /// Refuse a capture against a software/test source — a preset-swap
    /// capture inherits the live source, and a SineSource yields
    /// plausible-looking noise, not RF.
    async fn guard_hardware_source(&self, force: bool, what: &str) -> Result<(), CaptureError> {
        if force {
            return Ok(());
        }
        let type_name = self.get_source().await.type_name;
        if type_name != "SoapySource" {
            let what_src = if type_name.is_empty() {
                "a non-hardware source".to_string()
            } else {
                format!("a {type_name}")
            };
            return Err(CaptureError::Invalid(format!(
                "{what} would run against {what_src} — a software/test source, not real RF, \
                 so you'd record noise that looks like a signal. Select a device first \
                 (`device select <args>`) or pass `force: true` to capture the synthetic source."
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn capture_reports_setup_then_recording_and_final_lo() {
        let jobs = CaptureRegistry::new();
        let job = jobs
            .register(CaptureKind::Iq, Path::new("test.iq"), 1.0)
            .await;
        assert_eq!(json!(job)["phase"], "preparing");
        assert!(json!(job)["source_center_hz"].is_null());
        let mut source = live_rspdx();
        source.params["center_freq_hz"] = json!(14_000_000);
        jobs.recording(&job.job_id, 123, &source).await;
        let active = json!(jobs.get(&job.job_id).await);
        assert_eq!(active["status"], "running");
        assert_eq!(active["phase"], "recording");
        assert_eq!(active["source_center_hz"], 14_000_000.0);
        jobs.finish(
            &job.job_id,
            Ok(()),
            Some(json!({"wideband":true,"center_freq_hz":14_000_001})),
            None,
        )
        .await;
        let done = json!(jobs.get(&job.job_id).await);
        assert_eq!(done["phase"], "done");
        assert_eq!(done["source_center_hz"], 14_000_001.0);
    }

    fn live_rspdx() -> SourceConfig {
        SourceConfig {
            type_name: "SoapySource".into(),
            params: json!({
                "args": "driver=sdrplay",
                "center_freq_hz": 151_000.0,
                "sample_rate_hz": 2_000_000.0,
                "bandwidth_hz": 1_536_000.0,
                "gain_db": 45.0,
                "antenna": "Antenna C",
                "settings": { "rfnotch_ctrl": true, "hdr_ctrl": false },
            }),
        }
    }

    // The regression that pins the antenna-inherit fix: a preset-swap
    // capture must carry the operator's antenna + notch forward, and
    // override only the tuning knobs. Rebuild-from-scratch (the old bug)
    // drops `antenna`/`settings` and this fails.
    #[test]
    fn capture_source_inherits_antenna_and_notch() {
        let live = live_rspdx();
        let cap = capture_source_config(&live, 100_100_000.0, 2_000_000.0, 1_536_000.0, None);
        let p = cap.params.as_object().unwrap();

        // Preserved from the live front-end.
        assert_eq!(cap.type_name, "SoapySource");
        assert_eq!(p.get("antenna").and_then(Value::as_str), Some("Antenna C"));
        assert_eq!(
            p.get("settings").and_then(|s| s.get("rfnotch_ctrl")),
            Some(&json!(true))
        );
        assert_eq!(
            p.get("args").and_then(Value::as_str),
            Some("driver=sdrplay")
        );
        // gain_db=None keeps the live gain.
        assert_eq!(p.get("gain_db").and_then(Value::as_f64), Some(45.0));

        // Overridden by the capture.
        assert_eq!(
            p.get("center_freq_hz").and_then(Value::as_f64),
            Some(100_100_000.0)
        );
    }

    #[test]
    fn capture_source_gain_override_wins() {
        let cap = capture_source_config(&live_rspdx(), 100e6, 2e6, 2e6, Some(20.0));
        let p = cap.params.as_object().unwrap();
        assert_eq!(p.get("gain_db").and_then(Value::as_f64), Some(20.0));
        // still inherits antenna
        assert_eq!(p.get("antenna").and_then(Value::as_str), Some("Antenna C"));
    }

    #[test]
    fn capture_source_normalises_null_params() {
        let live = SourceConfig {
            type_name: "SoapySource".into(),
            params: Value::Null,
        };
        let cap = capture_source_config(&live, 100e6, 2e6, 2e6, Some(30.0));
        let p = cap.params.as_object().unwrap();
        assert_eq!(p.get("center_freq_hz").and_then(Value::as_f64), Some(100e6));
        assert_eq!(p.get("gain_db").and_then(Value::as_f64), Some(30.0));
    }

    // Locks the sidecar-naming fix: `foo.cf32` → `foo.json`, matching the
    // recording blocks (not `foo.cf32.json`, the old ferrite-ctl guess).
    #[test]
    fn sidecar_path_matches_block_convention() {
        assert_eq!(
            sidecar_path_for(Path::new("/tmp/iq-1-100mhz.cf32")),
            PathBuf::from("/tmp/iq-1-100mhz.json")
        );
        assert_eq!(
            sidecar_path_for(Path::new("/tmp/fft.bin")),
            PathBuf::from("/tmp/fft.json")
        );
        assert_eq!(
            sidecar_path_for(Path::new("/tmp/noext")),
            PathBuf::from("/tmp/noext.json")
        );
    }
}
