//! `/api/trunk` — trunk following as a radio-owning mode (like the
//! spectrum analyzer). `POST` enters it on a control channel, `GET` reads
//! the system picture (identity, channel plan, sites, calls in progress,
//! recent calls), `DELETE` leaves it and restores the receiver.
//!
//! The mode is the `trunk-p25` preset (`radio_mode: "trunk"`): the radio
//! runs at [`TRUNK_RATE_HZ`] across the system and one `P25Trunk` block
//! decodes the control channel and follows voice on clear grants (a DDC +
//! dsd-fme per carrier); its records land in the `trunk` store kind and
//! each call's speech in `<captures>/calls/`.
//!
//! Lease: entering takes the radio from a running receiver only with
//! `force` (409 `RADIO_BUSY` otherwise), exactly like `sweep`.

use std::collections::BTreeMap;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::app_state::{mode_label, AppState, PipelineStatus};
use crate::error::AppError;

pub const TRUNK_PRESET: &str = "trunk-p25";
/// Full-span rate: ÷200 is exactly the control channel's 48 kHz.
pub const TRUNK_RATE_HZ: f64 = 9_600_000.0;
/// The analog filter at that rate (RSPdx: 8 MHz at ≥ 8 MS/s).
pub const TRUNK_BW_HZ: f64 = 8_000_000.0;
/// Usable half-width of the window (inside the 8 MHz filter, clear of
/// its skirts).
const USABLE_HALF_HZ: f64 = 3_800_000.0;
/// Default LO offset below the control channel when no centre is given:
/// keeps the CC off the DC spike and the window mostly below it (700 MHz
/// systems put voice channels below their CCs at least as often as not).
const DEFAULT_CC_ABOVE_LO_HZ: f64 = 1_000_000.0;
/// Recent ended calls returned by `GET`.
const RECENT_CALLS: usize = 25;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrunkReq {
    /// The control channel to follow, Hz.
    pub cc_hz: f64,
    /// Window centre (the LO), Hz. Default: 1 MHz below the CC. Place it
    /// so the voice channels fall inside ±3.8 MHz — `GET` flags calls
    /// outside the window.
    #[serde(default)]
    pub center_hz: Option<f64>,
    /// Front-end overrides; unset ones come from the station profile's
    /// row for the control channel.
    #[serde(default)]
    pub antenna: Option<String>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub station: Option<bool>,
    /// Follow voice on clear grants (default true; `false` = control
    /// channel only, calls as metadata).
    #[serde(default)]
    pub voice: Option<bool>,
    /// Voice carriers followed at once (default 4; a Phase II carrier
    /// carries two calls).
    #[serde(default)]
    pub max_carriers: Option<usize>,
    /// Take the radio from a running receiver / the analyzer.
    #[serde(default)]
    pub force: bool,
}

/// Where per-call WAVs go: `<captures>/calls`, else under /tmp.
fn calls_dir(state: &AppState) -> String {
    let dir = state.captures_dir().map_or_else(
        || std::path::PathBuf::from("/tmp/ferrite-captures/calls"),
        |d| d.join("calls"),
    );
    // Absolute, so the records' `path` is usable from any caller.
    let _ = std::fs::create_dir_all(&dir);
    std::fs::canonicalize(&dir)
        .unwrap_or(dir)
        .display()
        .to_string()
}

