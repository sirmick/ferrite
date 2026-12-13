//! `POST /api/inspect` — characterise one signal: point the receiver at
//! it, record a few seconds of IQ, and measure what an operator reads off
//! a waterfall before naming a mode (ferrite_analysis::inspect): refined
//! centre, occupied width, level / SNR, spectral lines + FSK shift,
//! keying / duty / burst timing / periodicity, constant-envelope hint —
//! plus the spectrogram as a picture. The result is an `analysis` record
//! (tool `inspect`, drawn in the AI panel) and, when it's an emitter, its
//! headline lands on the emitter (`inspect`).
//!
//! Lease: like `tune` — while the spectrum analyzer owns the radio this is
//! 409 `RADIO_BUSY` unless `force` (which leaves the analyzer); `restore`
//! goes back to it afterwards, same sweep range.

use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use base64::Engine;
use ferrite_analysis as fa;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::analysis::{blocking, caller, open, DC_GUARD_HZ, MAX_RANGE_HZ};
use crate::app_state::{AppState, PipelineStatus};
use crate::emitters;
use crate::error::AppError;

const PANORAMA_PRESET: &str = "panorama";
/// Span when the width is unknown.
const DEFAULT_SPAN_HZ: f64 = 25_000.0;
/// Narrowest span.
const MIN_SPAN_HZ: f64 = 2_000.0;
/// Let a retuned stream settle before recording.
const SETTLE: Duration = Duration::from_millis(600);

#[derive(Debug, Deserialize)]
pub struct InspectReq {
    /// An emitter (`id` from `emitters`): its frequency and width.
    #[serde(default)]
    pub emitter_id: Option<u64>,
    /// Or a frequency, Hz.
    #[serde(default)]
    pub freq_hz: Option<f64>,
    /// Expected width, Hz (default: the emitter's; else unknown).
    #[serde(default)]
    pub width_hz: Option<f64>,
    /// Seconds of IQ (default 3, 1–15).
    #[serde(default)]
    pub secs: Option<f64>,
    /// Measure an existing snapshot instead of tuning + recording.
    #[serde(default)]
    pub snapshot: Option<String>,
    /// Try at most three matching HF presets on this recording.
    #[serde(default)]
    pub try_decode: bool,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub restore: bool,
}

/// Leave the analyzer, remembering its sweep knobs for `restore`.
async fn leave_analyzer(state: &AppState) -> Result<serde_json::Map<String, Value>, AppError> {
    let doc = serde_json::to_value(state.get_flowgraph().await).unwrap_or_default();
    let mut knobs = doc
        .pointer("/blocks/src/params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    knobs.retain(|k, _| {
        matches!(
            k.as_str(),
            "sweep_start_hz" | "sweep_stop_hz" | "rbw_hz" | "averages"
        )
    });
    state
        .return_from_mode()
        .await
        .map_err(|e| AppError::radio_or_bad_request("INSPECT_FAILED", &e))?;
    Ok(knobs)
}

