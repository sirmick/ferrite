//! `/api/trunk` — trunk following as a radio-owning mode (like the
//! spectrum analyzer). `POST` enters it on a control channel, `GET` reads
//! the system picture (identity, channel plan, sites, calls in progress,
//! recent calls), `DELETE` leaves it and restores the receiver.
//!
//! The mode is the `trunk-p25` preset (`radio_mode: "trunk"`): the radio
//! runs at 9.6 MS/s across the system and one `P25Trunk` block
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
/// Usable half-width of the window (inside the 8 MHz filter, clear of
/// its skirts).
const USABLE_HALF_HZ: f64 = 3_800_000.0;
/// Recent ended calls returned by `GET`.
const RECENT_CALLS: usize = 25;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrunkReq {
    /// The control channel to follow, Hz (default: the preset's).
    #[serde(default)]
    pub cc_hz: f64,
    /// Window centre (the LO), Hz (default: the preset's). Voice channels
    /// must fall within ±3.8 MHz — `GET` flags calls outside.
    #[serde(default)]
    pub center_hz: Option<f64>,
    /// Front-end overrides (default: the station row for the centre,
    /// applied when the preset loads).
    #[serde(default)]
    pub antenna: Option<String>,
    #[serde(default)]
    pub gain_db: Option<f64>,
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

/// `POST /api/trunk` — enter (or adjust) trunk following. Entering is
/// loading the `trunk-p25` preset, exactly as the catalog does: its own
/// window, the station row for it, a fresh call log, recording. Given
/// fields then override the preset: `cc_hz` / `voice` / `max_carriers`
/// on the follower, `center_hz` / `antenna` / `gain_db` on the radio.
pub async fn post_trunk(
    State(state): State<AppState>,
    Json(req): Json<TrunkReq>,
) -> Result<Json<Value>, AppError> {
    let bad = |m: &str| Err(AppError::bad_request("TRUNK_REJECTED", m.to_string()));
    if req.cc_hz != 0.0 && !(req.cc_hz.is_finite() && req.cc_hz > 1e6) {
        return bad("cc_hz must be the control channel's frequency in Hz");
    }

    // 1. The radio: entering is loading the preset.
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
    let Some(mut session) = state.trunk_session() else {
        return Err(AppError::bad_request(
            "TRUNK_FAILED",
            "trunk following did not start (no session)",
        ));
    };

    // 2. Overrides.
    let center = req.center_hz.unwrap_or(session.center_hz);
    let cc = if req.cc_hz > 0.0 {
        req.cc_hz
    } else {
        session.cc_hz
    };
    if (cc - center).abs() > USABLE_HALF_HZ {
        return bad(&format!(
            "the control channel must sit within ±{:.1} MHz of the window centre",
            USABLE_HALF_HZ / 1e6
        ));
    }
    let mut src: Map<String, Value> = Map::new();
    if let Some(c) = req.center_hz {
        src.insert("center_freq_hz".into(), json!(c));
    }
    if let Some(a) = &req.antenna {
        src.insert("antenna".into(), json!(a));
    }
    if let Some(g) = req.gain_db {
        src.insert("gain_db".into(), json!(g));
        src.insert("agc".into(), json!(false));
    }
    if !src.is_empty() {
        state
            .apply_src_params(src.clone())
            .await
            .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    }
    let mut follow = Map::new();
    if req.center_hz.is_some() {
        // A centre-only retune is applied live, without the rebuild that
        // would hand the follower its new LO through `init`.
        follow.insert("lo_hz".into(), json!(center));
    }
    if req.cc_hz > 0.0 {
        follow.insert("cc_hz".into(), json!(req.cc_hz));
    }
    if let Some(v) = req.voice {
        follow.insert("voice".into(), json!(v));
    }
    if let Some(n) = req.max_carriers {
        follow.insert("max_carriers".into(), json!(n.min(16)));
    }
    if !follow.is_empty() {
        state
            .apply_block_params("trunk", Value::Object(follow))
            .await
            .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    }
    if state.status().await != PipelineStatus::Running {
        state
            .start()
            .await
            .map_err(|e| AppError::radio_or_bad_request("TRUNK_FAILED", &e))?;
    }
    session.cc_hz = cc;
    session.center_hz = center;
    state.set_trunk_session(Some(session));
    let mut out = status(&state).await;
    out["front_end"] = json!({ "overrides": Value::Object(src) });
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
    let path = std::path::Path::new(&state.calls_dir()).join(&file);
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
        .map(|(tg, (n, secs, enc))| {
            let name = u32::try_from(*tg).ok().and_then(crate::trs::talkgroup);
            json!({"tg": tg, "name": name.map(|t| &t.alpha), "agency": name.map(|t| &t.group), "calls": n, "airtime_s": (secs * 10.0).round() / 10.0, "enc": enc})
        })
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