/// `POST /api/trunk`.
pub async fn post_trunk(
    State(state): State<AppState>,
    Json(req): Json<TrunkReq>,
) -> Result<Json<Value>, AppError> {
    if !(req.cc_hz.is_finite() && req.cc_hz > 1e6) {
        return Err(AppError::bad_request(
            "TRUNK_REJECTED",
            "give cc_hz, the control channel's frequency",
        ));
    }
    let center = req.center_hz.unwrap_or(req.cc_hz - DEFAULT_CC_ABOVE_LO_HZ);
    if (req.cc_hz - center).abs() > USABLE_HALF_HZ {
        return Err(AppError::bad_request(
            "TRUNK_REJECTED",
            format!(
                "the control channel must sit within ±{:.1} MHz of center_hz",
                USABLE_HALF_HZ / 1e6
            ),
        ));
    }

    // 1. The radio.
    let mode = state.mode_active().await;
    if mode.as_deref() != Some("trunk") {
        let busy = match &mode {
            Some(m) => Some(mode_label(m)),
            None => (state.status().await == PipelineStatus::Running)
                .then(|| "the receiver".to_string()),
        };
        if let Some(who) = busy {
            if !req.force {
                return Err(AppError::conflict(
                    "RADIO_BUSY",
                    format!("{who} is using the radio — pass force=true to switch it to trunk following"),
                ));
            }
        }
        if mode.is_some() {
            state
                .return_from_mode()
                .await
                .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
        }
        state
            .load_preset_by_name(TRUNK_PRESET)
            .await
            .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    }

    // 2. The front end: the full window, the station's row for the CC.
    let station = crate::station::load(&state.decoder_store());
    let row = if req.station.unwrap_or(true) {
        station.band_for(req.cc_hz).cloned()
    } else {
        None
    };
    let mut fe: Map<String, Value> = row
        .as_ref()
        .map(crate::station::BandProfile::src_params)
        .unwrap_or_default();
    if let Some(a) = &req.antenna {
        fe.insert("antenna".into(), json!(a));
    }
    if let Some(g) = req.gain_db {
        fe.insert("gain_db".into(), json!(g));
    }
    fe.insert("agc".into(), json!(false));
    let mut src = fe.clone();
    src.insert("center_freq_hz".into(), json!(center));
    src.insert("sample_rate_hz".into(), json!(TRUNK_RATE_HZ));
    src.insert("bandwidth_hz".into(), json!(TRUNK_BW_HZ));
    state
        .apply_src_params(src)
        .await
        .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    let mut follow = json!({
        "cc_shift_hz": req.cc_hz - center,
        "center_freq_hz": center,
        "record_dir": calls_dir(&state),
        "voice": req.voice.unwrap_or(true),
    });
    if let Some(n) = req.max_carriers {
        follow["max_carriers"] = json!(n.min(16));
    }
    state
        .apply_block_params("trunk", follow)
        .await
        .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    if state.status().await != PipelineStatus::Running {
        state
            .start()
            .await
            .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    }
    // A new session starts a fresh call log: calls left open by a
    // previous run (pipeline stopped, daemon restarted) never got their
    // `end` and would show as on air forever. Recordings stay on disk.
    if mode.as_deref() != Some("trunk") {
        state.decoder_store().reset_kind("trunk");
    }
    state.set_trunk_session(Some(crate::app_state::TrunkSession {
        cc_hz: req.cc_hz,
        center_hz: center,
        started_ms: now_ms(),
    }));
    let mut out = status(&state).await;
    out["front_end"] = json!({
        "applied": Value::Object(fe),
        "band": row.and_then(|r| r.label),
    });
    Ok(Json(out))
}

/// `GET /api/trunk/audio/:file` — one recorded call (`<ms>-tg<TG>.wav`)
/// from the calls directory, for the calls pane's play button. Only bare
/// file names of that shape are served.
pub async fn get_call_audio(
    State(state): State<AppState>,
    axum::extract::Path(file): axum::extract::Path<String>,
) -> Result<axum::response::Response, AppError> {
    use axum::response::IntoResponse;
    let ok = file.ends_with(".wav")
        && file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !file.contains("..");
    if !ok {
        return Err(AppError::bad_request(
            "TRUNK_AUDIO",
            "not a call recording name",
        ));
    }
    let path = std::path::Path::new(&calls_dir(&state)).join(&file);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| AppError::not_found("TRUNK_AUDIO", format!("{file}: {e}")))?;
    Ok(([(axum::http::header::CONTENT_TYPE, "audio/wav")], bytes).into_response())
}

/// `GET /api/trunk`.
pub async fn get_trunk(State(state): State<AppState>) -> Json<Value> {
    Json(status(&state).await)
}