pub async fn post_inspect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<InspectReq>,
) -> Result<Json<Value>, AppError> {
    let by = caller(&headers);
    // 1. What to look at.
    let known = req.emitter_id.map(|id| {
        emitters::tracker()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or(id)
    });
    let emitter = match known {
        Some(Ok(e)) => Some(e),
        Some(Err(id)) => {
            return Err(AppError::not_found(
                "EMITTER_UNKNOWN",
                format!("no emitter #{id}"),
            ))
        }
        None => None,
    };
    let freq = match (&emitter, req.freq_hz) {
        (_, Some(f)) if f.is_finite() && f > 0.0 => f,
        (Some(e), _) => e.freq_hz,
        _ => {
            return Err(AppError::bad_request(
                "INSPECT_REJECTED",
                "give emitter_id or freq_hz",
            ))
        }
    };
    let emitter = emitter.or_else(|| {
        emitters::tracker()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .at(freq)
            .cloned()
    });
    let width = req
        .width_hz
        .or(emitter.as_ref().map(|e| e.width_hz))
        .filter(|w| w.is_finite() && *w > 0.0)
        .unwrap_or(0.0);

    // 2. Point the receiver at it (unless measuring an old snapshot).
    let mut left: Option<serde_json::Map<String, Value>> = None;
    if req.snapshot.is_none() {
        if state.stepped_active().await {
            if !req.force {
                return Err(AppError::conflict(
                    "RADIO_BUSY",
                    "the spectrum analyzer owns the radio — inspect with force=true to switch \
                     to the receiver (restore=true to go back to the sweep after)",
                ));
            }
            left = Some(leave_analyzer(&state).await?);
        } else if let Some(mode) = state.mode_active().await {
            if !req.force {
                return Err(AppError::conflict(
                    "RADIO_BUSY",
                    format!(
                        "{} owns the radio — inspect with force=true to leave it",
                        crate::app_state::mode_label(&mode)
                    ),
                ));
            }
            state
                .return_from_mode()
                .await
                .map_err(|e| AppError::radio_or_bad_request("INSPECT_FAILED", &e))?;
        }
        if state.status().await != PipelineStatus::Running {
            state
                .start()
                .await
                .map_err(|e| AppError::radio_or_bad_request("INSPECT_FAILED", &e))?;
        }
        let plan = state
            .tune(freq, None, None, true)
            .await
            .map_err(|e| AppError::radio_or_bad_request("INSPECT_FAILED", &e))?;
        if plan.is_some() || left.is_some() {
            tokio::time::sleep(SETTLE).await;
        }
    }
    let secs = req.secs.unwrap_or(3.0).clamp(1.0, 15.0);
    let result = measure(&state, &by, req.snapshot.as_deref(), secs, freq, width).await;

    // 3. Hand the radio back to the sweep if asked (even after an error).
    let mut restored = false;
    if let (Some(knobs), true) = (left, req.restore) {
        state
            .load_preset_by_name(PANORAMA_PRESET)
            .await
            .map_err(|e| AppError::radio_or_bad_request("INSPECT_FAILED", &e))?;
        if !knobs.is_empty() {
            let _ = state.apply_src_params(knobs).await;
        }
        restored = true;
    }
    let (mut out, f, analysis_id) = result?;

    let plans = candidates(&f);
    out["candidates"] = json!(plans
        .iter()
        .map(|(preset, dial)| json!({"preset":preset,"freq_hz":dial}))
        .collect::<Vec<_>>());
    if req.try_decode {
        let id = out["snapshot"]["id"]
            .as_str()
            .ok_or_else(|| AppError::internal("INSPECT_FAILED", "missing snapshot id"))?;
        let attempts = try_candidates(&state, &headers, id, &plans).await;
        out["attempts"] = json!(attempts);
    }

    // 4. Remember it on the emitter.
    if let Some(e) = &emitter {
        let summary = json!({
            "at_ms": crate::capture::now_ms(),
            "analysis_id": analysis_id,
            "by": by,
            "hint": f.hint,
            "freq_hz": f.freq_hz,
            "occupied_hz": f.occupied_hz,
            "snr_db": f.snr_db,
            "duty": f.duty,
            "keyed": f.keyed,
            "fsk_shift_hz": f.fsk_shift_hz,
            "period_s": f.bursts.period_s.or(f.envelope_period_s),
            "constant_envelope": f.constant_envelope,
        });
        let updated = emitters::tracker()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .attach_inspect(e.id, summary);
        if let Some(u) = updated {
            state
                .decoder_store()
                .apply(emitters::KIND, serde_json::to_value(&u).unwrap_or_default());
        }
        out["emitter"] =
            json!({ "id": e.id, "label": e.label, "band": e.band, "status": e.status });
    }
    out["restored"] = json!(restored);
    Ok(Json(out))
}

