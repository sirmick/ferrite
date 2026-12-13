//! Preset-first server state.
//!
//! Ferrited is no longer a session manager; it runs exactly one
//! preset flowgraph at a time, and the source that feeds it lives in
//! its own mutable slot. Three artefacts: the preset JSON (what the
//! user plays back), the [`SourceConfig`] (what hardware the source
//! block talks to), and an optional [`PresetMount`] (the running
//! runtime). `start` composes preset+source, carves for `Node`, and
//! spawns; `stop` tears that back down without disturbing the
//! WebSocket fan-out.
//!
//! The shared [`FrameBus`] outlives any one pipeline instance, so
//! `/ws/preset` subscribers stay connected across start/stop cycles.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{anyhow, bail, Result};
use ferrite_blocks::{registry, SoapyReadback};
use ferrite_runtime::{
    apply_profile, compose_source, inject_dc_block_taps, inject_narrow_fft_taps,
    inject_signal_list_taps, inject_voice_transcribe, split_for_environment, Environment,
    FlowgraphDoc, InventorySpecRegistry, Profile, ReconfigurePlan, SourceConfig, SOURCE_ID,
};
use tokio::sync::{mpsc, Mutex, RwLock};

use crate::{
    block_schema::BlockSchemaDto,
    device_cache::DeviceCache,
    error::AppError,
    frame_bus::{FrameBus, DEFAULT_SUBSCRIBER_CAPACITY},
    preset_pipeline::{spawn_preset, PresetMount},
};

/// One UI-terminated sink in the active preset, paired with the
/// `stream_id` `env_split` allocates for it. Returned from
/// [`AppState::ui_sinks`] so the web client can subscribe to the right
/// stream without reimplementing the allocator.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UiSink {
    /// `ui:<name>` — the sentinel name authored in the preset.
    pub name: String,
    /// Allocated by `env_split` from `CROSS_ENV_STREAM_BASE` (1000+) in
    /// doc wire order.
    pub stream_id: u32,
    /// `"IqF32"` or `"FftU8"` — the frame payload type the client
    /// should decode for this stream.
    pub payload_type: &'static str,
}

/// One entry in the `GET /api/presets` response — a browsable preset
/// file living under [`AppState::presets_dir`]. `name` is the on-disk
/// basename without `.json`; it's what the client echoes back in
/// `POST /api/preset`. `label`/`description` come straight from the doc.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PresetEntry {
    pub name: String,
    pub label: Option<String>,
    pub description: Option<String>,
    /// Saved by an operator/agent (`preset save`), not shipped.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub user: bool,
}

/// One replayable capture under the `samples/` tree, surfaced by
/// `GET /api/captures` so the UI's File source tab can list fixtures
/// instead of making the user type a server path. `path` is the
/// absolute server path to hand back in `PATCH /api/source`; `kind`
/// chooses the source block (`iq` → `FileIqSource`, `audio` →
/// `FileAudioSource`). Rate/centre/modulation come from the `*.json`
/// sidecar when present (absent for raw clips with no sidecar — the
/// UI then prompts for `rate_hz_hint`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct CaptureEntry {
    /// Absolute server filesystem path (what the source block opens).
    pub path: String,
    /// `samples/`-relative path — the human-friendly label.
    pub rel: String,
    /// Sidecar `name`, if any.
    pub name: Option<String>,
    /// `"iq"` or `"audio"` — picks `FileIqSource` / `FileAudioSource`.
    pub kind: &'static str,
    pub sample_rate_hz: Option<f64>,
    pub center_freq_hz: Option<f64>,
    pub format: Option<String>,
    pub modulation: Option<String>,
}

/// One block in the currently-loaded preset (post-compose, pre-split).
/// Surfaced by `GET /api/pipeline/blocks` so the UI can render controls
/// for every param on every block without reading preset files directly.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PipelineBlock {
    pub id: String,
    pub type_name: String,
    /// `"node"` or `"browser"` — where the block will run after env_split.
    /// Sourced from the preset's explicit `placement` override, falling
    /// back to the block spec's intrinsic `Placement`.
    pub placement: &'static str,
    /// Full capability schema for the block type — same shape as
    /// `GET /api/blocks` entries.
    pub spec: BlockSchemaDto,
    /// Current param values as stored in the preset doc (post-compose).
    /// `Null` when the preset omits params entirely (block uses defaults).
    pub values: serde_json::Value,
}

pub type FrameBytes = Arc<Vec<u8>>;

/// Pipeline lifecycle. The server-side runtime is either running or
/// stopped; transitions go through [`AppState::start`] / [`stop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStatus {
    Running,
    Stopped,
}

struct Inner {
    /// Shared frame bus. Survives start/stop cycles so a subscriber
    /// connected while stopped picks up frames the moment the pipeline
    /// spins back up.
    frames: FrameBus,
    /// Server-authoritative decoder store — survives start/stop and
    /// preset swaps (like `frames`); `EventStore` blocks attach to it
    /// each load, REST/MCP read snapshots, WS mirrors stream its deltas.
    decoder_store: Arc<crate::decoder_store::DecoderStore>,
    preset_doc: RwLock<FlowgraphDoc>,
    /// The receiver preset to go back to when the spectrum analyzer (a
    /// stepped preset) is left — stashed when it is entered. The v1
    /// "radio lease": the analyzer remembers whose radio it borrowed.
    return_preset: std::sync::Mutex<Option<String>>,
    /// The operator's source config when a radio-owning mode was
    /// entered — put back on return, so a mode's re-centring / antenna /
    /// gain don't leak into the receiver.
    return_source: std::sync::Mutex<Option<SourceConfig>>,
    /// The trunk-following session in force (`/api/trunk`), if any.
    trunk_session: std::sync::Mutex<Option<TrunkSession>>,
    /// The slug the running preset was loaded by (`ft8-ft8`). A variant
    /// doc keeps its base `name` (`ft8`), which isn't loadable on its
    /// own — so the analyzer stashes this, not `doc.name`.
    loaded_slug: std::sync::Mutex<Option<String>>,
    source_config: RwLock<SourceConfig>,
    /// Serialises [`AppState::patch_source`] end to end. The patch
    /// reads `source_config`, probes caps (async), computes a delta,
    /// hot-applies it, then writes the *whole* new config back. Two
    /// concurrent patches (UI mouse + headless AI are the realistic
    /// pair) would otherwise both derive from the same `current` and
    /// the second full write would silently revert the first's fields
    /// — the hardware would carry A's gain while the daemon believed
    /// B's. Held across the whole body; never taken by anything the
    /// body calls, so it can't deadlock.
    patch_gate: Mutex<()>,
    sweep_gate: Mutex<()>,
    /// Runtime profile (audio toggle, demod placement override) applied
    /// to the composed doc before [`split_for_environment`] runs. Lives
    /// here so every compose call site picks up the current value
    /// without threading it through the call chain.
    profile: RwLock<Profile>,
    /// `Some` while the pipeline is running.
    pipeline: Mutex<Option<PresetMount>>,
    tick_period: Duration,
    /// Per-process cache of device capabilities. Populated by
    /// `/api/devices` and `/api/source/capabilities`; pruned when a
    /// device disappears from `enumerate`.
    device_cache: DeviceCache,
    /// Async-capture job registry (`POST /api/capture/*`). Survives
    /// start/stop like `frames`; the capture state machines live in
    /// [`crate::capture`] and drive this AppState directly.
    captures: Arc<crate::capture::CaptureRegistry>,
    /// The operator *wants* the pipeline running: set by `start`, cleared
    /// by an explicit `stop`. The radio supervisor only recovers while
    /// this holds, and an operator stop mid-recovery ends the recovery.
    run_intent: std::sync::atomic::AtomicBool,
    /// Radio liveness as the supervisor last judged it (the `health`
    /// record's `radio` section).
    radio: std::sync::Mutex<supervisor::RadioState>,
    /// Wakes the supervisor to re-publish `health` right away after a
    /// tune / source patch / start, so `status()` straight after a
    /// mutation isn't up to a tick stale.
    health_kick: tokio::sync::Notify,
}

/// What `tune` with a carrier chose (see [`AppState::dial_for_carrier`]).
#[derive(Debug, Clone, serde::Serialize)]
pub struct CarrierTune {
    pub carrier_hz: f64,
    pub tone_hz: f64,
    pub tone_from: &'static str,
    pub sideband: String,
    pub dial_hz: f64,
}

#[path = "app_state_supervisor.rs"]
mod supervisor;

#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
    logs: Option<crate::log_stream::LogBroadcast>,
    /// Directory scanned by [`Self::list_presets`] + resolved by
    /// [`Self::load_preset_by_name`]. `None` means the browse/swap
    /// endpoints return an empty list / 501 respectively.
    presets_dir: Option<Arc<PathBuf>>,
    /// Where `preset save` writes and where saved presets are listed /
    /// loaded from alongside `presets_dir` (kept out of the git-tracked
    /// shipped presets). `None` = saving disabled.
    user_presets_dir: Option<Arc<PathBuf>>,
    /// Root scanned by [`Self::list_captures`] (`GET /api/captures`) —
    /// the curated `samples/` tree of replayable IQ/audio fixtures.
    /// `None` means the captures browser returns an empty list.
    captures_dir: Option<Arc<PathBuf>>,
    /// Bridge between `GET /api/ui-views/:pane` (the ferrite-ctl
    /// surface) and the browser's `ViewBridge.svelte` (the canvas
    /// snapshotter). Lives in `AppState` so the two route handlers
    /// (HTTP + WS) share the same broker instance.
    view_bridge: crate::view_bridge::ViewBridge,
    /// The embedded MQTT broker's addresses, when the event plane is
    /// up. `/mqtt` reverse-proxies browser WebSockets to `ws`.
    event_plane: Option<crate::event_plane::EventPlane>,
}

impl AppState {
    #[must_use]
    pub fn new(preset: FlowgraphDoc, source: SourceConfig, tick_period: Duration) -> Self {
        let frames = FrameBus::new();
        let decoder_store = Arc::new(crate::decoder_store::DecoderStore::new());
        let captures = Arc::new(crate::capture::CaptureRegistry::with_store(Arc::clone(
            &decoder_store,
        )));
        Self {
            inner: Arc::new(Inner {
                frames,
                decoder_store,
                preset_doc: RwLock::new(preset),
                return_preset: std::sync::Mutex::new(None),
                return_source: std::sync::Mutex::new(None),
                trunk_session: std::sync::Mutex::new(None),
                loaded_slug: std::sync::Mutex::new(None),
                source_config: RwLock::new(source),
                patch_gate: Mutex::new(()),
                sweep_gate: Mutex::new(()),
                profile: RwLock::new(Profile::default()),
                pipeline: Mutex::new(None),
                tick_period,
                device_cache: DeviceCache::new(),
                captures,
                run_intent: std::sync::atomic::AtomicBool::new(false),
                radio: std::sync::Mutex::new(supervisor::RadioState::default()),
                health_kick: tokio::sync::Notify::new(),
            }),
            logs: None,
            presets_dir: None,
            user_presets_dir: None,
            captures_dir: None,
            view_bridge: crate::view_bridge::ViewBridge::default(),
            event_plane: None,
        }
    }

    #[must_use]
    pub fn with_event_plane(mut self, plane: crate::event_plane::EventPlane) -> Self {
        self.event_plane = Some(plane);
        self
    }

    #[must_use]
    pub fn event_plane(&self) -> Option<&crate::event_plane::EventPlane> {
        self.event_plane.as_ref()
    }

    #[must_use]
    pub fn device_cache(&self) -> &DeviceCache {
        &self.inner.device_cache
    }

    /// Shared `/api/ui-views/:pane` ↔ `/ws/ui-views` broker.
    #[must_use]
    pub fn view_bridge(&self) -> &crate::view_bridge::ViewBridge {
        &self.view_bridge
    }

    #[must_use]
    pub fn with_logs(mut self, logs: crate::log_stream::LogBroadcast) -> Self {
        self.logs = Some(logs);
        self
    }

    /// Point the browse/swap endpoints at a filesystem directory of
    /// preset JSON files.
    /// Point `GET /api/captures` at the curated `samples/` tree.
    #[must_use]
    pub fn with_captures_dir(mut self, dir: PathBuf) -> Self {
        self.captures_dir = Some(Arc::new(dir));
        self
    }

    /// The curated `samples/` tree, when configured.
    #[must_use]
    pub fn captures_dir(&self) -> Option<&std::path::Path> {
        self.captures_dir.as_deref().map(PathBuf::as_path)
    }

    #[must_use]
    pub fn with_user_presets_dir(mut self, dir: PathBuf) -> Self {
        self.user_presets_dir = Some(Arc::new(dir));
        self
    }

    /// The directory holding preset `name`: the user dir when it has
    /// `<name>.json`, else the shipped presets dir.
    fn preset_dir_for(&self, name: &str) -> Option<PathBuf> {
        if let Some(u) = self.user_presets_dir.as_ref() {
            if u.join(format!("{name}.json")).is_file() {
                return Some(u.as_ref().clone());
            }
        }
        self.presets_dir.as_ref().map(|a| a.as_ref().clone())
    }