/// `DELETE /api/trunk` — leave the mode, restore the receiver.
pub async fn delete_trunk(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    let summary = status(&state).await;
    if state.mode_active().await.as_deref() == Some("trunk") {
        state
            .return_from_mode()
            .await
            .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    }
    state.set_trunk_session(None);
    Ok(Json(json!({ "left": true, "last": summary })))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The system picture from the `trunk` log since the session began.
async fn status(state: &AppState) -> Value {
    let active = state.mode_active().await.as_deref() == Some("trunk");
    let session = state.trunk_session();
    let since = session.as_ref().map_or(0, |s| s.started_ms);
    let records: Vec<(u64, Value)> = state
        .decoder_store()
        .snapshot_kind("trunk")
        .map(|k| {
            k.recent
                .into_iter()
                .filter(|r| r.at_ms >= since)
                .map(|r| (r.at_ms, r.data))
                .collect()
        })
        .unwrap_or_default();
    let window = session.as_ref().map(|s| (s.center_hz, USABLE_HALF_HZ));
    summarize(active, session.as_ref(), window, &records)
}

/// Pure fold of `trunk` records into the status payload.
fn summarize(
    active: bool,
    session: Option<&crate::app_state::TrunkSession>,
    window: Option<(f64, f64)>,
    records: &[(u64, Value)],
) -> Value {
    let mut system = Value::Null;
    let mut idens: BTreeMap<u64, Value> = BTreeMap::new();
    let mut sites: Vec<Value> = Vec::new();
    let mut calls: BTreeMap<String, Value> = BTreeMap::new();
    let mut ended: Vec<Value> = Vec::new();
    let mut by_tg: BTreeMap<u64, (u64, f64, bool)> = BTreeMap::new();
    let key = |d: &Value| format!("{}/{}", d["tg"], d["ch"].as_str().unwrap_or(""));
    let in_window = |d: &Value| match (window, d["freq_hz"].as_f64()) {
        (Some((c, half)), Some(f)) => Value::Bool((f - c).abs() <= half),
        _ => Value::Null,
    };
    let mut recorded = 0u64;
    for (at_ms, d) in records {
        // dsd-fme's own records (t = "dsd", per voice carrier) share the
        // kind; only the tracker's describe the system.
        if d["t"].as_str() != Some("trunk") {
            continue;
        }
        if d["event"] == "end" && d.get("path").is_some() {
            recorded += 1;
        }
        match d["event"].as_str().unwrap_or("") {
            "system" => system = d.clone(),
            "iden" => {
                idens.insert(d["iden"].as_u64().unwrap_or(0), d.clone());
            }
            "site" => sites.push(d.clone()),
            "call" => {
                let mut c = d.clone();
                c["started_ms"] = json!(at_ms);
                c["in_window"] = in_window(d);
                calls.insert(key(d), c);
            }
            "end" => {
                let started = calls.remove(&key(d)).map(|c| c["started_ms"].clone());
                let mut e = d.clone();
                e["ended_ms"] = json!(at_ms);
                if let Some(s) = started {
                    e["started_ms"] = s;
                }
                if let Some(tg) = d["tg"].as_u64() {
                    let t = by_tg.entry(tg).or_insert((0, 0.0, false));
                    t.0 += 1;
                    t.1 += d["duration_s"].as_f64().unwrap_or(0.0);
                    t.2 |= d["enc"].as_bool().unwrap_or(false);
                }
                ended.push(e);
            }
            _ => {}
        }
    }
    let recent: Vec<Value> = ended.iter().rev().take(RECENT_CALLS).cloned().collect();
    let talkgroups: Vec<Value> = by_tg
        .iter()
        .map(|(tg, (n, secs, enc))| json!({"tg": tg, "calls": n, "airtime_s": (secs * 10.0).round() / 10.0, "enc": enc}))
        .collect();
    json!({
        "active": active,
        "cc_hz": session.map(|s| s.cc_hz),
        "center_hz": session.map(|s| s.center_hz),
        "window_hz": window.map(|(c, h)| [c - h, c + h]),
        "system": system,
        "idens": idens.into_values().collect::<Vec<_>>(),
        "sites": sites,
        "calls": calls.into_values().collect::<Vec<_>>(),
        "recent_calls": recent,
        "talkgroups": talkgroups,
        "recorded_calls": recorded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_pairs_calls_with_their_ends_and_flags_the_window() {
        let s = crate::app_state::TrunkSession {
            cc_hz: 774_206_250.0,
            center_hz: 772_000_000.0,
            started_ms: 0,
        };
        let recs = vec![
            (
                1,
                json!({"t":"trunk","event":"system","wacn":"BEE00","sysid":"5E4"}),
            ),
            (
                2,
                json!({"t":"trunk","event":"call","tg":1558,"ch":"3584","freq_hz":770_831_250.0}),
            ),
            (
                3,
                json!({"t":"trunk","event":"call","tg":1801,"ch":"3585","freq_hz":776_831_250.0,"enc":true}),
            ),
            // A dsd-fme record on the same kind must not count as a call.
            (4, json!({"t":"dsd","event":"call","tgt":"99"})),
            (
                9,
                json!({"t":"trunk","event":"end","tg":1558,"ch":"3584","duration_s":4.5,"path":"/x.wav"}),
            ),
        ];
        let v = summarize(true, Some(&s), Some((772_000_000.0, USABLE_HALF_HZ)), &recs);
        assert_eq!(v["system"]["wacn"], "BEE00");
        let calls = v["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 1, "1558 ended, 1801 still up");
        assert_eq!(calls[0]["tg"], 1801);
        assert_eq!(calls[0]["in_window"], false);
        assert_eq!(v["recent_calls"][0]["started_ms"], 2);
        assert_eq!(v["talkgroups"][0]["tg"], 1558);
        assert_eq!(v["talkgroups"][0]["airtime_s"], 4.5);
        assert_eq!(v["recorded_calls"], 1);
    }
}