/// Record (or reuse) a snapshot and measure it; the response body, the
/// features, and the analysis record id.
async fn measure(
    state: &AppState,
    by: &str,
    snapshot: Option<&str>,
    secs: f64,
    freq: f64,
    width: f64,
) -> Result<(Value, fa::Features, String), AppError> {
    let (snap, path) = state.snapshot_for(snapshot, Some(secs)).await?;
    let half = snap.rate_hz / 2.0 * 0.95;
    let (s_lo, s_hi) = (snap.center_hz - half, snap.center_hz + half);
    if !(s_lo..=s_hi).contains(&freq) {
        return Err(AppError::bad_request(
            "INSPECT_REJECTED",
            format!(
                "{:.4} MHz is outside the snapshot ({:.4}–{:.4} MHz)",
                freq / 1e6,
                s_lo / 1e6,
                s_hi / 1e6
            ),
        ));
    }
    let span = if width > 0.0 {
        (width * 3.0).max(width + MIN_SPAN_HZ)
    } else {
        DEFAULT_SPAN_HZ
    }
    .clamp(MIN_SPAN_HZ, MAX_RANGE_HZ);
    let lo = (freq - span / 2.0).max(s_lo);
    let hi = (freq + span / 2.0).min(s_hi);
    let p = fa::InspectParams {
        lo_hz: lo,
        hi_hz: hi,
        freq_hz: freq,
        width_hz: width,
        dc_hz: (snap.tapped == "src").then_some(snap.center_hz),
        dc_guard_hz: DC_GUARD_HZ.min(span / 20.0),
    };
    let meta = fa::IqMeta {
        rate_hz: snap.rate_hz,
        center_hz: snap.center_hz,
    };
    let r = blocking(move || fa::inspect(|| open(&path), meta, p)).await?;
    let png = fa::png::spectrogram_png(&r.spectrogram);
    let text = fa::text::inspect(&r.features, &r.spectrogram);
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut result = serde_json::to_value(&r.spectrogram).unwrap_or_default();
    result["features"] = serde_json::to_value(&r.features).unwrap_or_default();
    let body = json!({
        "params": { "freq_hz": freq, "width_hz": width, "lo_hz": lo, "hi_hz": hi, "secs": secs },
        "result": result,
        "cells_b64": b64.encode(&r.spectrogram.cells),
        "text": text,
    });
    let id = state.publish_analysis("inspect", by, &snap, body);
    let out = json!({
        "analysis_id": id,
        "snapshot": snap,
        "lo_hz": lo,
        "hi_hz": hi,
        "features": r.features,
        "spectrogram": {
            "f0_hz": r.spectrogram.f0_hz, "df_hz": r.spectrogram.df_hz,
            "dt_s": r.spectrogram.dt_s, "rows": r.spectrogram.rows, "cols": r.spectrogram.cols,
            "note": "time runs down, frequency left → right",
        },
        "segments": r.envelope.segments.iter().take(40).collect::<Vec<_>>(),
        "text": text,
        "png_b64": b64.encode(&png),
    });
    Ok((out, r.features, id))
}

/// Only propose a decoder when the measurement supports its tuning.
/// Frequency is the USB dial, not the RF midpoint of a tone pair.
fn candidates(f: &fa::Features) -> Vec<(&'static str, f64)> {
    if f.snr_db < 12.0 || f.duty < 0.05 {
        return vec![];
    }
    // A pair of strong edge tones can be the preamble of a multitone
    // signal. Use the occupied width and interior lines as well as shift.
    let dial = (f.freq_hz - 1500.0).round();
    let width = f.occupied_hz;
    let tones = f.tones.len();
    if f.snr_db >= 15.0 && f.secs >= 2.0 && f.res_hz <= 12.0 {
        let active = f.tones.iter().filter(|t| t.share >= 0.05).count();
        if (420.0..=570.0).contains(&width) && tones >= 5 && f.duty >= 0.5 {
            return vec![("olivia-8-500", dial), ("contestia-8-500", dial)];
        }
        if (230.0..=340.0).contains(&width) && active >= 4 && f.constant_envelope {
            return vec![("dominoex-16", dial), ("dominoex-16-rev", dial)];
        }
        if (110.0..=175.0).contains(&width)
            && active >= 3
            && tones >= 5
            && f.envelope_period_s
                .is_some_and(|s| (0.21..=0.29).contains(&s))
        {
            let mid = f
                .tones
                .iter()
                .map(|t| t.freq_hz)
                .fold(f64::INFINITY, f64::min)
                + f.tones
                    .iter()
                    .map(|t| t.freq_hz)
                    .fold(f64::NEG_INFINITY, f64::max);
            return vec![("throb-4", (mid / 2.0 - 1500.0).round())];
        }
        if (900.0..=1120.0).contains(&width)
            && tones >= 2
            && !f.constant_envelope
            && (f.tones[0].freq_hz - f.tones[1].freq_hz).abs() > 850.0
        {
            return vec![("mt63-1000L", dial), ("mt63-1000S", dial)];
        }
        if (38.0..=85.0).contains(&width)
            && !f.keyed
            && f.constant_envelope
            && f.duty >= 0.6
            && width >= 6.0 * f.res_hz
            && tones <= 2
            && f.fsk_shift_hz.is_none()
        {
            return vec![("psk31-31", dial)];
        }
    }
    if let (Some(mid), Some(shift)) = (f.fsk_center_hz, f.fsk_shift_hz) {
        let dial = (mid - 1500.0).round();
        let near = |hz: f64| (shift - hz).abs() <= (2.0 * f.res_hz).clamp(12.0, 30.0);
        if near(170.0) {
            return match f.fsk_baud {
                Some(b) if b == 100.0 => vec![("rtty-100-170", dial)],
                Some(b) if b == 75.0 => vec![("rtty-75-170", dial)],
                Some(b) if b == 50.0 => vec![
                    ("rtty-50-170", dial),
                    ("rtty-45-170", dial),
                    ("rtty-45-170-rev", dial),
                ],
                _ => vec![
                    ("rtty-45-170", dial),
                    ("rtty-45-170-rev", dial),
                    ("rtty-50-170", dial),
                ],
            };
        }
        if near(425.0) {
            return vec![("rtty-45-425", dial)];
        }
        if near(850.0) {
            return vec![("rtty-75-850", dial)];
        }
    } else if f.keyed && f.occupied_hz < 180.0 && f.bursts.count >= 3 {
        if let Some(tone) = f.tones.first() {
            return vec![("cw", (tone.freq_hz - 700.0).round())];
        }
    }
    vec![]
}