    /// Save the running graph — the preset with every live param edit
    /// folded in — as user preset `name`. Refuses to shadow a shipped
    /// preset, and to overwrite an existing user preset unless asked.
    pub async fn save_user_preset(
        &self,
        name: &str,
        label: Option<String>,
        description: Option<String>,
        overwrite: bool,
    ) -> Result<PresetEntry, AppError> {
        let dir = self
            .user_presets_dir
            .as_ref()
            .ok_or_else(|| {
                AppError::unavailable(
                    "PRESET_SAVE_DISABLED",
                    "no user presets dir (start ferrited with --state-dir or --user-presets-dir)",
                )
            })?
            .as_ref()
            .clone();
        if !is_valid_preset_name(name) {
            return Err(AppError::bad_request(
                "PRESET_NAME_INVALID",
                format!("invalid preset name {name:?}: must match [A-Za-z0-9_-]+"),
            ));
        }
        if let Some(shipped) = self.presets_dir.as_ref() {
            if shipped.join(format!("{name}.json")).is_file() {
                return Err(AppError::conflict(
                    "PRESET_NAME_TAKEN",
                    format!("{name:?} is a shipped preset — pick another name"),
                ));
            }
        }
        let path = dir.join(format!("{name}.json"));
        if path.is_file() && !overwrite {
            return Err(AppError::conflict(
                "PRESET_EXISTS",
                format!("user preset {name:?} exists — pass overwrite to replace it"),
            ));
        }
        let mut doc = self.get_flowgraph().await;
        doc.name = name.to_string();
        if label.is_some() {
            doc.label = label;
        } else if let Some(l) = doc.label.take() {
            doc.label = Some(format!("{l} (saved)"));
        }
        if description.is_some() {
            doc.description = description;
        }
        doc.catalog_visible = None;
        let json = serde_json::to_vec_pretty(&doc)
            .map_err(|e| AppError::internal("PRESET_SAVE_FAILED", format!("serialize: {e}")))?;
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, json))
            .map_err(|e| {
                AppError::internal(
                    "PRESET_SAVE_FAILED",
                    format!("write {}: {e}", path.display()),
                )
            })?;
        tracing::info!(target: "ai::activity", preset = %name, path = %path.display(), "preset saved");
        Ok(PresetEntry {
            name: name.to_string(),
            label: doc.label,
            description: doc.description,
            user: true,
        })
    }

    #[must_use]
    pub fn with_presets_dir(mut self, dir: PathBuf) -> Self {
        self.presets_dir = Some(Arc::new(dir));
        self
    }

    #[must_use]
    pub fn logs(&self) -> Option<&crate::log_stream::LogBroadcast> {
        self.logs.as_ref()
    }

    #[must_use]
    pub fn subscribe(&self) -> mpsc::Receiver<FrameBytes> {
        self.inner.frames.subscribe(DEFAULT_SUBSCRIBER_CAPACITY)
    }

    /// The shared decoder store (REST snapshot, WS-mirror feed, MCP).
    #[must_use]
    pub fn decoder_store(&self) -> Arc<crate::decoder_store::DecoderStore> {
        Arc::clone(&self.inner.decoder_store)
    }

    /// The shared capture-job registry. The capture state machines in
    /// [`crate::capture`] reach it through this accessor (they can't see
    /// `inner` from a sibling module).
    #[must_use]
    pub fn captures(&self) -> Arc<crate::capture::CaptureRegistry> {
        Arc::clone(&self.inner.captures)
    }

    pub async fn status(&self) -> PipelineStatus {
        if self.inner.pipeline.lock().await.is_some() {
            PipelineStatus::Running
        } else {
            PipelineStatus::Stopped
        }
    }

    /// The doc the running runtime is actually executing, or `None`
    /// when stopped. The single reader-of-record while live — callers
    /// overlay these params via [`overlay_live_params`] so reads
    /// reflect the runtime, not the staged `preset_doc`.
    pub(crate) async fn applied_doc_if_running(&self) -> Option<FlowgraphDoc> {
        let guard = self.inner.pipeline.lock().await;
        match guard.as_ref() {
            Some(mount) => mount.applied_doc_snapshot().await,
            None => None,
        }
    }

    /// Compose `preset + source` into a runnable flowgraph with every
    /// stage of the standard pipeline applied: source merge, narrow-FFT
    /// tap injection, profile overlay, voice-transcribe overlay. Five
    /// callers used to hand-roll this dance; skipping any one of the
    /// injections silently diverged the running pipeline from what
    /// /api/pipeline/blocks reports. Callers handle their own
    /// preset/source acquisition (some need overrides) — this helper
    /// owns the *order* and the lock on `profile`.
    async fn compose_full(
        &self,
        preset: &FlowgraphDoc,
        source: &SourceConfig,
    ) -> Result<FlowgraphDoc> {
        let mut composed =
            compose_source(preset, source).map_err(|e| anyhow!("compose preset+source: {e}"))?;
        // Remove the zero-IF DC spike at the IQ stream (hardware sources
        // only) BEFORE the FFT taps split, so the spike is gone from the
        // wideband + narrow FFT and the watchlist consistently.
        inject_dc_block_taps(&mut composed);
        inject_narrow_fft_taps(&mut composed);
        // Strongest-signal watchlist on the wideband FFT — synthesised for
        // every preset with a `ui:fft`, rather than hand-wired per preset.
        inject_signal_list_taps(&mut composed);
        let profile = self.inner.profile.read().await;
        // Registry-aware so the Browser/Server placement cut keeps
        // NativeOnly/WasmOnly blocks on the side they can actually run.
        apply_profile(&mut composed, &profile, &InventorySpecRegistry);
        inject_voice_transcribe(&mut composed, &profile);
        crate::images::set_image_dirs(&mut composed, self);
        Ok(composed)
    }

    pub async fn get_flowgraph(&self) -> FlowgraphDoc {
        // Drop the preset_doc read guard before touching the pipeline
        // lock — canonical order is pipeline → preset_doc, never the
        // reverse.
        let mut doc = self.inner.preset_doc.read().await.clone();
        if let Some(applied) = self.applied_doc_if_running().await {
            overlay_live_params(&mut doc, &applied);
        }
        doc
    }

    pub async fn get_source(&self) -> SourceConfig {
        self.inner.source_config.read().await.clone()
    }

    /// Snapshot of the runtime [`Profile`]. Returned by `GET /api/profile`
    /// and read every time the pipeline is (re)composed; defaults to
    /// audio-enabled + no placement override.
    pub async fn get_profile(&self) -> Profile {
        self.inner.profile.read().await.clone()
    }

    /// Replace the profile. Subsequent preset loads / patches /
    /// reconfigures apply the new value. The currently-running
    /// pipeline keeps the old doc until a reconfigure or restart.
    pub async fn set_profile(&self, new_profile: Profile) {
        *self.inner.profile.write().await = new_profile;
    }

    /// Set the profile and recompose the running graph under it — the
    /// `PATCH /api/profile` transaction. Rolls the profile back when the
    /// recompose fails, so later preset loads don't inherit a bad state.
    pub async fn apply_profile(&self, profile: Profile) -> Result<()> {
        let prev = self.get_profile().await;
        self.set_profile(profile).await;
        let current = self.get_flowgraph().await;
        if let Err(e) = self.patch_flowgraph(current).await {
            self.set_profile(prev).await;
            return Err(e);
        }
        Ok(())
    }

    /// Walk the current preset+source's node-half split and surface every
    /// `ui:<name>` sink with the `stream_id` env_split allocated for it.
    /// The client uses this to subscribe to the right frame streams
    /// without reimplementing the allocator.
    pub async fn ui_sinks(&self) -> Result<Vec<UiSink>> {
        let preset = self.inner.preset_doc.read().await.clone();
        let source = self.inner.source_config.read().await.clone();
        let composed = self.compose_full(&preset, &source).await?;
        let node_half = split_for_environment(&composed, Environment::Node, &InventorySpecRegistry)
            .map_err(|e| anyhow!("env_split: {e}"))?;
        let mut out = Vec::new();
        for decl in node_half.blocks.values() {
            // Decoder event sinks are `EventStore` blocks now (feeding the
            // DecoderStore, not a WS stream). Still advertise them — keyed
            // by their `kind`, payload_type `decodes` — so the UI knows
            // which decoder views/panels the active preset offers (it reads
            // the data from the mirror, not a stream_id).
            if decl.type_name == "EventStore" {
                if let Some(kind) = decl
                    .params
                    .as_ref()
                    .and_then(|p| p.get("kind"))
                    .and_then(|v| v.as_str())
                {
                    out.push(UiSink {
                        name: kind.to_string(),
                        stream_id: 0,
                        payload_type: "decodes",
                    });
                }
                continue;
            }
            let payload_type = match decl.type_name.as_str() {
                "WsBridgeTx" => "IqF32",
                "WsBridgeTxF32" => "F32",
                "WsBridgeTxFftU8" => "FftU8",
                _ => continue,
            };
            let params = decl.params.as_ref().and_then(|p| p.as_object());
            let Some(params) = params else { continue };
            let Some(name) = params.get("ui_name").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(stream_id) = params.get("stream_id").and_then(|v| v.as_u64()) else {
                continue;
            };
            out.push(UiSink {
                name: name.to_string(),
                stream_id: stream_id as u32,
                payload_type,
            });
        }
        out.sort_by_key(|s| s.stream_id);
        Ok(out)
    }

    /// The authoritative **browser-half** of the current composed
    /// flowgraph: `compose_full(preset, source)` carved for
    /// [`Environment::Browser`]. This is the doc the in-browser WASM
    /// runtime should run *verbatim* — same `compose_full` + same
    /// `split_for_environment` that produced the running node half, so
    /// the two halves' auto-inserted `WsBridge` stream IDs are guaranteed
    /// to line up (they're allocated positionally from one shared wire
    /// list; see `env_split.rs`).
    ///
    /// Replaces the browser's former habit of independently re-deriving
    /// its graph from the raw preset (`composeSource` + a partial mirror
    /// of `inject_voice_transcribe`, with **no** `apply_profile`). That
    /// mirror diverged from the node under any non-`Balanced` split — the
    /// audio bridge landed on a different stream slot, so server-side
    /// transcription got no browser audio. Sourcing the half from here
    /// makes divergence structurally impossible.
    ///
    /// NativeOnly blocks (the `src`, node demod chain, `SherpaTranscribe`)
    /// resolve node-side and are stripped, so the returned doc only
    /// contains browser-runnable blocks plus the `WsBridgeRx*` receivers —
    /// instantiable by the WASM registry, which omits the native types.
    pub async fn browser_half(&self) -> Result<FlowgraphDoc> {
        let preset = self.inner.preset_doc.read().await.clone();
        let source = self.inner.source_config.read().await.clone();
        let composed = self.compose_full(&preset, &source).await?;
        split_for_environment(&composed, Environment::Browser, &InventorySpecRegistry)
            .map_err(|e| anyhow!("env_split (browser half): {e}"))
    }

    /// Query the live driver state for the `src` block. Returns `None`
    /// when the pipeline is stopped or the source is not a SoapySource.
    /// Used by `PATCH /api/source` to include the post-apply snapshot in
    /// the response so the UI can reconcile its optimistic params.
    pub async fn source_readback(&self) -> Option<SoapyReadback> {
        let pipeline = self.inner.pipeline.lock().await;
        if let Some(mount) = pipeline.as_ref() {
            mount.source_readback().await
        } else {
            None
        }
    }

    /// Walk the current composed preset (preset + source merged) and
    /// surface every block with its full spec and current param values.
    /// The list is pre-split, so both node and browser blocks appear —
    /// the UI renders controls for all of them via one dispatcher.
    ///
    /// Iteration order follows `FlowgraphDoc::blocks` (a `BTreeMap`), so
    /// the response is deterministic across calls.
    pub async fn list_blocks(&self) -> Result<Vec<PipelineBlock>> {
        let preset = self.inner.preset_doc.read().await.clone();
        let source = self.inner.source_config.read().await.clone();
        let mut composed = self.compose_full(&preset, &source).await?;
        // While the pipeline is live the runtime is the reader-of-
        // record: overlay its applied node-block params so an
        // interactive edit shows here without a preset_doc mirror-back.
        if let Some(applied) = self.applied_doc_if_running().await {
            overlay_live_params(&mut composed, &applied);
        }
        let mut out = Vec::with_capacity(composed.blocks.len());
        for (id, decl) in &composed.blocks {
            let Some(entry) = registry::find(&decl.type_name) else {
                // Unregistered type — preset authoring error. Skip rather
                // than fail; the `/api/pipeline` endpoint already reports
                // compose/start errors through its own path.
                tracing::warn!(block_id = %id, type_name = %decl.type_name,
                    "block type not in registry — omitting from /api/pipeline/blocks");
                continue;
            };
            let spec: BlockSchemaDto = entry.spec().into();
            let placement = match decl.placement {
                Some(Environment::Node) => "node",
                Some(Environment::Browser) => "browser",
                None => spec.placement,
            };
            out.push(PipelineBlock {
                id: id.clone(),
                type_name: decl.type_name.clone(),
                placement,
                spec,
                values: decl.params.clone().unwrap_or(serde_json::Value::Null),
            });
        }
        Ok(out)
    }

    /// Apply a params delta to the `src` block, returning the plan plus
    /// operator-facing notes about what was skipped or overridden.
    ///
    /// `settings` (driver `writeSetting` pairs) is merged **per key** into
    /// the stored map (a `null` value deletes a key; numbers/bools are
    /// stringified, the SoapySDR convention) instead of replacing it, and
    /// no-op keys are dropped before the patch: a key already stored with
    /// that value, or — for settings that mirror a gain element
    /// ([`ferrite_sdr_tables::setting_gain_element`], e.g. SDRplay
    /// `rfgain_sel` ↔ `RFGR`) — a key the hardware already reads back at
    /// that value. A settings change costs a full source restart, so a
    /// no-op one used to cost seconds of dead air for nothing. A write
    /// that ends up empty returns a no-op plan without touching the radio.
    pub async fn apply_src_params(
        &self,
        mut delta: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(Option<ReconfigurePlan>, Vec<String>)> {
        // Sweep knobs belong to the stepped preset, not to the operator's
        // radio config: stage them in the placeholder (so a recompose keeps
        // them) and hand them to the running sweep live.
        let sweep: serde_json::Map<String, serde_json::Value> = delta
            .iter()
            .filter(|(k, _)| SWEEP_KEYS.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if !sweep.is_empty() {
            delta.retain(|k, _| !SWEEP_KEYS.contains(&k.as_str()));
            let plan = self.apply_sweep_params(sweep).await?;
            if delta.is_empty() {
                return Ok((plan, Vec::new()));
            }
        }
        let current = self.inner.source_config.read().await.clone();
        let mut notes = Vec::new();
        if let Some(new_settings) = delta.remove("settings") {
            let serde_json::Value::Object(new_settings) = new_settings else {
                bail!("settings must be an object of writeSetting key → string value");
            };
            let cur_settings = current
                .params
                .get("settings")
                .and_then(serde_json::Value::as_object)
                .cloned()
                .unwrap_or_default();
            let driver = ferrite_sdr_tables::driver_key(
                current
                    .params
                    .get("args")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
            );
            let needs_readback = new_settings
                .keys()
                .any(|k| ferrite_sdr_tables::setting_gain_element(&driver, k).is_some());
            let readback = if needs_readback {
                self.source_readback().await
            } else {
                None
            };
            let (merged, mut skipped) = merge_source_settings(
                &cur_settings,
                new_settings,
                &driver,
                readback.as_ref().map(|rb| &rb.gain_elements),
            )?;
            notes.append(&mut skipped);
            if merged != cur_settings {
                delta.insert("settings".into(), serde_json::Value::Object(merged));
            }
        }
        // Drop keys whose value is already stored — same rule as settings,
        // so a pure no-op write never reaches the runtime — unless the
        // hardware disagrees with the stored value (a stored `rfgain_sel`
        // re-applied on a restart moves the dial's LNA state, so `gain_db
        // 40` stored can read back 36): then the write is the operator
        // re-asserting it, and it goes through.
        if let Some(cur) = current.params.as_object() {
            let stale = if delta.keys().any(|k| HW_CHECKED_KEYS.contains(&k.as_str())) {
                self.source_readback().await
            } else {
                None
            };
            delta.retain(|k, v| {
                cur.get(k) != Some(v) || stale.as_ref().is_some_and(|rb| hardware_differs(rb, k, v))
            });
        }
        if delta.is_empty() {
            let running = self.inner.pipeline.lock().await.is_some();
            let plan = running.then(|| ReconfigurePlan {
                changes: Vec::new(),
                structural: Vec::new(),
                overall: ferrite_blocks::ReconfigureScope::SelfBlock,
            });
            return Ok((plan, notes));
        }
        let merged = merge_into_params(current, delta);
        let plan = self.patch_source(merged).await?;
        Ok((plan, notes))
    }

    /// Stage sweep knobs in the preset's `src` placeholder and, while a
    /// stepped source runs, apply them to it live (the pass restarts).
    async fn apply_sweep_params(
        &self,
        sweep: serde_json::Map<String, serde_json::Value>,
    ) -> Result<Option<ReconfigurePlan>> {
        {
            let mut doc = self.inner.preset_doc.write().await;
            if !ferrite_runtime::wants_stepped(&doc) {
                bail!("sweep parameters need the spectrum analyzer (a stepped preset) loaded");
            }
            if let Some(block) = doc.blocks.get_mut(SOURCE_ID) {
                let mut merged = match block.params.take() {
                    Some(serde_json::Value::Object(m)) => m,
                    _ => serde_json::Map::new(),
                };
                for (k, v) in &sweep {
                    merged.insert(k.clone(), v.clone());
                }
                block.params = Some(serde_json::Value::Object(merged));
            }
        }
        let pipeline = self.inner.pipeline.lock().await;
        let Some(mount) = pipeline.as_ref() else {
            return Ok(None);
        };
        let plan = mount
            .live_reconfigure_block(SOURCE_ID, serde_json::Value::Object(sweep.clone()))
            .await?;
        drop(pipeline);
        self.publish_params(SOURCE_ID, &sweep);
        Ok(Some(plan))
    }

    /// Notes for settings the hardware no longer honours: a stored setting
    /// that mirrors a gain element (SDRplay `rfgain_sel` ↔ `RFGR`) but
    /// reads back different — the `gain_db` dial picks the LNA state
    /// itself, so a later dial write silently overrides an explicit
    /// `rfgain_sel`. Surfaced in write responses so the caller sees it.
    pub async fn source_setting_notes(&self, readback: Option<&SoapyReadback>) -> Vec<String> {
        let Some(rb) = readback else {
            return Vec::new();
        };
        let src = self.inner.source_config.read().await.clone();
        let driver = ferrite_sdr_tables::driver_key(
            src.params
                .get("args")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default(),
        );
        let Some(settings) = src
            .params
            .get("settings")
            .and_then(serde_json::Value::as_object)
        else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        for (k, v) in settings {
            let Some(elem) = ferrite_sdr_tables::setting_gain_element(&driver, k) else {
                continue;
            };
            let (Some(want), Some(have)) = (
                v.as_str().and_then(|s| s.trim().parse::<f64>().ok()),
                rb.gain_elements.get(elem).copied(),
            ) else {
                continue;
            };
            if (want - have).abs() >= 0.5 {
                notes.push(format!(
                    "settings.{k}={want} is stored but hardware {elem} reads {have}: the gain_db dial \
                     sets the LNA state itself and overrode it. Write settings.{k} alone after gain_db \
                     to pin it, or pick the gain_db that lands the {elem} you want."
                ));
            }
        }
        notes
    }

    /// Apply a params delta to one block by id. Dispatches by id:
    ///
    /// - `id == "src"` — merge delta into `SourceConfig.params` and
    ///   delegate to [`patch_source`], which picks hot-apply vs rebuild.
    /// - any other id — while the pipeline is **running**, apply the
    ///   delta to the runtime only via
    ///   [`PresetMount::live_reconfigure_block`] (which itself falls
    ///   back to a block-scoped rebuild when the block can't hot-apply).
    ///   The runtime's `applied_doc` is the single writer while live;
    ///   there is no `preset_doc` mirror-back (reads go through
    ///   `applied_doc` — see [`Self::list_blocks`] / [`get_flowgraph`]
    ///   — and [`Self::stop`] folds the final live state back into
    ///   `preset_doc` once). While **stopped**, stage the delta into
    ///   `preset_doc` via [`patch_flowgraph`] so the next start composes
    ///   with it.
    ///
    /// The delta is a JSON object; keys present replace, keys absent
    /// stay. Returns the same reconfigure plan shape as the other patch
    /// paths so `POST /api/pipeline/blocks/{id}/params` can share its
    /// response type.
    ///
    /// The hot-path branch for non-source blocks is what keeps
    /// interactive controls from rebuilding the world on every tick —
    /// e.g. channelizer `freq_shift_hz` is declared `SelfBlock`, so
    /// dragging the VFO retunes the baseband-shift without restarting
    /// the source.
    pub async fn apply_block_params(
        &self,
        id: &str,
        delta: serde_json::Value,
    ) -> Result<Option<ReconfigurePlan>> {
        let delta_obj = delta
            .as_object()
            .ok_or_else(|| anyhow!("params delta must be a JSON object"))?
            .clone();

        if id == SOURCE_ID {
            return Ok(self.apply_src_params(delta_obj).await?.0);
        }

        // Is this block on the browser half? Cross-env presets place
        // demod/decim/audio-sink on `placement: "browser"` — `env_split`
        // strips them from the node runtime, so `live_reconfigure_block`
        // against the node half would always error with "no block X in
        // runtime". For browser-placed blocks we just mirror the delta
        // into preset_doc and return a no-op plan; the browser runtime
        // picks up the change the next time it's loaded with a fresh
        // composed doc. (Live-update of browser blocks without a reload
        // is a follow-up — it needs a new reconfigureBlock message on
        // the runner protocol.)
        let is_browser_block = self
            .inner
            .preset_doc
            .read()
            .await
            .blocks
            .get(id)
            .and_then(|b| b.placement)
            .map(|p| matches!(p, ferrite_runtime::Environment::Browser))
            .unwrap_or(false);

        // Fast path: when the pipeline is running and the block lives
        // on the node side, try the block's live update. The runtime's
        // live_reconfigure_block internally falls back to a block-scoped
        // reconfigure_block on Ok(false) from apply_live_params, so a
        // non-live key still lands correctly — we only need
        // patch_flowgraph when there's no running pipeline at all.
        if !is_browser_block {
            let pipeline = self.inner.pipeline.lock().await;
            if let Some(mount) = pipeline.as_ref() {
                // Single writer while live: the runtime's applied_doc.
                // The old per-edit preset_doc mirror-back (a nested
                // write held under the pipeline lock) was the desync
                // window / lock-order hazard the cleanup audit hit —
                // it's gone. Reads go through applied_doc; stop() folds
                // the final live state back into preset_doc once.
                let epoch_before = self.epoch();
                let plan = mount
                    .live_reconfigure_block(id, serde_json::Value::Object(delta_obj.clone()))
                    .await?;
                drop(pipeline);
                self.publish_params(id, &delta_obj);
                if self.epoch() != epoch_before {
                    // The live path fell back to a rebuild — new epoch,
                    // new graph record.
                    self.publish_graph().await;
                }
                // A VFO move changes where decodes are heard.
                self.refresh_rf_ctx().await;
                return Ok(Some(plan));
            }
        }

        // Pipeline stopped — just stage the edit in the preset doc; the
        // next start() will compose with the new value.
        let mut new_doc = self.inner.preset_doc.read().await.clone();
        let block = new_doc
            .blocks
            .get_mut(id)
            .ok_or_else(|| anyhow!("no block {id:?} in preset"))?;
        let mut merged = match block.params.take() {
            Some(serde_json::Value::Object(m)) => m,
            _ => serde_json::Map::new(),
        };
        for (k, v) in &delta_obj {
            merged.insert(k.clone(), v.clone());
        }
        block.params = Some(serde_json::Value::Object(merged));
        // Browser-placed blocks (and stopped node blocks) stage here;
        // the params record is what a running browser half applies
        // without waiting for a reload.
        self.publish_params(id, &delta_obj);
        self.patch_flowgraph(new_doc).await
    }

    /// Enumerate every `*.json` preset file in [`Self::presets_dir`].
    /// Each entry carries the on-disk basename (minus `.json`) as
    /// `name` plus the doc's `label`/`description`. Files that fail to
    /// parse are skipped with a warning — one bad file shouldn't hide
    /// the rest. Returns an empty list when no presets dir is set.
    pub async fn list_presets(&self) -> Result<Vec<PresetEntry>> {
        let shipped = self.presets_dir.as_ref().map(|a| a.as_ref().clone());
        let user = self.user_presets_dir.as_ref().map(|a| a.as_ref().clone());
        let entries = tokio::task::spawn_blocking(move || -> Result<Vec<PresetEntry>> {
            let mut out = match shipped {
                Some(d) => scan_presets(&d)?,
                None => Vec::new(),
            };
            if let Some(u) = user {
                let mut mine = scan_presets(&u)?;
                for e in &mut mine {
                    e.user = true;
                }
                out.extend(mine);
            }
            out.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(out)
        })
        .await
        .map_err(|e| anyhow!("presets scan task panicked: {e}"))??;
        Ok(entries)
    }

    /// Read the named preset's full JSON from [`Self::presets_dir`].
    /// `name` must match `[A-Za-z0-9_-]+` (same rule as
    /// [`Self::load_preset_by_name`]) — anything with path separators
    /// or `..` is rejected without touching disk. Returns the raw
    /// `serde_json::Value` so callers can surface every field the
    /// preset declares (label, description, ai_notes, blocks, wires,
    /// signal_wiki_url, …) without re-typing the schema.
    pub async fn read_preset_doc(&self, name: &str) -> Result<serde_json::Value> {
        let dir = self
            .preset_dir_for(name)
            .ok_or_else(|| anyhow!("presets browser not configured"))?;
        if !is_valid_preset_name(name) {
            return Err(anyhow!(
                "invalid preset name {name:?}: must match [A-Za-z0-9_-]+"
            ));
        }
        let path = dir.join(format!("{name}.json"));
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| anyhow!("parse {}: {e}", path.display()))
            }
            // No file by that name: it may be a variant slug (`${base}-${id}`,
            // the form `/api/presets` lists and `/api/preset` loads). Resolve
            // it the same way the loader does and hand back the patched doc,
            // so detail → load agree on what a slug means.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let slug = name.to_string();
                let doc = tokio::task::spawn_blocking(move || resolve_preset_doc(&dir, &slug))
                    .await
                    .map_err(|e| anyhow!("preset resolve task panicked: {e}"))??;
                serde_json::to_value(doc).map_err(|e| anyhow!("serialize preset {name:?}: {e}"))
            }
            Err(e) => Err(anyhow!("read {}: {e}", path.display())),
        }
    }

    /// Enumerate replayable captures under [`Self::captures_dir`].
    /// Empty when no captures dir is configured.
    pub async fn list_captures(&self) -> Result<Vec<CaptureEntry>> {
        let Some(dir) = self.captures_dir.as_ref().map(|a| a.as_ref().clone()) else {
            return Ok(Vec::new());
        };
        let entries = tokio::task::spawn_blocking(move || scan_captures(&dir))
            .await
            .map_err(|e| anyhow!("captures scan task panicked: {e}"))??;
        Ok(entries)
    }

    /// Load preset `name` from [`Self::presets_dir`] and swap it in via
    /// [`Self::patch_flowgraph`]. Rejects names that aren't plain
    /// basenames (anything containing path separators or `..`).
    pub async fn load_preset_by_name(
        &self,
        name: &str,
    ) -> Result<(FlowgraphDoc, Option<ReconfigurePlan>)> {
        let dir = self
            .preset_dir_for(name)
            .ok_or_else(|| anyhow!("presets browser not configured"))?;
        if !is_valid_preset_name(name) {
            return Err(anyhow!(
                "invalid preset name {name:?}: must match [A-Za-z0-9_-]+"
            ));
        }
        let slug = name.to_string();
        let doc = tokio::task::spawn_blocking(move || resolve_preset_doc(&dir, &slug))
            .await
            .map_err(|e| anyhow!("preset resolve task panicked: {e}"))??;
        let mode = ferrite_runtime::radio_mode(&doc).is_some();
        let current = self.inner.preset_doc.read().await.clone();
        if mode && ferrite_runtime::radio_mode(&current).is_none() {
            // Entering a radio-owning mode (analyzer, trunk): remember
            // the receiver — preset and source — to return to.
            let back = self
                .loaded_slug()
                .filter(|slug| slug_names_doc(slug, &current.name))
                .unwrap_or_else(|| current.name.clone());
            *self
                .inner
                .return_preset
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(back);
            *self
                .inner
                .return_source
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(self.inner.source_config.read().await.clone());
        }
        // A mode pins its own rate (force_params); adopting it would
        // leave the operator's radio at 10 MS/s when they come back.
        if !mode {
            self.adopt_preset_source_rate(&doc).await;
        } else if !ferrite_runtime::wants_stepped(&doc) && current.name != doc.name {
            // A streaming mode (trunk) is a place, not a filter: its
            // window is the preset's own centre / rate / filter, on the
            // station's antenna and gain for that centre. A receiver
            // preset's `src` values stay hints (the live tuning wins).
            self.adopt_mode_source(&doc).await;
        }
        let plan = self.patch_flowgraph(doc.clone()).await?;
        if ferrite_runtime::radio_mode(&doc) == Some("trunk")
            && ferrite_runtime::radio_mode(&current) != Some("trunk")
        {
            self.trunk_entered(&doc).await;
        }
        *self
            .inner
            .loaded_slug
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name.to_string());
        Ok((doc, plan))
    }

    /// The source a streaming radio-mode preset declares — `src`
    /// centre / rate / bandwidth — plus the station profile's antenna /
    /// gain row for that centre, applied to the operator's source (which
    /// `return_from_mode` restores). Best effort: a failure leaves the
    /// live source and is logged.
    async fn adopt_mode_source(&self, doc: &FlowgraphDoc) {
        let Some(p) = doc
            .blocks
            .get(SOURCE_ID)
            .and_then(|b| b.params.as_ref())
            .and_then(serde_json::Value::as_object)
        else {
            return;
        };
        let mut delta = serde_json::Map::new();
        for k in ["center_freq_hz", "sample_rate_hz", "bandwidth_hz"] {
            if let Some(v) = p.get(k).filter(|v| v.is_number()) {
                delta.insert(k.to_string(), v.clone());
            }
        }
        if let Some(centre) = p.get("center_freq_hz").and_then(serde_json::Value::as_f64) {
            let station = crate::station::load(&self.inner.decoder_store);
            if let Some(row) = station.band_for(centre) {
                delta.extend(row.src_params());
            }
        }
        if delta.is_empty() {
            return;
        }
        if let Err(e) = self.apply_src_params(delta).await {
            tracing::warn!(error = %format!("{e:#}"), preset = %doc.name, "mode preset: source not adopted");
        }
    }

    /// Where trunk following saves each call's speech: `<captures>/calls`,
    /// else under /tmp; absolute, so records' `path` works from anywhere.
    #[must_use]
    pub fn calls_dir(&self) -> String {
        let dir = self.captures_dir().map_or_else(
            || PathBuf::from("/tmp/ferrite-captures/calls"),
            |d| d.join("calls"),
        );
        let _ = std::fs::create_dir_all(&dir);
        std::fs::canonicalize(&dir)
            .unwrap_or(dir)
            .display()
            .to_string()
    }

    /// Entering trunk following (catalog, `trunk start`, AI — one path):
    /// a fresh call log (calls left open by an earlier run never got
    /// their `end`), recordings into [`Self::calls_dir`], and the session
    /// (`/api/trunk` status) from the preset's own control channel and
    /// centre.
    async fn trunk_entered(&self, doc: &FlowgraphDoc) {
        self.inner.decoder_store.reset_kind("trunk");
        let dir = self.calls_dir();
        let mut cc_hz = 0.0;
        for (id, b) in &doc.blocks {
            if b.type_name != "P25Trunk" {
                continue;
            }
            cc_hz = b
                .params
                .as_ref()
                .and_then(|p| p.get("cc_hz"))
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0);
            // The talkgroup text the follower's priority rules match.
            let names = crate::trs::talkgroup_texts(cc_hz);
            if let Err(e) = self
                .apply_block_params(
                    id,
                    serde_json::json!({ "record_dir": dir, "tg_text": names }),
                )
                .await
            {
                tracing::warn!(error = %format!("{e:#}"), "trunk: record_dir not set");
            }
        }
        let center_hz = self
            .inner
            .source_config
            .read()
            .await
            .params
            .get("center_freq_hz")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        self.set_trunk_session(Some(TrunkSession {
            cc_hz,
            center_hz,
            started_ms: crate::decoder_store::now_ms(),
        }));
    }

    /// The slug the running preset was loaded by, when it came through
    /// [`Self::load_preset_by_name`] (`None` for a boot `--flowgraph` or
    /// a hand-built graph — `doc.name` is the best name then).
    pub fn loaded_slug(&self) -> Option<String> {
        self.inner
            .loaded_slug
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Leave a radio-owning mode (the spectrum analyzer, trunk following):
    /// load the receiver preset that was running when it was entered
    /// (`wbfm` if none was recorded) and put the operator's source config
    /// back. A no-op returning the current doc when no mode is loaded.
    pub async fn return_from_mode(&self) -> Result<(FlowgraphDoc, Option<ReconfigurePlan>)> {
        let current = self.inner.preset_doc.read().await.clone();
        if ferrite_runtime::radio_mode(&current).is_none() {
            return Ok((current, None));
        }
        let name = self
            .inner
            .return_preset
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .unwrap_or_else(|| "wbfm".to_string());
        let source = self
            .inner
            .return_source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if ferrite_runtime::radio_mode(&current) == Some("trunk") {
            self.set_trunk_session(None);
        }
        let (doc, mut plan) = self.load_preset_by_name(&name).await?;
        if let Some(src) = source {
            if let Some(p) = self.patch_source(src).await? {
                plan = Some(p);
            }
        }
        Ok((doc, plan))
    }

    /// One sweep transaction owns both measurement and restoration.
    pub(crate) fn try_sweep(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        self.inner.sweep_gate.try_lock().ok()
    }

    /// True while a stepped preset (the spectrum analyzer) owns the radio.
    pub async fn stepped_active(&self) -> bool {
        ferrite_runtime::wants_stepped(&*self.inner.preset_doc.read().await)
    }

    /// The trunk-following session (`/api/trunk`): where the window and
    /// the control channel are, and when it began.
    pub fn trunk_session(&self) -> Option<TrunkSession> {
        *self
            .inner
            .trunk_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn set_trunk_session(&self, s: Option<TrunkSession>) {
        // Names come from the system whose control channel this is.
        if let Some(s) = &s {
            crate::trs::bind(s.cc_hz);
        }
        *self
            .inner
            .trunk_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = s;
    }

    /// The radio-owning mode in force (`analyzer`, `trunk`), if any.
    pub async fn mode_active(&self) -> Option<String> {
        ferrite_runtime::radio_mode(&*self.inner.preset_doc.read().await).map(str::to_string)
    }

    /// A preset's `src.sample_rate_hz` is a *requirement* of its DSP
    /// chain, not a suggestion: ft8 channelizes 2.4 MS/s ÷ 200 → 12 kHz
    /// by integer decimation, and at the 2 MS/s a fresh `select_device`
    /// lands on it gets 11 976 Hz — the decoder logs "input rate
    /// doesn't match" and every slot comes up empty, from the UI, the
    /// CLI and MCP alike (observed live 2026-10-10). `compose_source`
    /// merges the live config *over* the preset hint, so the hint never
    /// won on its own. Adopt it here, on the hardware source only (a
    /// replay's rate is the file's), through the same policy pass every
    /// other rate change gets (driver ceiling, IF bandwidth, notches),
    /// and store it *before* `patch_flowgraph` composes — one restart,
    /// not two.
    async fn adopt_preset_source_rate(&self, doc: &FlowgraphDoc) {
        let Some(wanted) = doc
            .blocks
            .get(SOURCE_ID)
            .and_then(|b| b.params.as_ref())
            .and_then(|p| p.get("sample_rate_hz"))
            .and_then(serde_json::Value::as_f64)
            .filter(|r| r.is_finite() && *r > 0.0)
        else {
            return;
        };
        let _gate = self.inner.patch_gate.lock().await;
        let current = self.inner.source_config.read().await.clone();
        if current.type_name != "SoapySource" {
            return;
        }
        let have = current
            .params
            .get("sample_rate_hz")
            .and_then(serde_json::Value::as_f64);
        if have.is_some_and(|h| (h - wanted).abs() < 0.5) {
            return;
        }
        let mut next = current.clone();
        if let Some(p) = next.params.as_object_mut() {
            p.insert("sample_rate_hz".into(), serde_json::json!(wanted));
        }
        self.apply_source_policy(&current, &mut next).await;
        tracing::info!(
            target: "ai::activity",
            preset = %doc.name,
            from = ?have,
            to = next.params.get("sample_rate_hz").and_then(serde_json::Value::as_f64),
            "preset-load: adopting the preset's source sample rate"
        );
        *self.inner.source_config.write().await = next;
    }

    /// Apply a new preset. If the pipeline is running, reconfigures it
    /// in place (composed with the current source) and returns the
    /// plan; otherwise stores the doc and returns `None`.
    pub async fn patch_flowgraph(&self, new_doc: FlowgraphDoc) -> Result<Option<ReconfigurePlan>> {
        let source = self.inner.source_config.read().await.clone();
        let composed = self.compose_full(&new_doc, &source).await?;
        let mut pipeline = self.inner.pipeline.lock().await;
        let plan = if let Some(mount) = pipeline.as_mut() {
            Some(mount.reconfigure(&composed).await?)
        } else {
            None
        };
        *self.inner.preset_doc.write().await = new_doc;
        drop(pipeline);
        self.publish_graph().await;
        Ok(plan)
    }

    /// Apply a new source config. Same rules as [`patch_flowgraph`].
    ///
    /// Fast path: when the new config has the same `type` as the current
    /// one and the params delta is a shallow top-level change, try
    /// [`PresetMount::live_reconfigure_block`] on the `src` block first.
    /// The block's `apply_live_params` decides whether it can honour the
    /// delta without a stream restart; if not, the runtime falls back to
    /// a full rebuild. This keeps the `PATCH /api/source` entry point
    /// behaviourally identical to `apply_block_params("src", delta)` —
    /// the frontend can send partial source-param edits through either.
    pub async fn patch_source(&self, new_source: SourceConfig) -> Result<Option<ReconfigurePlan>> {
        Ok(self.patch_source_outcome(new_source).await?.0)
    }

    /// Compare the effective config inside the patch gate, after source policy.
    pub(crate) async fn patch_source_outcome(
        &self,
        mut new_source: SourceConfig,
    ) -> Result<(Option<ReconfigurePlan>, bool)> {
        // One patch at a time — see `Inner::patch_gate`.
        let _gate = self.inner.patch_gate.lock().await;
        // Compute the delta in its own scope so the read guard drops
        // before we try to take the pipeline mutex or the source_config
        // write — Rust extends temporary lifetimes across an `if let`
        // body, which would otherwise deadlock with the write below.
        let (maybe_delta, changed) = {
            // Clone + drop the guard so the (async, cached) caps probe in
            // apply_source_policy never holds the source_config read lock.
            let current = self.inner.source_config.read().await.clone();
            // Fill the daemon-owned derived settings — anti-alias bandwidth
            // from the sample rate, SDRplay broadcast notches from the tuned
            // span — BEFORE the delta is computed, so every path (UI mouse,
            // /api/tune span-raise, ferrite-ctl, headless AI) gets them.
            self.apply_source_policy(&current, &mut new_source).await;
            (
                shallow_source_delta(&current, &new_source),
                current != new_source,
            )
        };
        if let Some(delta) = maybe_delta {
            let pipeline = self.inner.pipeline.lock().await;
            if let Some(mount) = pipeline.as_ref() {
                let delta_for_record = delta.clone();
                let bw_changed = delta.contains_key("bandwidth_hz");
                let plan = mount
                    .live_reconfigure_block(SOURCE_ID, serde_json::Value::Object(delta))
                    .await?;
                // The source-only path never recomposes, so the injected
                // SignalList would keep the old passband: push the new
                // floor span to it (a live, in-place param).
                if bw_changed {
                    let bw = new_source
                        .params
                        .get("bandwidth_hz")
                        .and_then(serde_json::Value::as_f64);
                    sync_signal_floor_span(mount, bw).await;
                }
                drop(pipeline);
                *self.inner.source_config.write().await = new_source;
                // The source is part of the graph record; a live retune
                // also lands as `params/src` so param-only consumers see it.
                self.publish_params(SOURCE_ID, &delta_for_record);
                self.publish_graph().await;
                self.refresh_rf_ctx().await;
                return Ok((Some(plan), changed));
            }
        }

        let preset = self.inner.preset_doc.read().await.clone();
        let composed = self.compose_full(&preset, &new_source).await?;
        let mut pipeline = self.inner.pipeline.lock().await;
        let plan = if let Some(mount) = pipeline.as_mut() {
            Some(mount.reconfigure(&composed).await?)
        } else {
            None
        };
        *self.inner.source_config.write().await = new_source;
        drop(pipeline);
        self.publish_graph().await;
        self.refresh_rf_ctx().await;
        Ok((plan, changed))
    }

    /// Fill the derived source settings the daemon owns: anti-alias
    /// `bandwidth_hz` (largest device-advertised filter ≤ the sample rate)
    /// and the SDRplay broadcast-notch `settings` (off inside the band
    /// you're receiving, on outside). Applied at the [`patch_source`]
    /// choke point so the UI, ferrite-ctl, and a headless AI all behave
    /// identically — none of them has to set BW or notches by hand.
    ///
    /// Only fills what the caller left implicit: a value the caller
    /// explicitly changed in *this* reconfigure (differs from `current`)
    /// wins. Writing an unchanged value is a no-op that `shallow_source_delta`
    /// suppresses, so a center-only retune stays a hot apply and the notch
    /// only forces a rebuild when the tune crosses a broadcast-band edge.
    ///
    /// [`patch_source`]: AppState::patch_source
    async fn apply_source_policy(&self, current: &SourceConfig, next: &mut SourceConfig) {
        if next.type_name != "SoapySource" {
            return; // software sources (Sine/File) have no caps to key off
        }
        let args = next
            .params
            .as_object()
            .and_then(|p| p.get("args"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        if args.is_empty() {
            return;
        }
        // A radio the operator selected stays in the device list even
        // when SoapyRemote's multicast discovery comes back empty.
        crate::device::note_remote_args(&args);
        // Cached after warm-up; a probe error/timeout must NOT block a
        // tune — skip the policy and keep the caller's params.
        let caps = match self.inner.device_cache.ensure_args(&args).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(
                    error = ?e,
                    "apply_source_policy: caps probe failed; skipping derived BW/notch"
                );
                return;
            }
        };
        // SoapyRemote: `driver=remote` names the transport. Stamp the
        // probed radio's key into the args (`remote:driver=sdrplay`) so
        // the compose-time policies that only see the args string —
        // `inject_dc_block`'s default, the dodge ratio fast path — key
        // on the real radio. Idempotent; a no-op for local drivers.
        if let Some(stamped) = ferrite_sdr_tables::with_remote_driver_hint(&args, &caps.driver_key)
        {
            if let Some(p) = next.params.as_object_mut() {
                p.insert("args".into(), serde_json::Value::String(stamped));
            }
        }
        // Pure decision logic (exhaustively unit-tested in `source_policy`).
        crate::source_policy::apply(current, next, &caps);
    }

    /// Start the pipeline if it isn't already running. Idempotent:
    /// re-calling while running is a no-op and returns `Ok(())`.
    pub async fn start(&self) -> Result<()> {
        self.inner
            .run_intent
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let res = self.start_inner().await;
        if let Err(e) = &res {
            // An unreachable remote radio keeps the intent: the radio
            // supervisor brings the pipeline up once the host answers
            // (what `RADIO_UNREACHABLE` promises). Any other failure is a
            // real "not running" — clear it so nothing retries a bad
            // config forever.
            if !ferrite_blocks::soapy_retry::is_remote_transport_error(&format!("{e:#}")) {
                self.inner
                    .run_intent
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }
        }
        res
    }

    /// `start` without touching the operator's run intent — the radio
    /// supervisor's restart, which must not resurrect an intent an
    /// operator stop just cleared.
    async fn start_inner(&self) -> Result<()> {
        let mut guard = self.inner.pipeline.lock().await;
        if guard.is_some() {
            return Ok(());
        }
        let preset = self.inner.preset_doc.read().await.clone();
        let source = self.inner.source_config.read().await.clone();
        let composed = self.compose_full(&preset, &source).await?;
        let mount = spawn_preset(
            &composed,
            self.inner.frames.clone(),
            self.inner.tick_period,
            Arc::clone(&self.inner.decoder_store),
        )?;
        *guard = Some(mount);
        drop(guard);
        self.publish_graph().await;
        self.publish_status("running");
        self.refresh_rf_ctx().await;
        Ok(())
    }

    /// Current graph epoch (bumped once per topology rebuild; stamped on
    /// every store record and every sample frame).
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.inner.decoder_store.epoch()
    }

    /// Fold the `graph` record: the composed doc, the browser half and
    /// its hash, the source, at the current epoch. The coherence record
    /// — a consumer rebuilds its half when the hash changes and filters
    /// frames by the epoch; nothing has to be fetched. Published after
    /// every mutation that can change the composed doc (preset, source,
    /// profile, start/stop). Compose failures are logged, not fatal: the
    /// mutation itself already succeeded or failed on its own terms.
    pub async fn publish_graph(&self) {
        let preset = self.inner.preset_doc.read().await.clone();
        let source = self.inner.source_config.read().await.clone();
        let composed = match self.compose_full(&preset, &source).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "publish_graph: compose failed");
                return;
            }
        };
        let browser_half =
            split_for_environment(&composed, Environment::Browser, &InventorySpecRegistry).ok();
        let hash = browser_half.as_ref().map(|d| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            serde_json::to_string(d).unwrap_or_default().hash(&mut h);
            format!("{:016x}", h.finish())
        });
        // The UI's pipeline view, so any tab (and any agent) follows a
        // mutation made anywhere — CLI, MCP, another tab — from records
        // alone: the preset doc with live params overlaid, the profile,
        // the ui sinks, and the source's capabilities (cache only — this
        // must never probe a radio).
        let flowgraph = self.get_flowgraph().await;
        let profile = self.get_profile().await;
        let ui_sinks = self.ui_sinks().await.ok();
        let source_caps = self.cached_source_caps(&source).await;
        self.inner.decoder_store.apply(
            "graph",
            serde_json::json!({
                "epoch": self.epoch(),
                "preset": preset.name,
                "composed": composed,
                "browser_half": browser_half,
                "browser_half_hash": hash,
                "source": source,
                "flowgraph": flowgraph,
                "profile": profile,
                "ui_sinks": ui_sinks,
                "source_caps": source_caps,
            }),
        );
        // Every block with its spec + current params (the controls the
        // UI renders). Its own kind: ~35 KB, and live param edits reach
        // consumers as `params/<block>` deltas instead of a re-publish.
        match self.list_blocks().await {
            Ok(blocks) => self.inner.decoder_store.apply(
                "blocks",
                serde_json::json!({ "epoch": self.epoch(), "blocks": blocks }),
            ),
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "publish_graph: list_blocks failed")
            }
        }
    }

    /// What `GET /api/source/capabilities` would answer, from the device
    /// cache only. `None` when a hardware source isn't cached yet.
    async fn cached_source_caps(&self, source: &SourceConfig) -> Option<serde_json::Value> {
        if source.type_name != "SoapySource" {
            return Some(serde_json::json!({ "kind": "software", "type_name": source.type_name }));
        }
        let args = source
            .params
            .get("args")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let caps = self.inner.device_cache.peek_args(args).await?;
        Some(serde_json::json!({
            "kind": "hardware",
            "type_name": source.type_name,
            "capabilities": caps,
        }))
    }

    /// Fold the `status` record (`running` / `stopped`).
    pub fn publish_status(&self, status: &str) {
        self.inner.decoder_store.apply(
            "status",
            serde_json::json!({ "status": status, "epoch": self.epoch() }),
        );
    }

    /// Fold a `params/<block>` record — the last live param delta applied
    /// to one block, at the current epoch. Browser-placed blocks apply
    /// these on receipt, which is how a UI knob, the CLI and an agent all
    /// drive the same block through one path.
    fn publish_params(&self, id: &str, delta: &serde_json::Map<String, serde_json::Value>) {
        // Keep the `blocks` snapshot current for clients that connect
        // later (they seed from it); connected ones get the delta below.
        self.inner.decoder_store.fold_block_params(id, delta);
        self.inner.decoder_store.apply(
            &format!("params/{id}"),
            serde_json::json!({ "block": id, "epoch": self.epoch(), "params": delta }),
        );
    }

    /// Tear down every loaded SoapySDR driver module and re-load them
    /// from the search path. Recovery path for when a driver wedges
    /// in-process (external `SoapySDRUtil --find` works but our
    /// enumerate hangs) and a full ferrited restart would be too
    /// disruptive.
    ///
    /// Refuses with an error if the pipeline is running, because a
    /// live source-block holds a `SoapySDRDevice` whose backing
    /// memory would dangle past `SoapySDR_unloadModules`. The
    /// device-capability cache is cleared first so the next
    /// enumerate re-probes against fresh driver state.
    ///
    /// Note: service-process drivers (SDRplay's `sdrplay_apiService`)
    /// often wedge on the service side, not in the driver module —
    /// `systemctl restart sdrplay` is the correct hammer there. This
    /// path is most useful for pure-library drivers (HackRF, RTL-SDR,
    /// etc.) whose state lives inside ferrited.
    pub async fn reload_devices(&self) -> Result<(), AppError> {
        if self.inner.pipeline.lock().await.is_some() {
            // Typed conflict — the route maps it to 409 by variant, no
            // message string-matching.
            return Err(AppError::conflict(
                "RELOAD_REFUSED_RUNNING",
                "cannot reload SoapySDR drivers while the pipeline is running — stop it first",
            ));
        }
        // A leaked (hung, unmakeable) handle or a probe thread still
        // inside a driver would be left pointing at unmapped code once
        // the modules unload — that is a crash, not a recovery.
        let leaked = ferrite_blocks::soapy_retry::leaked_handles();
        if leaked > 0 {
            return Err(AppError::conflict(
                "RELOAD_UNSAFE",
                format!(
                    "cannot reload SoapySDR drivers: {leaked} hung device handle(s) are still \
                     loaded (unmaking them would abort the daemon) — restart the SDR service \
                     and then ferrited instead"
                ),
            ));
        }
        let probes = crate::device::probes_in_flight();
        if probes > 0 {
            return Err(AppError::conflict(
                "RELOAD_UNSAFE",
                format!(
                    "cannot reload SoapySDR drivers: {probes} device probe(s) are still running \
                     inside a driver — wait for them to finish or restart ferrited"
                ),
            ));
        }
        self.inner.device_cache.clear().await;
        // dlclose/dlopen are blocking and contend on the C runtime's
        // mutex; off-runtime keeps the axum worker free.
        tokio::task::spawn_blocking(crate::device::reload_modules)
            .await
            .map_err(|e| {
                AppError::internal("RELOAD_FAILED", format!("module reload task panicked: {e}"))
            })?;
        tracing::info!("SoapySDR modules reloaded");
        Ok(())
    }

    /// Stop the running pipeline. Returns `true` if it was running,
    /// `false` if it was already stopped. Waits for the runtime task
    /// to join before returning so the caller knows the source device
    /// has been released.
    pub async fn stop(&self) -> bool {
        self.inner
            .run_intent
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.stop_with_status("stopped").await
    }

    /// Tear the pipeline down, publishing `status` as given — `stopped`
    /// for an operator stop, `recovering` when the radio supervisor
    /// cycles a dead radio (the operator's run intent is untouched).
    async fn stop_with_status(&self, status: &str) -> bool {
        let mut guard = self.inner.pipeline.lock().await;
        let Some(mount) = guard.take() else {
            return false;
        };
        // Clear the live-state kinds so a stopped pipeline reports
        // "stopped" (empty) rather than a frozen last frame. The diag
        // tick that fed them is about to end with the task.
        self.inner.decoder_store.reset_kind("flowdiag");
        self.inner.decoder_store.reset_kind("readback");
        // Fold the runtime's live param edits back into preset_doc —
        // the single deliberate writer that replaces the per-edit
        // mirror-back removed from apply_block_params. Snapshot before
        // teardown drops the runtime. Canonical lock order is preserved
        // (pipeline guard held, then preset_doc write, same as
        // patch_flowgraph), and this is the stop transition, not the
        // hot interactive path, so there is no lock-order hazard.
        let applied = mount.applied_doc_snapshot().await;
        // Destructure to take ownership of the handle for a graceful
        // shutdown; the other fields drop when the block ends.
        let PresetMount { handle, .. } = mount;
        if let Err(err) = handle.shutdown().await {
            tracing::warn!(?err, "preset pipeline shutdown returned error");
        }
        if let Some(applied) = applied {
            let mut doc = self.inner.preset_doc.write().await;
            overlay_live_params(&mut doc, &applied);
        }
        // Stop is a topology change too: frames of the old mount must
        // never be mistaken for a later start's. Bump under the guard (so
        // a racing start bumps after us), publish after releasing it —
        // the graph record reads the pipeline (live-param overlay).
        self.inner.decoder_store.bump_epoch();
        drop(guard);
        self.publish_graph().await;
        self.publish_status(status);
        true
    }

    /// Single tuning intent — "listen at `freq_hz`". Encodes the
    /// DC-spike dodge (zero-IF radios produce a bright line at the
    /// source's centre; HackRF has nothing to remove it) and the
    /// channelizer-aware "already in range" check, so every caller (UI
    /// tuner-Enter, band-preset rx/tune, ferrite-ctl tune, AI tune)
    /// gets identical behaviour without re-implementing the math.
    ///
    /// Behaviour:
    /// 1. If `span_hz` is given and exceeds the current sample rate,
    ///    raise the source rate to span. Drivers clamp/snap to their
    ///    own ladders inside `SoapySource::apply_live_params`.
    /// 2. Find the first `Channelizer` in the composed preset and read
    ///    its `output_rate_hz` (channel passband). If none exists the
    ///    dodge is skipped and `src.center_freq_hz` is just set to the
    ///    target directly.
    /// 3. Keepout = `0.4 × output_rate_hz`. If `|freq_hz - src_center|
    ///    ≤ keepout`, keep `src_center` parked and only retune
    ///    `chan.freq_shift_hz`. Otherwise snap `src_center` so the
    ///    target sits `offset_ratio × output_rate_hz` off centre — i.e.
    ///    the spike lands outside the demodulated channel.
    ///
    /// `offset_ratio` is `None` for the common case — the daemon fills the
    /// per-driver default from [`source_policy::tune_offset_ratio_for`]
    /// (keyed on the bound `driver_key`: HackRF / SDRplay 0.7, others 0), so
    /// every client dodges identically with no per-caller knowledge. A
    /// `Some` value overrides it (capture pins `Some(0.0)` to land wideband
    /// IQ on-centre). When the resolved ratio is 0 the dodge collapses to
    /// "just retune" and a target can sit on DC (fine for DC-tracking
    /// drivers). When > 0 the `dc_guard` below also forces a re-dodge if the
    /// target lands on/near the current LO, so the carrier never stays
    /// parked on the spike.
    ///
    /// [`source_policy::tune_offset_ratio_for`]: crate::source_policy::tune_offset_ratio_for
    ///
    /// Two reconfigures (source delta + channelizer live param) — the
    /// channelizer hot-applies, the source hot-applies via the
    /// `apply_live_params` whitelist when only `center_freq_hz` changes,
    /// or rebuilds when `sample_rate_hz` changes too. The brief window
    /// where the spike is at the requested freq before the shift lands
    /// is acceptable (a tune is an explicit operator action, not a
    /// continuous control loop). Returns the channelizer-side plan when
    /// it applied, else the source plan, else `None`.
    /// The dial that puts RF `carrier_hz` on audio tone `tone_hz` —
    /// `carrier − tone` on USB, `carrier + tone` on LSB (sideband from
    /// the preset's `SsbDemod`). Without `tone_hz`, the tone is the
    /// decoder's own `rx_freq_hz` (CwDemod / fldigi blocks) as running.
    pub async fn dial_for_carrier(
        &self,
        carrier_hz: f64,
        tone_hz: Option<f64>,
    ) -> Result<CarrierTune> {
        if !carrier_hz.is_finite() || carrier_hz <= 0.0 {
            return Err(anyhow!("carrier_hz must be a positive frequency"));
        }
        let doc = self.get_flowgraph().await;
        let param = |ty: &str, key: &str| {
            doc.blocks
                .values()
                .filter(|b| b.type_name == ty || ty.is_empty())
                .find_map(|b| b.params.as_ref()?.get(key).cloned())
        };
        let sideband = doc
            .blocks
            .values()
            .find(|b| b.type_name == "SsbDemod")
            .map(|b| {
                b.params
                    .as_ref()
                    .and_then(|p| p.get("sideband"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("usb")
                    .to_ascii_lowercase()
            })
            .ok_or_else(|| {
                anyhow!("the preset has no SsbDemod — tuning a carrier onto a tone needs an SSB/CW receive chain")
            })?;
        let (tone, from) = match tone_hz {
            Some(t) => (t, "request"),
            None => {
                let t = param("", "rx_freq_hz")
                    .and_then(|v| v.as_f64())
                    .filter(|t| *t > 0.0)
                    .ok_or_else(|| {
                        anyhow!("no tone given and no decoder in the preset sets rx_freq_hz — pass tone_hz")
                    })?;
                (t, "decoder rx_freq_hz")
            }
        };
        if !(tone.is_finite() && tone > 0.0 && tone < 4_000.0) {
            return Err(anyhow!("tone_hz must be between 0 and 4000 Hz, got {tone}"));
        }
        let dial_hz = if sideband == "lsb" {
            carrier_hz + tone
        } else {
            carrier_hz - tone
        };
        Ok(CarrierTune {
            carrier_hz,
            tone_hz: tone,
            tone_from: from,
            sideband,
            dial_hz,
        })
    }

    pub async fn tune(
        &self,
        freq_hz: f64,
        span_hz: Option<f64>,
        offset_ratio: Option<f64>,
        keep_lo: bool,
    ) -> Result<Option<ReconfigurePlan>> {
        if !freq_hz.is_finite() {
            return Err(anyhow!("tune: freq_hz must be finite, got {freq_hz}"));
        }
        let preset = self.inner.preset_doc.read().await.clone();
        let source = self.inner.source_config.read().await.clone();
        // Resolve the DC-spike dodge ratio: an explicit caller value wins
        // (capture passes 0 to land IQ on-centre); otherwise fall back to
        // the daemon-owned per-driver default so the UI, ferrite-ctl, and a
        // headless AI all dodge identically without each knowing the table.
        let offset_ratio = self.resolve_offset_ratio(offset_ratio, &source).await;
        let composed = self.compose_full(&preset, &source).await?;

        // Every channelizer, moved as one rigid group (`ChanGroup`): the
        // plan treats the group as a single channel as wide as all of it,
        // centred on its occupied width, and `freq_hz` lands on the anchor
        // (`chan`, or the midpoint). Without a channelizer the dodge has no
        // landing zone — fall back to writing src.center_freq_hz directly.
        let group = crate::source_policy::ChanGroup::from_doc(&composed);
        let to_centre = group
            .as_ref()
            .map_or(0.0, crate::source_policy::ChanGroup::centre_from_anchor_hz);
        let chan_width = group
            .as_ref()
            .map(crate::source_policy::ChanGroup::width_hz);
        // The plan aims at the group's centre, not the anchor.
        let target_hz = freq_hz + to_centre;

        // The source's *known* current centre. `None` means it's never been
        // written (fresh device-select / preset default) — crucially NOT the
        // same as "happens to equal the target": defaulting an unknown centre
        // to `freq_hz` made the dodge below think the source was already on
        // target, go sticky, and skip the write — leaving the device parked
        // at its block default (100 MHz) while the operator thinks it tuned.
        let cur_src_center = source
            .params
            .get("center_freq_hz")
            .and_then(serde_json::Value::as_f64);
        let cur_rate = source
            .params
            .get("sample_rate_hz")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        // The analog passband the plan lands in: the stored filter width
        // (source policy derives it from the rate), or — when `span_hz`
        // is about to raise the rate — the ladder's filter for that rate.
        // Unknown → `None`, and the planner falls back to Nyquist.
        let cur_bw = source
            .params
            .get("bandwidth_hz")
            .and_then(serde_json::Value::as_f64)
            .filter(|b| b.is_finite() && *b > 0.0);
        let passband_hz = match span_hz {
            Some(span) if span > cur_rate => {
                let args = source
                    .params
                    .get("args")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                ferrite_sdr_tables::recommended_bandwidth_for(
                    &ferrite_sdr_tables::driver_key(args),
                    span,
                )
            }
            _ => cur_bw,
        };

        // All the dodge / keep-out / DC-guard / in-span-fast-path math is a
        // pure function of the current source state — see
        // `source_policy::plan_tune` (unit-tested there). It decides what to
        // write; the I/O (patch_source / apply_block_params) stays here. The
        // fast path (LO untouched, channelizer-only) avoids the source
        // restart a normal tune triggers (graph recompose + node-worker
        // reload, e.g. whisper — a ~20-30 s blackout).
        let plan = if let Some(span) = crate::source_policy::replay_span_hz(&source) {
            // A replay's centre is fixed: tune by moving the channel within
            // the recording's span, never by retagging the centre.
            let centre = cur_src_center.unwrap_or(0.0);
            let half = span / 2.0 - chan_width.map_or(0.0, |w| w / 2.0);
            if (target_hz - centre).abs() > half {
                return Err(anyhow!(
                    "{freq_hz:.0} Hz is outside the replayed recording ({centre:.0} Hz ± {half:.0} Hz)"
                ));
            }
            crate::source_policy::TunePlan {
                src_center_hz: None,
                src_rate_hz: None,
                chan_shift_hz: chan_width.map(|_| target_hz - centre),
            }
        } else {
            crate::source_policy::plan_tune(
                target_hz,
                span_hz,
                offset_ratio,
                keep_lo,
                cur_src_center,
                cur_rate,
                chan_width,
                passband_hz,
            )
        };

        // Build the source-side delta from the plan (centre + rate).
        let mut src_delta = serde_json::Map::new();
        if let Some(center) = plan.src_center_hz {
            src_delta.insert("center_freq_hz".into(), serde_json::json!(center));
        }
        if let Some(rate) = plan.src_rate_hz {
            src_delta.insert("sample_rate_hz".into(), serde_json::json!(rate));
        }

        let mut last_plan: Option<ReconfigurePlan> = None;
        if !src_delta.is_empty() {
            let merged = merge_into_params(source, src_delta);
            last_plan = self.patch_source(merged).await?;
        }

        // Channelizer hot-retune. apply_block_params routes non-`src` ids
        // through PresetMount::live_reconfigure_block, which the
        // Channelizer's `apply_live_params` honours for freq_shift_hz.
        // The plan's shift is the group centre's; each member keeps its
        // offset from the anchor.
        if let (Some(shift), Some(group)) = (plan.chan_shift_hz, &group) {
            for (chan_id, member_shift) in group.shifts_for_anchor(shift - to_centre) {
                let chan_delta = serde_json::json!({ "freq_shift_hz": member_shift });
                if let Some(plan) = self.apply_block_params(&chan_id, chan_delta).await? {
                    last_plan = Some(plan);
                }
            }
        }
        Ok(last_plan)
    }

    /// Resolve the DC-spike dodge ratio for a tune. An explicit `caller`
    /// value is authoritative (the override path — e.g. capture pins `0` to
    /// keep wideband IQ centred on target). When absent, look up the
    /// daemon-owned per-driver default keyed on the bound device's
    /// driver key — the single home for per-SDR dodge behaviour, shared by
    /// every client. Software sources (Sine/File) yield `0` (no dodge),
    /// never an error: a tune must not be blocked by a policy lookup.
    ///
    /// The driver key is read straight from the `driver=` arg, NOT from a
    /// device probe: SoapySDR's driver name (the `driver=` value) equals
    /// the `getDriverKey` the probe would return, case-insensitively, and
    /// the lookup table lowercases both. Probing here was the dodge's
    /// silent failure mode — `ensure_args` *opens* the device on a cache
    /// miss, but the running pipeline already holds it, so the probe failed
    /// busy and collapsed the dodge to 0 (carrier left parked on the DC
    /// spike) whenever the caps cache happened to be cold. Reading the arg
    /// makes the dodge deterministic regardless of cache warmth or whether
    /// the pipeline owns the device. The probe stays only as a fallback for
    /// the rare args with no `driver=` (Soapy auto-selects the driver).
    async fn resolve_offset_ratio(&self, caller: Option<f64>, source: &SourceConfig) -> f64 {
        if let Some(r) = caller {
            return r;
        }
        if source.type_name != "SoapySource" {
            return 0.0;
        }
        let Some(args) = source
            .params
            .as_object()
            .and_then(|p| p.get("args"))
            .and_then(serde_json::Value::as_str)
        else {
            return 0.0;
        };
        // Fast path on the literal `driver=` — except `remote`, which is
        // SoapyRemote's transport, not the radio. `driver_arg` already
        // unwraps a `remote:driver=` hint when enumerate supplied one;
        // a hand-typed `driver=remote,remote=<host>` has none, so fall
        // through to the probe, whose `driver_key` is proxied from the
        // real device (e.g. `sdrplay`).
        if let Some(driver) =
            ferrite_sdr_tables::driver_arg(args).filter(|d| !d.eq_ignore_ascii_case("remote"))
        {
            return ferrite_sdr_tables::tune_offset_ratio_for(driver);
        }
        match self.inner.device_cache.ensure_args(args).await {
            Ok(caps) => ferrite_sdr_tables::tune_offset_ratio_for(&caps.driver_key),
            Err(e) => {
                tracing::warn!(error = ?e, "resolve_offset_ratio: no driver= in args and caps probe failed; no dodge");
                0.0
            }
        }
    }
}

/// A trunk-following session: the control channel, the window's centre
/// (the LO) and when it began (store records before it are another
/// session's).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrunkSession {
    pub cc_hz: f64,
    pub center_hz: f64,
    pub started_ms: u64,
}