/// Text modes have no checksum. Count recognizable structure without
/// claiming a lock from arbitrary characters or selecting a winner.
fn evidence(text: &str) -> Value {
    let words = text
        .split_whitespace()
        .filter(|w| w.len() >= 3 && w.chars().all(|c| c.is_ascii_alphanumeric()))
        .count();
    let chars = text.chars().filter(|c| !c.is_whitespace()).count();
    let label = if chars == 0 {
        "empty"
    } else if words >= 3 && chars >= 12 {
        "word_groups"
    } else {
        "fragment"
    };
    json!({"characters":chars,"word_groups":words,"evidence":label,"verified":false})
}

async fn try_candidates(
    state: &AppState,
    headers: &HeaderMap,
    snapshot: &str,
    plans: &[(&str, f64)],
) -> Vec<Value> {
    use futures_util::future::join_all;
    // Separate child processes isolate fldigi globals. Stable sorting
    // preserves the measurement preference on ties.
    let mut results = join_all(plans.iter().take(3).map(|&(preset, dial)| async move {
        let req = crate::decode_api::DecodeReq {
            snapshot: Some(snapshot.to_owned()),
            preset: preset.to_owned(),
            freq_hz: Some(dial),
            speed: Some(20.0),
            redact: true,
            ..Default::default()
        };
        let mut attempt = json!({"preset":preset,"freq_hz":dial});
        match crate::decode_api::post_decode(State(state.clone()), headers.clone(), Json(req)).await
        {
            Ok(Json(reply)) => {
                let text = reply["decodes"]["text"]["fldigi"].as_str().unwrap_or("");
                attempt["text"] = json!(text.chars().take(256).collect::<String>());
                attempt["truncated"] = json!(text.chars().count() > 256);
                attempt["quality"] = evidence(text);
            }
            Err(e) => {
                tracing::warn!(?e, preset, "inspect candidate failed");
                attempt["error"] = json!("offline decode failed");
            }
        }
        attempt
    }))
    .await;
    results.sort_by_key(|v| {
        let q = &v["quality"];
        std::cmp::Reverse((
            q["evidence"] == "word_groups",
            q["word_groups"].as_u64(),
            q["characters"].as_u64(),
        ))
    });
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn garbage_is_not_a_verified_decode() {
        assert_eq!(evidence(" \r\n")["evidence"], "empty");
        assert_eq!(evidence("TPX)")["evidence"], "fragment");
        let v = evidence("THE QUICK BROWN FOX");
        assert_eq!(v["evidence"], "word_groups");
        assert_eq!(v["verified"], false);
    }
}