/// How a radio-owning mode is named in messages ("the spectrum analyzer").
#[must_use]
pub fn mode_label(mode: &str) -> String {
    match mode {
        "analyzer" => "the spectrum analyzer".to_string(),
        "trunk" => "trunk following".to_string(),
        other => format!("the {other} mode"),
    }
}

/// Merge a partial params delta into `cfg`, producing a new config.
/// Top-level keys in `delta` replace keys in `cfg.params`; keys absent
/// from `delta` are kept. Used by [`AppState::apply_block_params`] to
/// turn a per-block delta on `"src"` into a full [`SourceConfig`] for
/// [`AppState::patch_source`] to apply.
fn merge_into_params(
    mut cfg: SourceConfig,
    delta: serde_json::Map<String, serde_json::Value>,
) -> SourceConfig {
    let mut merged = match std::mem::replace(&mut cfg.params, serde_json::Value::Null) {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    for (k, v) in delta {
        merged.insert(k, v);
    }
    cfg.params = serde_json::Value::Object(merged);
    cfg
}

/// Overlay the live param values from a running runtime's `applied`
/// doc onto `base`, for every block id present in both. This is how
/// the running pipeline becomes the single reader-of-record: `base`
/// (composed from `preset_doc`) supplies structure + browser-side
/// params, while the runtime supplies the live truth for the node
/// blocks it actually executes — so a reader sees what's running, not
/// the last value staged in `preset_doc`.
///
/// `SOURCE_ID` is skipped: the source's persisted authority is
/// `source_config` (via [`AppState::patch_source`]), and `base`'s
/// `src` is the `Source` placeholder whose `type` the browser's
/// client-side `composeSource` keys off. Synthetic node blocks the
/// env-split injected (bridge Tx, FFT taps) aren't in `base`, so they
/// drop out naturally; browser blocks aren't in `applied`, so they
/// keep their authored params.
fn overlay_live_params(base: &mut FlowgraphDoc, applied: &FlowgraphDoc) {
    for (id, decl) in &mut base.blocks {
        if id == SOURCE_ID {
            continue;
        }
        if let Some(live) = applied.blocks.get(id) {
            decl.params.clone_from(&live.params);
        }
    }
}

/// Source keys whose stored value can drift from the hardware (see
/// [`hardware_differs`]).
/// Sweep knobs (`SweepSource` / `SweepSim`) — routed to the stepped
/// preset's placeholder, never into the operator's `SourceConfig`.
const SWEEP_KEYS: &[&str] = &[
    "sweep_start_hz",
    "sweep_stop_hz",
    "rbw_hz",
    "averages",
    "discard_ms",
    "usable_fraction",
    "overlap",
    "dc_mask_hz",
    "bands",
];

const HW_CHECKED_KEYS: &[&str] = &["gain_db", "agc", "antenna"];

/// Does the driver readback disagree with `v` for source key `k`? Only
/// the keys the readback reports; anything else counts as agreeing.
/// `gain_db` is compared in dial space (`dial_db`, the position the
/// `gain_db` param maps to) — the readback's `gain_db` is true dB and
/// legitimately differs from the dial once an SDRplay LNA state is in.
fn hardware_differs(rb: &SoapyReadback, k: &str, v: &serde_json::Value) -> bool {
    match k {
        "gain_db" => {
            matches!((rb.dial_db.or(rb.gain_db), v.as_f64()), (Some(h), Some(w)) if (h - w).abs() >= 0.5)
        }
        "agc" => matches!((rb.agc, v.as_bool()), (Some(h), Some(w)) if h != w),
        "antenna" => matches!((rb.antenna.as_deref(), v.as_str()), (Some(h), Some(w)) if h != w),
        _ => false,
    }
}

/// Merge a `settings` write into the stored map, per key: `null` deletes,
/// numbers/bools stringify, and no-op keys are dropped with a note — a key
/// already stored at that value, or one not stored yet whose mirrored gain
/// element (`gain_elements`, the readback) already sits there. Pure so the
/// SDRplay `rfgain_sel` ↔ `RFGR` rule is testable without a radio.
fn merge_source_settings(
    cur: &serde_json::Map<String, serde_json::Value>,
    new: serde_json::Map<String, serde_json::Value>,
    driver: &str,
    gain_elements: Option<&std::collections::BTreeMap<String, f64>>,
) -> Result<(serde_json::Map<String, serde_json::Value>, Vec<String>)> {
    let mut merged = cur.clone();
    let mut notes = Vec::new();
    for (k, v) in new {
        let v = match v {
            serde_json::Value::Null => {
                merged.remove(&k);
                continue;
            }
            serde_json::Value::String(s) => s,
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            other => bail!("settings.{k} must be a string (got {other})"),
        };
        if cur.get(&k).and_then(serde_json::Value::as_str) == Some(v.as_str()) {
            notes.push(format!("settings.{k}={v} unchanged (already set)"));
            continue;
        }
        // Not stored yet, but the hardware is already there (the gain dial
        // picked this LNA state): nothing to do. A stored *different* value
        // still applies — it would be re-written on the next restart.
        if !cur.contains_key(&k) {
            let elem = ferrite_sdr_tables::setting_gain_element(driver, &k);
            let have = elem.and_then(|e| gain_elements?.get(e).copied());
            if let (Some(elem), Some(h), Ok(w)) = (elem, have, v.trim().parse::<f64>()) {
                if (w - h).abs() < 0.5 {
                    notes.push(format!(
                        "settings.{k}={v} skipped: hardware {elem} already reads {h} (no source restart)"
                    ));
                    continue;
                }
            }
        }
        merged.insert(k, serde_json::Value::String(v));
    }
    Ok((merged, notes))
}

/// Push `floor_span_hz` for source bandwidth `bw` to the running
/// `signals` block, if the graph has one. `0` (unknown) restores the
/// block's central-fraction fallback. Best-effort: a graph without the
/// injected tap, or a refused push, only costs floor accuracy.
async fn sync_signal_floor_span(mount: &crate::preset_pipeline::PresetMount, bw: Option<f64>) {
    let span = ferrite_runtime::floor_span_for_bandwidth(bw).unwrap_or(0.0);
    if let Err(e) = mount
        .live_reconfigure_block("signals", serde_json::json!({ "floor_span_hz": span }))
        .await
    {
        tracing::debug!(error = %format!("{e:#}"), "signals floor_span sync skipped");
    }
}

/// Compute a shallow top-level delta between two source configs. Returns
/// the changed keys when a hot-apply attempt is meaningful:
///
/// - types match (type change always rebuilds — it's a different block),
/// - at least one top-level param key differs.
///
/// Callers hand the delta to `live_reconfigure_block("src", …)` where the
/// block's `apply_live_params` whitelist decides rebuild-vs-hot. Nested
/// objects (e.g. the `settings` sub-map for driver `writeSetting` keys)
/// are compared as opaque values, so any change there surfaces as a
/// single `"settings"` key on the delta and the hot path (which doesn't
/// understand `settings`) will correctly fall back to rebuild.
fn shallow_source_delta(
    current: &SourceConfig,
    next: &SourceConfig,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    if current.type_name != next.type_name {
        return None;
    }
    let current_obj = current.params.as_object();
    let next_obj = next.params.as_object()?;
    let mut delta = serde_json::Map::new();
    for (k, v) in next_obj {
        let same = current_obj
            .and_then(|c| c.get(k))
            .is_some_and(|cur| cur == v);
        if !same {
            delta.insert(k.clone(), v.clone());
        }
    }
    if let Some(c) = current_obj {
        // Keys removed in `next` aren't expressible as a shallow delta —
        // fall through to full rebuild by bailing out.
        for k in c.keys() {
            if !next_obj.contains_key(k) {
                return None;
            }
        }
    }
    Some(delta)
}

/// Preset filenames come in via untrusted HTTP bodies. Accept only
/// simple basenames — letters, digits, underscore, dash — so a value
/// like `../../../etc/passwd` can never escape the presets dir.
fn is_valid_preset_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Does a load slug still name this doc? `ft8-ft8` names a doc called
/// `ft8` (variant of the base); anything else means the graph was
/// replaced some other way since that load.
fn slug_names_doc(slug: &str, doc_name: &str) -> bool {
    slug == doc_name
        || slug
            .strip_prefix(doc_name)
            .is_some_and(|rest| rest.starts_with('-'))
}

/// Resolve a catalog `slug` to its `FlowgraphDoc` (the runtime mirror
/// of the browser catalog expansion; see
/// `docs/14-fldigi-catalog-variants.md`).
///
///  * `slug.json` exists *and* declares no variants → that singleton.
///  * `slug.json` exists *and* declares variants → error: a base with
///    variants is never addressable bare (hard cut, D-V4).
///  * else `slug == "${base}-${variantId}"` for some `base.json` whose
///    `variants` contains `variantId` → base with that variant's
///    `patch` overlaid. Global slug uniqueness (validator D-V4) makes
///    the split unambiguous in practice; the first base file that both
///    exists and declares the suffix wins.
pub(crate) fn resolve_preset_doc(dir: &std::path::Path, slug: &str) -> Result<FlowgraphDoc> {
    let read = |stem: &str| -> Result<Option<FlowgraphDoc>> {
        let f = dir.join(format!("{stem}.json"));
        match std::fs::read(&f) {
            Ok(b) => Ok(Some(
                FlowgraphDoc::from_json(&b).map_err(|e| anyhow!("parse preset {stem:?}: {e:#}"))?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(anyhow!("read preset {stem:?}: {e}")),
        }
    };

    if let Some(doc) = read(slug)? {
        if doc.variants.is_empty() {
            return Ok(doc);
        }
        return Err(anyhow!(
            "preset {slug:?} has variants — address a specific variant as \
             {slug}-<id> (a base with variants is not loadable bare)"
        ));
    }

    // `slug` must be `${base}-${variantId}`. Try every `-` split.
    for (i, _) in slug.match_indices('-') {
        let (base, rest) = (&slug[..i], &slug[i + 1..]);
        if base.is_empty() || rest.is_empty() {
            continue;
        }
        let Some(mut doc) = read(base)? else { continue };
        if let Some(v) = doc.variants.iter().find(|v| v.id == rest).cloned() {
            doc.apply_variant_patch(&v.patch);
            return Ok(doc);
        }
    }

    Err(anyhow!("unknown preset {slug:?}"))
}

fn scan_presets(dir: &std::path::Path) -> Result<Vec<PresetEntry>> {
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(anyhow!("read presets dir {}: {e}", dir.display())),
    };
    let mut out = Vec::new();
    for entry in read {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(?err, "presets dir iteration error");
                continue;
            }
        };
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_preset_name(stem) {
            continue;
        }
        match std::fs::read(&path).and_then(|b| {
            FlowgraphDoc::from_json(&b)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{e:#}")))
        }) {
            // Mirrors the browser catalog (web/src/lib/presets/catalog.ts):
            // hidden presets (e2e canaries whose `src` is a synthetic
            // generator, ad-hoc `_*` record graphs) stay loadable by
            // name but are never *listed* — some of them 4xx on
            // `POST /api/preset`, which would break the MCP list→load
            // round-trip.
            Ok(doc) if doc.catalog_visible == Some(false) => {}
            Ok(doc) if doc.variants.is_empty() => out.push(PresetEntry {
                name: stem.to_string(),
                label: doc.label,
                description: doc.description,
                user: false,
            }),
            // A base with variants is not loadable bare (hard cut, D-V4),
            // so listing the stem would hand `load_preset` a name it
            // rejects. List each variant under its loadable `${stem}-${id}`
            // slug instead — the list→load round-trip (MCP's primary use)
            // must hold for every entry.
            Ok(doc) => {
                let base = doc.label.clone().unwrap_or_else(|| stem.to_string());
                for v in &doc.variants {
                    out.push(PresetEntry {
                        name: format!("{stem}-{}", v.id),
                        label: Some(format!("{base} — {}", v.label.as_deref().unwrap_or(&v.id))),
                        description: doc.description.clone(),
                        user: false,
                    });
                }
            }
            Err(err) => tracing::warn!(path = %path.display(), ?err, "skipping bad preset"),
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `iq` (→ `FileIqSource`) / `audio` (→ `FileAudioSource`) / `None`
/// (not replayable by either — skip). Sidecar `format` wins; else the
/// filename convention (`…_iq-…` / `…_audio-…`) / extension.
fn capture_kind(file_name: &str, ext: &str, fmt: Option<&str>) -> Option<&'static str> {
    let f = fmt.unwrap_or("").to_ascii_lowercase();
    let n = file_name.to_ascii_lowercase();
    match ext {
        // Headerless raw float IQ — always FileIqSource.
        "cf32" | "iq" => Some("iq"),
        "wav" => {
            if f.contains("iq") || n.contains("_iq-") || n.contains("-iq") {
                Some("iq")
            } else {
                // mono audio is the common case (the fldigi / audio
                // fixtures); FileAudioSource rejects stereo cleanly if
                // a convention slips through.
                Some("audio")
            }
        }
        // cu8 / bin / mp3 / json / images: not FileIq/AudioSource-able.
        _ => None,
    }
}

/// The handful of sidecar fields the capture picker surfaces.
#[derive(Default)]
struct Sidecar {
    name: Option<String>,
    format: Option<String>,
    sample_rate_hz: Option<f64>,
    center_freq_hz: Option<f64>,
    modulation: Option<String>,
}

/// Look for `<file>.json` then `<stem>.json` beside a capture and pull
/// the few fields the picker shows. Missing/!json → all `None`.
fn read_sidecar(path: &std::path::Path) -> Sidecar {
    let stem_json = path.with_extension("json");
    let full_json = {
        let mut s = path.as_os_str().to_owned();
        s.push(".json");
        std::path::PathBuf::from(s)
    };
    let bytes = std::fs::read(&full_json)
        .or_else(|_| std::fs::read(&stem_json))
        .ok();
    let Some(v) = bytes.and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else {
        return Sidecar::default();
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let n = |k: &str| v.get(k).and_then(serde_json::Value::as_f64);
    Sidecar {
        name: s("name"),
        format: s("format"),
        sample_rate_hz: n("sample_rate_hz"),
        center_freq_hz: n("center_freq_hz"),
        modulation: s("modulation"),
    }
}

/// Recursively enumerate replayable captures under `root`.
fn scan_captures(root: &std::path::Path) -> Result<Vec<CaptureEntry>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(anyhow!("read captures dir {}: {e}", dir.display())),
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let Sidecar {
                name,
                format,
                sample_rate_hz,
                center_freq_hz,
                modulation,
            } = read_sidecar(&path);
            let Some(kind) = capture_kind(&file_name, &ext, format.as_deref()) else {
                continue;
            };
            let abs = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            out.push(CaptureEntry {
                path: abs.to_string_lossy().into_owned(),
                rel,
                name,
                kind,
                sample_rate_hz,
                center_freq_hz,
                format,
                modulation,
            });
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_blocks::frame::Frame;
    use serde_json::json;
    use std::time::Duration;
    use tempfile::tempdir;

    fn test_preset() -> FlowgraphDoc {
        serde_json::from_value(json!({
            "name": "t",
            "environments": ["node", "browser"],
            "blocks": {
                "src":  { "type": "Source", "placement": "node",
                          "params": { "center_freq_hz": 0.0, "sample_rate_hz": 1000.0 } },
                "sink": { "type": "Decimator", "placement": "browser",
                          "params": { "factor": 2, "num_taps": 17,
                                      "cutoff_normalized": 0.2 } }
            },
            "wires": [["src.out", "sink.in"]]
        }))
        .unwrap()
    }

    // `driver_arg` moved to `ferrite-sdr-tables` and is tested there.

    fn repo_preset(name: &str) -> FlowgraphDoc {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../flowgraphs")
            .join(format!("{name}.json"));
        FlowgraphDoc::from_json(&std::fs::read(path).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn every_fldigi_data_preset_lands_the_carrier_on_1500_hz() {
        // Each mode only decodes near its carrier, so `listen --carrier`
        // must find the pinned 1500 Hz in every preset — not a missing
        // value (refused) or a mode-specific hidden default.
        for name in [
            "rtty",
            "psk31",
            "olivia",
            "contestia",
            "throb",
            "mt63",
            "dominoex",
        ] {
            let st = AppState::new(repo_preset(name), test_source(), Duration::from_millis(5));
            let t = st.dial_for_carrier(14_088_919.0, None).await.unwrap();
            assert!(
                (t.tone_hz - 1_500.0).abs() < 1e-9,
                "{name}: tone {}",
                t.tone_hz
            );
            assert!((t.dial_hz - 14_087_419.0).abs() < 1e-6, "{name}");
        }
    }

    #[tokio::test]
    async fn carrier_tune_puts_the_carrier_on_the_decoder_tone() {
        // The cw preset: USB, CwDemod rx_freq_hz 700.
        let st = AppState::new(repo_preset("cw"), test_source(), Duration::from_millis(5));
        let t = st.dial_for_carrier(14_062_007.0, None).await.unwrap();
        assert_eq!(t.sideband, "usb");
        assert!((t.tone_hz - 700.0).abs() < 1e-9);
        assert!((t.dial_hz - 14_061_307.0).abs() < 1e-6);
        let t = st
            .dial_for_carrier(14_062_007.0, Some(600.0))
            .await
            .unwrap();
        assert!((t.dial_hz - 14_061_407.0).abs() < 1e-6);
        // LSB flips the sign; a preset without a decoder tone needs one.
        let st = AppState::new(repo_preset("lsb"), test_source(), Duration::from_millis(5));
        assert!(st.dial_for_carrier(7_074_000.0, None).await.is_err());
        let t = st
            .dial_for_carrier(7_074_000.0, Some(1_000.0))
            .await
            .unwrap();
        assert_eq!(t.sideband, "lsb");
        assert!((t.dial_hz - 7_075_000.0).abs() < 1e-6);
        // No SSB chain at all → a clear error.
        let st = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        assert!(st.dial_for_carrier(1e6, Some(700.0)).await.is_err());
    }

    #[tokio::test]
    async fn saved_presets_list_load_and_never_shadow_shipped_ones() {
        let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../flowgraphs");
        let user = tempfile::tempdir().unwrap();
        let st = AppState::new(repo_preset("cw"), test_source(), Duration::from_millis(5))
            .with_presets_dir(shipped)
            .with_user_presets_dir(user.path().to_path_buf());
        let e = st
            .save_user_preset("my-cw", Some("My CW".into()), None, false)
            .await
            .unwrap();
        assert!(e.user);
        let list = st.list_presets().await.unwrap();
        let mine = list.iter().find(|p| p.name == "my-cw").expect("listed");
        assert!(mine.user);
        assert!(list.iter().any(|p| p.name == "wbfm" && !p.user));
        let doc = st.read_preset_doc("my-cw").await.unwrap();
        assert_eq!(doc["label"], "My CW");
        assert_eq!(doc["blocks"]["cw"]["type"], "CwDemod");
        assert!(
            st.save_user_preset("cw", None, None, true).await.is_err(),
            "shipped name"
        );
        assert!(
            st.save_user_preset("my-cw", None, None, false)
                .await
                .is_err(),
            "exists"
        );
        assert!(
            st.save_user_preset("my-cw", None, None, true).await.is_ok(),
            "overwrite"
        );
    }

    fn test_source() -> SourceConfig {
        SourceConfig {
            type_name: "SineSource".into(),
            params: json!({
                "rate_hz": 1000.0,
                "tone_freq_abs_hz": 100.0,
                "center_freq_hz": 0.0,
                "amplitude": 0.5,
            }),
        }
    }

    #[test]
    fn capture_kind_classifies() {
        // sidecar format wins
        assert_eq!(
            capture_kind("x.wav", "wav", Some("wav-pcm-s16-stereo-iq")),
            Some("iq")
        );
        assert_eq!(
            capture_kind("x.wav", "wav", Some("wav-pcm-s16-mono-audio")),
            Some("audio")
        );
        // raw float is always IQ; filename convention as fallback
        assert_eq!(capture_kind("a.cf32", "cf32", None), Some("iq"));
        assert_eq!(capture_kind("aprs_145_iq-s16.wav", "wav", None), Some("iq"));
        assert_eq!(capture_kind("Olivia_8-500.wav", "wav", None), Some("audio"));
        // non-replayable extensions are skipped
        assert_eq!(capture_kind("x.cu8", "cu8", None), None);
        assert_eq!(capture_kind("x.mp3", "mp3", None), None);
    }

    #[test]
    fn scan_captures_reads_sidecars_and_recurses() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("vhf")).unwrap();
        // IQ wav + stem.json sidecar in a subdir
        std::fs::write(dir.path().join("vhf/cap_iq-s16.wav"), b"RIFFfake").unwrap();
        std::fs::write(
            dir.path().join("vhf/cap_iq-s16.json"),
            br#"{"name":"Cap","format":"wav-pcm-s16-stereo-iq",
                 "sample_rate_hz":39062,"center_freq_hz":145070000,
                 "modulation":"AFSK"}"#,
        )
        .unwrap();
        // raw .iq + full-name `.iq.json` sidecar at the root
        std::fs::write(dir.path().join("ref.iq"), b"\0\0\0\0").unwrap();
        std::fs::write(
            dir.path().join("ref.iq.json"),
            br#"{"format":"f32","sample_rate_hz":375}"#,
        )
        .unwrap();
        // a sidecar-less audio wav + a non-replayable file (ignored)
        std::fs::write(dir.path().join("Olivia_8-500.wav"), b"RIFFfake").unwrap();
        std::fs::write(dir.path().join("notes.md"), b"x").unwrap();

        let mut got = scan_captures(dir.path()).unwrap();
        got.sort_by(|a, b| a.rel.cmp(&b.rel));
        assert_eq!(got.len(), 3, "got {got:?}");

        let olivia = got.iter().find(|c| c.rel == "Olivia_8-500.wav").unwrap();
        assert_eq!(olivia.kind, "audio");
        assert!(olivia.sample_rate_hz.is_none()); // no sidecar

        let refiq = got.iter().find(|c| c.rel == "ref.iq").unwrap();
        assert_eq!(refiq.kind, "iq");
        assert_eq!(refiq.sample_rate_hz, Some(375.0)); // `<file>.iq.json`

        let cap = got
            .iter()
            .find(|c| c.rel.ends_with("cap_iq-s16.wav"))
            .unwrap();
        assert_eq!(cap.kind, "iq");
        assert_eq!(cap.name.as_deref(), Some("Cap"));
        assert_eq!(cap.sample_rate_hz, Some(39062.0));
        assert_eq!(cap.center_freq_hz, Some(145_070_000.0));
        assert!(cap.path.ends_with("cap_iq-s16.wav") && cap.path.starts_with('/'));
    }

    #[tokio::test]
    async fn starts_stopped_and_transitions_on_start() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        assert_eq!(state.status().await, PipelineStatus::Stopped);
        state.start().await.unwrap();
        assert_eq!(state.status().await, PipelineStatus::Running);
        assert!(state.stop().await);
        assert_eq!(state.status().await, PipelineStatus::Stopped);
    }

    // reload_devices refuses while the pipeline is running, and it does so
    // with a TYPED conflict (mapped to 409 by variant) — no message
    // string-matching in the route.
    #[tokio::test]
    async fn reload_devices_is_a_typed_conflict_while_running() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        let err = state.reload_devices().await.unwrap_err();
        assert_eq!(err.status(), http::StatusCode::CONFLICT);
        assert!(
            matches!(&err, AppError::Conflict { code, .. } if *code == "RELOAD_REFUSED_RUNNING"),
            "expected RELOAD_REFUSED_RUNNING conflict, got {err:?}"
        );
        state.stop().await;
    }

    #[tokio::test]
    async fn start_is_idempotent() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        state.start().await.unwrap();
        assert_eq!(state.status().await, PipelineStatus::Running);
        state.stop().await;
    }

    #[tokio::test]
    async fn stop_while_stopped_returns_false() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        assert!(!state.stop().await);
    }

    #[tokio::test]
    async fn start_and_stop_publish_graph_and_status_at_the_epoch() {
        // The coherence contract: every topology change folds a `graph`
        // record (composed doc + browser half + hash) and a `status`
        // record, both stamped with the epoch the frames now carry.
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let store = state.decoder_store();
        assert!(
            store.snapshot_kind("graph").is_none(),
            "nothing published yet"
        );

        state.start().await.unwrap();
        let e1 = state.epoch();
        assert_eq!(e1, 1, "spawn bumps once");
        let g = store.snapshot_kind("graph").unwrap();
        let rec = &g.current["current"];
        assert_eq!(rec.epoch, e1);
        assert_eq!(rec.data["epoch"], e1);
        assert_eq!(rec.data["preset"], "t");
        assert!(rec.data["browser_half"]["blocks"]["sink"].is_object());
        assert!(rec.data["browser_half_hash"].is_string());
        assert_eq!(
            store.snapshot_kind("status").unwrap().current["current"].data["status"],
            "running"
        );

        state.stop().await;
        let e2 = state.epoch();
        assert_eq!(e2, e1 + 1, "stop is a topology change too");
        let s = store.snapshot_kind("status").unwrap();
        assert_eq!(s.current["current"].data["status"], "stopped");
        assert_eq!(s.current["current"].epoch, e2);
        assert_eq!(
            store.snapshot_kind("graph").unwrap().current["current"].epoch,
            e2
        );
    }

    #[tokio::test]
    async fn live_source_edit_publishes_params_and_keeps_epoch() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        let e1 = state.epoch();
        let store = state.decoder_store();
        let mut new_source = test_source();
        new_source.params = json!({
            "rate_hz": 1000.0,
            "tone_freq_abs_hz": 250.0,
            "center_freq_hz": 0.0,
            "amplitude": 0.1,
        });
        state.patch_source(new_source).await.unwrap();
        // SineSource has no live path → rebuild → epoch moves and the
        // graph record follows it; a Soapy tune would keep the epoch.
        let g = store.snapshot_kind("graph").unwrap();
        assert_eq!(g.current["current"].epoch, state.epoch());
        assert!(state.epoch() >= e1);
        state.stop().await;
    }

    #[tokio::test]
    async fn subscribe_survives_restart() {
        // A subscriber obtained before start() must still receive
        // frames from a later start() — the broadcast channel outlives
        // any one pipeline instance.
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let mut rx = state.subscribe();
        state.start().await.unwrap();
        let bytes = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("frame within 1s")
            .expect("recv ok");
        assert!(matches!(
            Frame::from_postcard(&bytes).unwrap(),
            Frame::IqF32 { .. }
        ));
        state.stop().await;
    }

    #[tokio::test]
    async fn patch_source_while_stopped_updates_without_reconfigure() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let mut new_source = test_source();
        new_source.params =
            json!({ "rate_hz": 1000.0, "tone_freq_abs_hz": 200.0, "amplitude": 0.25 });
        let (plan, changed) = state
            .patch_source_outcome(new_source.clone())
            .await
            .unwrap();
        assert!(plan.is_none(), "no pipeline to reconfigure");
        assert!(changed);
        assert!(
            !state
                .patch_source_outcome(new_source.clone())
                .await
                .unwrap()
                .1
        );
        assert_eq!(state.get_source().await, new_source);
    }

    #[tokio::test]
    async fn patch_source_while_running_hot_reconfigures() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        let mut new_source = test_source();
        new_source.params = json!({
            "rate_hz": 1000.0,
            "tone_freq_abs_hz": 250.0,
            "center_freq_hz": 0.0,
            "amplitude": 0.1,
        });
        let plan = state
            .patch_source(new_source)
            .await
            .expect("reconfigure ok");
        assert!(plan.is_some(), "running pipeline must return a plan");
        state.stop().await;
    }

    #[tokio::test]
    async fn ui_sinks_enumerates_fft_tap_stream_id() {
        // Preset: Source(node) → FFT(node) → LogMag(node) → ui:fft.
        // env_split allocates the ui:fft wire on crossing_index=0 →
        // stream_id=1000, payload_type=FftU8.
        let preset: FlowgraphDoc = serde_json::from_value(json!({
            "name": "t",
            "environments": ["node", "browser"],
            "blocks": {
                "src":    { "type": "Source", "placement": "node",
                            "params": { "center_freq_hz": 0.0, "sample_rate_hz": 1000.0 } },
                "fft":    { "type": "FFT", "placement": "node",
                            "params": { "size": 64, "window": "hann" } },
                "logmag": { "type": "LogMagU8", "placement": "node",
                            "params": { "size": 64, "floor_dbfs": -100.0,
                                        "ceil_dbfs": 0.0, "alpha": 0.3 } }
            },
            "wires": [
                ["src.out",    "fft.in"],
                ["fft.out",    "logmag.in"],
                ["logmag.out", "ui:fft"]
            ]
        }))
        .unwrap();
        let state = AppState::new(preset, test_source(), Duration::from_millis(5));
        let sinks = state.ui_sinks().await.unwrap();
        // The FftU8 waterfall tap is still a WS UI sink.
        let fft = sinks
            .iter()
            .find(|s| s.name == "fft")
            .expect("ui:fft enumerated");
        assert_eq!(fft.payload_type, "FftU8");
        assert!(
            fft.stream_id >= ferrite_runtime::CROSS_ENV_STREAM_BASE,
            "fft tap gets a cross-env stream id"
        );
        // `inject_signal_list_taps` splices a SignalList onto ui:fft; its
        // `ui:signals` events terminus is an `EventStore` now, advertised
        // as a `decodes` kind (data read from the store mirror, not a WS
        // stream) rather than a `JsonEvent` stream.
        let signals = sinks
            .iter()
            .find(|s| s.name == "signals")
            .expect("signals advertised as a decoder kind");
        assert_eq!(signals.payload_type, "decodes");
    }

    #[tokio::test]
    async fn ui_sinks_omits_event_streams_now_routed_to_store() {
        // A decoder produces `Events`; its `ui:events` terminus is now an
        // `EventStore` feeding the server DecoderStore — NOT a WS UI sink.
        // So it must NOT appear in the ui-sink enumeration (the browser
        // reads decoder state from the store mirror, not a WS stream).
        // The `src` placeholder is present but unused here — compose_source
        // requires it to exist; validate_doc tolerates isolated blocks.
        let preset: FlowgraphDoc = serde_json::from_value(json!({
            "name": "ev",
            "environments": ["node", "browser"],
            "blocks": {
                "src":     { "type": "Source", "placement": "node",
                             "params": { "center_freq_hz": 0.0, "sample_rate_hz": 8000.0 } },
                "audio":   { "type": "DtmfAudioSource", "placement": "node",
                             "params": { "digits": "1", "sample_rate_hz": 8000.0 } },
                "decoder": { "type": "DtmfDecoder", "placement": "node",
                             "params": { "sample_rate_hz": 8000.0 } }
            },
            "wires": [
                ["audio.out",   "decoder.in"],
                ["decoder.out", "ui:events"]
            ]
        }))
        .unwrap();
        let state = AppState::new(preset, test_source(), Duration::from_millis(5));
        let sinks = state.ui_sinks().await.unwrap();
        // The `ui:events` terminus is an `EventStore` → advertised as a
        // `decodes` kind (stream_id 0, data read from the store), not a
        // `JsonEvent` WS stream.
        let ev = sinks
            .iter()
            .find(|s| s.name == "events")
            .expect("events advertised as a decoder kind");
        assert_eq!(ev.payload_type, "decodes");
        assert_eq!(ev.stream_id, 0);
    }

    /// A running waterfall preset: src → fft → logmag → ui:fft, so the
    /// compose pass injects the `signals` SignalList.
    fn waterfall_preset() -> FlowgraphDoc {
        serde_json::from_value(json!({
            "name": "wf",
            "environments": ["node"],
            "blocks": {
                "src":    { "type": "Source", "placement": "node",
                            "params": { "center_freq_hz": 0.0, "sample_rate_hz": 1000.0 } },
                "fft":    { "type": "FFT", "placement": "node",
                            "params": { "size": 64, "window": "hann" } },
                "logmag": { "type": "LogMagU8", "placement": "node",
                            "params": { "size": 64 } }
            },
            "wires": [["src.out", "fft.in"], ["fft.out", "logmag.in"], ["logmag.out", "ui:fft"]]
        }))
        .unwrap()
    }

    async fn applied_signals_param(state: &AppState, key: &str) -> Option<serde_json::Value> {
        let doc = state.applied_doc_if_running().await?;
        doc.blocks
            .get("signals")?
            .params
            .as_ref()?
            .get(key)
            .cloned()
    }

    #[tokio::test]
    async fn bandwidth_change_on_live_source_path_resyncs_signal_floor_span() {
        // The source-only patch path never recomposes; the SignalList must
        // still learn the new passband (defect: floor pinned to stopband).
        let mut src = test_source();
        src.params["bandwidth_hz"] = json!(400.0);
        let state = AppState::new(waterfall_preset(), src.clone(), Duration::from_millis(5));
        state.start().await.unwrap();
        assert_eq!(
            applied_signals_param(&state, "floor_span_hz").await,
            Some(json!(360.0)),
            "compose stamps 0.9 × bandwidth"
        );
        src.params["bandwidth_hz"] = json!(200.0);
        state.patch_source(src.clone()).await.unwrap();
        assert_eq!(
            applied_signals_param(&state, "floor_span_hz").await,
            Some(json!(180.0)),
            "live source path pushed the new span"
        );
        state.stop().await;
    }

    #[test]
    fn settings_merge_is_per_key_and_skips_noops() {
        let cur = json!({ "rfgain_sel": "4", "rfnotch_ctrl": "true" });
        let cur = cur.as_object().unwrap();
        // Per-key merge: an unrelated key survives, numbers stringify,
        // null deletes.
        let new = json!({ "biasT_ctrl": false, "rfgain_sel": 2, "rfnotch_ctrl": null });
        let (m, notes) =
            merge_source_settings(cur, new.as_object().unwrap().clone(), "sdrplay", None).unwrap();
        assert_eq!(
            serde_json::Value::Object(m),
            json!({ "rfgain_sel": "2", "biasT_ctrl": "false" })
        );
        assert!(notes.is_empty());
        // Same value as stored → dropped with a note.
        let (m, notes) = merge_source_settings(
            cur,
            json!({ "rfgain_sel": "4" }).as_object().unwrap().clone(),
            "sdrplay",
            None,
        )
        .unwrap();
        assert_eq!(&m, cur);
        assert!(notes[0].contains("unchanged"), "{notes:?}");
        // Not stored, hardware already at RFGR 0 → skipped, no restart.
        let none = serde_json::Map::new();
        let rb: std::collections::BTreeMap<String, f64> =
            [("RFGR".to_string(), 0.0), ("IFGR".to_string(), 46.0)].into();
        let (m, notes) = merge_source_settings(
            &none,
            json!({ "rfgain_sel": "0" }).as_object().unwrap().clone(),
            "sdrplay",
            Some(&rb),
        )
        .unwrap();
        assert!(m.is_empty(), "hardware no-op not stored: {m:?}");
        assert!(notes[0].contains("RFGR already reads 0"), "{notes:?}");
        // Hardware elsewhere → applied.
        let (m, _) = merge_source_settings(
            &none,
            json!({ "rfgain_sel": "4" }).as_object().unwrap().clone(),
            "sdrplay",
            Some(&rb),
        )
        .unwrap();
        assert_eq!(m.get("rfgain_sel"), Some(&json!("4")));
        // Objects aren't valid writeSetting values.
        assert!(merge_source_settings(
            &none,
            json!({ "x": {} }).as_object().unwrap().clone(),
            "sdrplay",
            None
        )
        .is_err());
    }

    #[test]
    fn stored_equal_write_still_applies_when_hardware_differs() {
        let rb = SoapyReadback {
            gain_db: Some(36.0),
            agc: Some(false),
            antenna: Some("Antenna A".into()),
            ..Default::default()
        };
        assert!(
            hardware_differs(&rb, "gain_db", &json!(40)),
            "dial moved by rfgain_sel"
        );
        assert!(!hardware_differs(&rb, "gain_db", &json!(36)));
        // SDRplay: `gain_db` is true dB (LNA state 4 = 12 dB at HF) while
        // the dial the param maps to is `dial_db`; the comparison is in
        // dial space, so a dial that *is* where the operator put it agrees.
        let rb_sdrplay = SoapyReadback {
            gain_db: Some(28.0),
            dial_db: Some(36.0),
            ..Default::default()
        };
        assert!(!hardware_differs(&rb_sdrplay, "gain_db", &json!(36)));
        assert!(hardware_differs(&rb_sdrplay, "gain_db", &json!(40)));
        assert!(!hardware_differs(&rb, "agc", &json!(false)));
        assert!(hardware_differs(&rb, "antenna", &json!("Antenna B")));
        assert!(!hardware_differs(&rb, "settings", &json!({})));
    }

    #[tokio::test]
    async fn src_settings_write_lists_changes_and_noop_skips_restart() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        let obj = |v: serde_json::Value| v.as_object().unwrap().clone();

        // A real settings change: listed per key (was: empty `changes`).
        let (plan, _) = state
            .apply_src_params(obj(json!({ "settings": { "x": "1" } })))
            .await
            .unwrap();
        let plan = plan.unwrap();
        let keys: Vec<_> = plan.changes.iter().map(|c| c.param_key.clone()).collect();
        assert_eq!(keys, ["settings.x"], "{plan:?}");

        // Writing it again (plus an already-stored scalar) is a no-op: no
        // rebuild (epoch unchanged), empty changes, a note says why.
        let epoch = state.epoch();
        let (plan, notes) = state
            .apply_src_params(obj(json!({ "settings": { "x": "1" }, "amplitude": 0.5 })))
            .await
            .unwrap();
        let plan = plan.unwrap();
        assert!(plan.is_noop(), "{plan:?}");
        assert_eq!(state.epoch(), epoch, "no-op write must not rebuild");
        assert!(notes.iter().any(|n| n.contains("settings.x=1 unchanged")));

        // Another key merges in beside the first rather than replacing it.
        state
            .apply_src_params(obj(json!({ "settings": { "y": "2" } })))
            .await
            .unwrap();
        assert_eq!(
            state.get_source().await.params["settings"],
            json!({ "x": "1", "y": "2" })
        );
        state.stop().await;
    }

    #[tokio::test]
    async fn patch_source_with_bad_source_leaves_config_unchanged() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        let bad_source = SourceConfig {
            type_name: "NotARealBlock".into(),
            params: json!({}),
        };
        assert!(state.patch_source(bad_source).await.is_err());
        // Stored source is still the original.
        assert_eq!(state.get_source().await.type_name, "SineSource");
        state.stop().await;
    }

    #[tokio::test]
    async fn list_blocks_surfaces_every_composed_block_with_spec_and_values() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let blocks = state.list_blocks().await.unwrap();
        // test_preset has src + sink; compose_source replaces the Source
        // placeholder with SineSource (as per SourceConfig.type_name) but
        // keeps the id.
        let ids: Vec<_> = blocks.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, vec!["sink", "src"]);

        let src = blocks.iter().find(|b| b.id == "src").unwrap();
        assert_eq!(src.type_name, "SineSource");
        assert_eq!(src.placement, "node");
        assert_eq!(src.spec.type_name, "SineSource");
        // SourceConfig values should have flowed through compose_source.
        assert_eq!(src.values["tone_freq_abs_hz"].as_f64(), Some(100.0));
        assert_eq!(src.values["amplitude"].as_f64(), Some(0.5));

        let sink = blocks.iter().find(|b| b.id == "sink").unwrap();
        assert_eq!(sink.type_name, "Decimator");
        assert_eq!(sink.placement, "browser");
        assert_eq!(sink.values["factor"].as_i64(), Some(2));
        // Spec is the full schema — pick a param to confirm it came
        // through.
        assert!(sink.spec.params.iter().any(|p| p.key == "factor"));
    }

    #[tokio::test]
    async fn apply_block_params_on_src_routes_to_source_config() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let plan = state
            .apply_block_params("src", json!({ "tone_freq_abs_hz": 250.0 }))
            .await
            .unwrap();
        assert!(plan.is_none(), "no pipeline to reconfigure while stopped");
        // Delta merged into SourceConfig.params — the original
        // amplitude and center_freq_hz are preserved.
        let source = state.get_source().await;
        assert_eq!(source.params["tone_freq_abs_hz"].as_f64(), Some(250.0));
        assert_eq!(source.params["amplitude"].as_f64(), Some(0.5));
        assert_eq!(source.params["center_freq_hz"].as_f64(), Some(0.0));
    }

    #[tokio::test]
    async fn apply_block_params_on_non_source_merges_into_preset_doc() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let plan = state
            .apply_block_params("sink", json!({ "factor": 4 }))
            .await
            .unwrap();
        assert!(plan.is_none(), "no pipeline to reconfigure while stopped");
        let doc = state.get_flowgraph().await;
        let sink = doc.blocks.get("sink").unwrap();
        let params = sink.params.as_ref().unwrap();
        // Delta merged — factor updated, other params preserved.
        assert_eq!(params["factor"].as_i64(), Some(4));
        assert_eq!(params["num_taps"].as_i64(), Some(17));
        assert_eq!(params["cutoff_normalized"].as_f64(), Some(0.2));
    }

    #[tokio::test]
    async fn apply_block_params_hot_reconfigures_running_pipeline() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();
        let plan = state
            .apply_block_params("src", json!({ "tone_freq_abs_hz": 300.0 }))
            .await
            .expect("reconfigure ok");
        assert!(plan.is_some(), "running pipeline must return a plan");
        state.stop().await;
    }

    /// Preset with a node-side DSP block (`dec`) between the source and
    /// a browser sink — gives `apply_block_params` a non-source node
    /// block to drive the live-reconfigure path against.
    fn node_dsp_preset() -> FlowgraphDoc {
        serde_json::from_value(json!({
            "name": "t",
            "environments": ["node", "browser"],
            "blocks": {
                "src":  { "type": "Source", "placement": "node",
                          "params": { "center_freq_hz": 0.0, "sample_rate_hz": 1000.0 } },
                "dec":  { "type": "Decimator", "placement": "node",
                          "params": { "factor": 2, "num_taps": 17,
                                      "cutoff_normalized": 0.2 } },
                "sink": { "type": "Decimator", "placement": "browser",
                          "params": { "factor": 2, "num_taps": 17,
                                      "cutoff_normalized": 0.2 } }
            },
            "wires": [["src.out", "dec.in"], ["dec.out", "sink.in"]]
        }))
        .unwrap()
    }

    fn block_factor(blocks: &[PipelineBlock], id: &str) -> i64 {
        blocks
            .iter()
            .find(|b| b.id == id)
            .unwrap_or_else(|| panic!("block {id} missing"))
            .values["factor"]
            .as_i64()
            .unwrap_or_else(|| panic!("block {id} factor not an int"))
    }

    /// The running pipeline is the single doc authority: a live
    /// non-source node edit is visible through `list_blocks` /
    /// `get_flowgraph` via the runtime's `applied_doc` (no per-edit
    /// preset_doc mirror-back), and `stop()` folds it back so it
    /// survives a restart. Browser blocks keep their authored params
    /// throughout (they have no runtime authority).
    #[tokio::test]
    async fn running_pipeline_is_single_doc_authority() {
        let state = AppState::new(node_dsp_preset(), test_source(), Duration::from_millis(5));
        state.start().await.unwrap();

        let plan = state
            .apply_block_params("dec", json!({ "factor": 4 }))
            .await
            .expect("live reconfigure ok");
        assert!(plan.is_some(), "running pipeline must return a plan");

        // Reader-of-record while live = the runtime's applied_doc.
        let blocks = state.list_blocks().await.unwrap();
        assert_eq!(
            block_factor(&blocks, "dec"),
            4,
            "list_blocks sees live edit"
        );
        assert_eq!(
            block_factor(&blocks, "sink"),
            2,
            "browser block keeps authored params (no runtime authority)"
        );
        let fg = state.get_flowgraph().await;
        assert_eq!(
            fg.blocks["dec"].params.as_ref().unwrap()["factor"].as_i64(),
            Some(4),
            "get_flowgraph reads through applied_doc while running"
        );

        // stop() is the single deliberate writer: it folds the live
        // state back into preset_doc (proven by the *stopped* read,
        // which has no overlay).
        assert!(state.stop().await);
        let fg = state.get_flowgraph().await;
        assert_eq!(
            fg.blocks["dec"].params.as_ref().unwrap()["factor"].as_i64(),
            Some(4),
            "stop() folded the live edit into preset_doc"
        );

        // Survives a restart — start() recomposes from preset_doc.
        state.start().await.unwrap();
        let blocks = state.list_blocks().await.unwrap();
        assert_eq!(
            block_factor(&blocks, "dec"),
            4,
            "live edit persists across stop→start"
        );
        state.stop().await;
    }

    #[tokio::test]
    async fn apply_block_params_rejects_unknown_block_id() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let err = state
            .apply_block_params("not_a_block", json!({ "x": 1 }))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("not_a_block"));
    }

    #[tokio::test]
    async fn apply_block_params_rejects_non_object_delta() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let err = state
            .apply_block_params("sink", json!(42))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("JSON object"));
    }

    fn write_preset(dir: &std::path::Path, name: &str, label: &str) {
        let doc = json!({
            "name": name,
            "label": label,
            "description": format!("{name} preset"),
            "environments": ["node", "browser"],
            "blocks": {
                "src":  { "type": "Source", "placement": "node",
                          "params": { "center_freq_hz": 0.0, "sample_rate_hz": 1000.0 } },
                "sink": { "type": "Decimator", "placement": "browser",
                          "params": { "factor": 2, "num_taps": 17,
                                      "cutoff_normalized": 0.2 } }
            },
            "wires": [["src.out", "sink.in"]]
        });
        std::fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&doc).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn list_presets_returns_empty_when_dir_unset() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        assert!(state.list_presets().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn list_presets_scans_dir_and_sorts_by_name() {
        let dir = tempdir().unwrap();
        write_preset(dir.path(), "alpha", "Alpha label");
        write_preset(dir.path(), "beta", "Beta label");
        std::fs::write(dir.path().join("notjson.txt"), b"ignored").unwrap();
        std::fs::write(dir.path().join("bad.json"), b"not json").unwrap();
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5))
            .with_presets_dir(dir.path().to_path_buf());
        let entries = state.list_presets().await.unwrap();
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "beta"]);
        assert_eq!(entries[0].label.as_deref(), Some("Alpha label"));
    }

    #[tokio::test]
    async fn load_preset_by_name_swaps_active_doc() {
        let dir = tempdir().unwrap();
        write_preset(dir.path(), "wbfm_test", "FM test");
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5))
            .with_presets_dir(dir.path().to_path_buf());
        let (doc, plan) = state.load_preset_by_name("wbfm_test").await.unwrap();
        assert_eq!(doc.name, "wbfm_test");
        assert!(plan.is_none(), "no pipeline to reconfigure while stopped");
        let current = state.get_flowgraph().await;
        assert_eq!(current.name, "wbfm_test");
    }

    #[tokio::test]
    async fn load_preset_by_name_rejects_path_traversal() {
        let dir = tempdir().unwrap();
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5))
            .with_presets_dir(dir.path().to_path_buf());
        for bad in ["..", "../etc", "foo/bar", "a.b"] {
            let err = state.load_preset_by_name(bad).await.unwrap_err();
            assert!(
                format!("{err:#}").contains("invalid preset name"),
                "name {bad:?} should be rejected, got: {err:#}"
            );
        }
    }

    #[tokio::test]
    async fn load_preset_by_name_errors_when_dir_unset() {
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5));
        let err = state.load_preset_by_name("wbfm").await.unwrap_err();
        assert!(format!("{err:#}").contains("not configured"));
    }

    /// `GET /api/presets` must only list names `POST /api/preset` accepts:
    /// a base with variants is listed as its `${stem}-${id}` slugs, never
    /// bare. (Pre-fix the 8 shipped variant families — ft8, rtty, olivia,
    /// … — were listed bare, and the AI's list→load round-trip 4xx'd on
    /// every one of them.) Likewise `catalog_visible: false` docs are
    /// omitted: the e2e canaries' `src` is a synthetic generator that
    /// `POST /api/preset` refuses to compose with a real Source.
    #[test]
    fn scan_presets_lists_loadable_variant_slugs_not_bare_base() {
        let dir = tempdir().unwrap();
        let write = |name: &str, json: serde_json::Value| {
            std::fs::write(
                dir.path().join(format!("{name}.json")),
                serde_json::to_vec(&json).unwrap(),
            )
            .unwrap();
        };
        write(
            "wbfm",
            json!({ "name": "wbfm", "label": "WBFM", "environments": ["node"],
                    "blocks": { "a": { "type": "X" } }, "wires": [] }),
        );
        write(
            "olivia",
            json!({
                "name": "olivia", "label": "Olivia", "description": "MFSK",
                "environments": ["node"],
                "blocks": { "demod": { "type": "OliviaDemod",
                                       "params": { "variant": "olivia-8-500" } } },
                "wires": [],
                "variants": [
                    { "id": "8-500", "label": "8/500", "default": true, "patch": {} },
                    { "id": "16-500", "patch": { "demod": { "variant": "olivia-16-500" } } }
                ]
            }),
        );

        // `catalog_visible: false` — hidden from the list (like the
        // browser catalog) but still resolvable by name.
        write(
            "dtmf-e2e",
            json!({ "name": "dtmf-e2e", "label": "DTMF canary", "catalog_visible": false,
                    "environments": ["node"],
                    "blocks": { "src": { "type": "DtmfAudioSource" } }, "wires": [] }),
        );

        let entries = scan_presets(dir.path()).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["olivia-16-500", "olivia-8-500", "wbfm"]);
        resolve_preset_doc(dir.path(), "dtmf-e2e").unwrap();
        // Every listed name resolves through the loader's own path.
        for n in &names {
            resolve_preset_doc(dir.path(), n).unwrap_or_else(|e| panic!("{n}: {e:#}"));
        }
        let by_name = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert_eq!(
            by_name("olivia-8-500").label.as_deref(),
            Some("Olivia — 8/500")
        );
        assert_eq!(
            by_name("olivia-16-500").label.as_deref(),
            Some("Olivia — 16-500")
        );
        assert_eq!(
            by_name("olivia-16-500").description.as_deref(),
            Some("MFSK")
        );
        assert_eq!(by_name("wbfm").label.as_deref(), Some("WBFM"));
    }

    /// `GET /api/presets/:name` (MCP `preset_detail`) accepts the same
    /// variant slugs the listing emits and returns the *patched* doc.
    #[tokio::test]
    async fn read_preset_doc_resolves_variant_slugs() {
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("olivia.json"),
            serde_json::to_vec(&json!({
                "name": "olivia", "environments": ["node"],
                "blocks": { "demod": { "type": "OliviaDemod",
                                       "params": { "variant": "olivia-8-500" } } },
                "wires": [],
                "variants": [
                    { "id": "8-500", "default": true, "patch": {} },
                    { "id": "16-500", "patch": { "demod": { "variant": "olivia-16-500" } } }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5))
            .with_presets_dir(dir.path().to_path_buf());

        let v = state.read_preset_doc("olivia-16-500").await.unwrap();
        assert_eq!(v["blocks"]["demod"]["params"]["variant"], "olivia-16-500");
        // The base file itself is still readable raw (shows the family).
        let base = state.read_preset_doc("olivia").await.unwrap();
        assert_eq!(base["variants"].as_array().map(Vec::len), Some(2));
        assert!(state.read_preset_doc("olivia-9999").await.is_err());
    }

    /// Entering the analyzer from a variant preset stashes the variant
    /// slug (`olivia-16-500`), not the doc's base name (`olivia`, which
    /// has variants and so can't be loaded bare) — leaving goes back.
    #[tokio::test]
    async fn analyzer_returns_to_the_variant_slug() {
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("olivia.json"),
            serde_json::to_vec(&json!({
                "name": "olivia", "environments": ["node"],
                "blocks": { "src": { "type": "Source", "placement": "node",
                                     "params": { "sample_rate_hz": 48000.0 } } },
                "wires": [],
                "variants": [
                    { "id": "8-500", "default": true, "patch": {} },
                    { "id": "16-500", "patch": {} }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("pan.json"),
            serde_json::to_vec(&json!({
                "name": "pan", "environments": ["node"],
                "blocks": { "src": { "type": "Source", "placement": "node",
                                     "params": { "source_kind": "stepped" } } },
                "wires": []
            }))
            .unwrap(),
        )
        .unwrap();
        let state = AppState::new(test_preset(), test_source(), Duration::from_millis(5))
            .with_presets_dir(dir.path().to_path_buf());
        state.load_preset_by_name("olivia-16-500").await.unwrap();
        assert_eq!(state.loaded_slug().as_deref(), Some("olivia-16-500"));
        state.load_preset_by_name("pan").await.unwrap();
        assert!(state.stepped_active().await);
        let (doc, _) = state.return_from_mode().await.unwrap();
        assert_eq!(doc.name, "olivia");
        assert_eq!(state.loaded_slug().as_deref(), Some("olivia-16-500"));
    }

    #[test]
    fn slug_names_doc_matches_base_and_variants_only() {
        assert!(slug_names_doc("wbfm", "wbfm"));
        assert!(slug_names_doc("ft8-ft8", "ft8"));
        assert!(!slug_names_doc("ft8x", "ft8"));
        assert!(!slug_names_doc("nbfm", "ft8"));
    }

    #[test]
    fn resolve_preset_doc_singleton_base_variant_and_errors() {
        let dir = tempdir().unwrap();
        let write = |name: &str, json: serde_json::Value| {
            std::fs::write(
                dir.path().join(format!("{name}.json")),
                serde_json::to_vec(&json).unwrap(),
            )
            .unwrap();
        };

        // Singleton — and one whose own name contains '-' (must resolve
        // directly, not be mistaken for a `${base}-${id}` split).
        write(
            "rtl433-433",
            json!({ "name": "rtl433-433", "environments": ["node"],
                    "blocks": { "a": { "type": "X" } }, "wires": [] }),
        );
        // Base with variants: default keeps base params, `wide` patches.
        write(
            "olivia",
            json!({
                "name": "olivia", "environments": ["node"],
                "blocks": { "demod": { "type": "OliviaDemod",
                                       "params": { "variant": "olivia-8-500", "afc": true } } },
                "wires": [],
                "variants": [
                    { "id": "8-500", "default": true, "patch": {} },
                    { "id": "16-500", "patch": { "demod": { "variant": "olivia-16-500" } } }
                ]
            }),
        );

        let d = resolve_preset_doc(dir.path(), "rtl433-433").unwrap();
        assert_eq!(d.name, "rtl433-433");

        // Bare base with variants is not loadable (hard cut, D-V4).
        let err = resolve_preset_doc(dir.path(), "olivia").unwrap_err();
        assert!(format!("{err:#}").contains("has variants"), "{err:#}");

        // Variant slug resolves and applies the patch.
        let d = resolve_preset_doc(dir.path(), "olivia-16-500").unwrap();
        let v = d.blocks["demod"].params.as_ref().unwrap();
        assert_eq!(v["variant"], "olivia-16-500");
        assert_eq!(v["afc"], true, "base params preserved under merge");

        // Default variant slug resolves to base params unchanged.
        let d = resolve_preset_doc(dir.path(), "olivia-8-500").unwrap();
        assert_eq!(
            d.blocks["demod"].params.as_ref().unwrap()["variant"],
            "olivia-8-500"
        );

        assert!(resolve_preset_doc(dir.path(), "nope").is_err());
        assert!(resolve_preset_doc(dir.path(), "olivia-9999").is_err());
    }
}
