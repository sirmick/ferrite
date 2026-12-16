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
    /// Follow a site from the trunked-system directory by name (a
    /// substring: `"loma prieta"`) instead of a control channel: its
    /// control channels (the follower hunts across them) and a window
    /// over as many of its voice channels as fit.
    #[serde(default)]
    pub site: Option<String>,
    /// The directory system (RadioReference sid) `site` is in, when the
    /// name is ambiguous.
    #[serde(default)]
    pub system: Option<String>,
}

/// A site chosen from the directory: its control channels and the
/// window centre for it.
struct SitePlan {
    sid: String,
    name: String,
    ccs: Vec<f64>,
    center_hz: f64,
}

fn plan_site(query: &str, sid: Option<&str>) -> Result<SitePlan, String> {
    let dir = crate::trs::directory().ok_or("no trunked-system directory is loaded")?;
    let mut hits: Vec<_> = dir
        .find_sites(sid, query)
        .filter(|(_, s)| s.control_channels().next().is_some())
        .collect();
    // An exact name beats the sites it is a substring of.
    if hits.iter().any(|(_, s)| s.name.eq_ignore_ascii_case(query)) {
        hits.retain(|(_, s)| s.name.eq_ignore_ascii_case(query));
    }
    let (sys, site) = match hits.as_slice() {
        [one] => *one,
        [] => {
            return Err(format!(
                "no P25 site with a control channel matches {query:?}"
            ))
        }
        many => {
            let names: Vec<String> = many
                .iter()
                .take(8)
                .map(|(s, x)| format!("{} (system {})", x.name, s.sid))
                .collect();
            return Err(format!(
                "{query:?} matches {} sites — be more specific or give `system`: {}",
                many.len(),
                names.join(", ")
            ));
        }
    };
    Ok(plan_for(sys, site))
}

fn plan_for(sys: &crate::trs::System, site: &crate::trs::Site) -> SitePlan {
    let freqs: Vec<f64> = site.freqs.iter().map(|(f, _)| *f).collect();
    let ccs: Vec<f64> = site.control_channels().collect();
    let center_hz = plan_window(&freqs, &ccs, USABLE_HALF_HZ);
    SitePlan {
        sid: sys.sid.clone(),
        name: site.name.clone(),
        ccs: ccs
            .into_iter()
            .filter(|f| (f - center_hz).abs() <= USABLE_HALF_HZ)
            .collect(),
        center_hz,
    }
}

/// The window centre (on a 50 kHz grid, clear of the 6.25 kHz channel
/// raster's centres) holding every control channel and as many of the
/// site's frequencies as fit in ±`half`; ties go to the centre nearest
/// their middle.
fn plan_window(freqs: &[f64], ccs: &[f64], half: f64) -> f64 {
    let lo = ccs.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = ccs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mid = |c: f64| {
        let inside: Vec<f64> = freqs
            .iter()
            .copied()
            .filter(|f| (f - c).abs() <= half)
            .collect();
        #[allow(clippy::cast_precision_loss)]
        let m = inside.iter().sum::<f64>() / inside.len().max(1) as f64;
        (inside.len(), (m - c).abs())
    };
    let step = 50_000.0;
    let mut best: Option<(f64, (usize, f64))> = None;
    let mut c = ((hi - half) / step).ceil() * step;
    while c <= lo + half {
        let score = mid(c);
        let better = best.is_none_or(|(_, b)| score.0 > b.0 || (score.0 == b.0 && score.1 < b.1));
        if better {
            best = Some((c, score));
        }
        c += step;
    }
    // Control channels wider apart than the window: centre on the first.
    best.map_or_else(|| (lo / step).round() * step, |(c, _)| c)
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

    // 2. Overrides — a directory site names its CCs and window.
    let plan = match &req.site {
        Some(q) => Some(
            plan_site(q, req.system.as_deref())
                .map_err(|m| AppError::bad_request("TRUNK_SITE", m))?,
        ),
        // A bare control channel the directory knows plans its own window.
        None if req.cc_hz > 0.0 && req.center_hz.is_none() => crate::trs::directory()
            .and_then(|d| d.by_cc(req.cc_hz))
            .map(|(sys, site)| plan_for(sys, site)),
        None => None,
    };
    let center = req
        .center_hz
        .or(plan.as_ref().map(|p| p.center_hz))
        .unwrap_or(session.center_hz);
    let cc = if req.cc_hz > 0.0 {
        req.cc_hz
    } else if let Some(first) = plan.as_ref().and_then(|p| p.ccs.first()) {
        *first
    } else {
        session.cc_hz
    };
    // The follower hunts across the site's listed control channels (only
    // one is on the air) — from the plan, or the site the CC belongs to.
    let hunt: Vec<f64> = plan.as_ref().map_or_else(
        || {
            crate::trs::directory()
                .and_then(|d| d.by_cc(cc))
                .map(|(_, site)| site.control_channels().collect())
                .unwrap_or_default()
        },
        |p| p.ccs.clone(),
    );
    let hunt: Vec<f64> = hunt
        .into_iter()
        .filter(|f| (f - center).abs() <= USABLE_HALF_HZ)
        .collect();
    if (cc - center).abs() > USABLE_HALF_HZ {
        return bad(&format!(
            "the control channel must sit within ±{:.1} MHz of the window centre",
            USABLE_HALF_HZ / 1e6
        ));
    }
    let mut src: Map<String, Value> = Map::new();
    let new_center = (center - session.center_hz).abs() > 0.5;
    if new_center {
        src.insert("center_freq_hz".into(), json!(center));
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
    if new_center {
        // A centre-only retune is applied live, without the rebuild that
        // would hand the follower its new LO through `init`.
        follow.insert("lo_hz".into(), json!(center));
    }
    if (cc - session.cc_hz).abs() > 0.5 {
        follow.insert("cc_hz".into(), json!(cc));
    }
    follow.insert("cc_hunt_hz".into(), json!(hunt));
    // The (possibly new) system's talkgroups, for the priority rules.
    follow.insert("tg_text".into(), crate::trs::talkgroup_texts(cc));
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
    if let Some(p) = plan {
        out["site_plan"] =
            json!({"system": p.sid, "site": p.name, "control_hz": p.ccs, "center_hz": p.center_hz});
    }
    Ok(Json(out))
}

/// `GET /api/trunk/systems` — the trunked-system directory (the
/// operator's RadioReference exports): every system, its type, and its
/// sites with their control channels; `bound` = the one followed now.
pub async fn get_systems() -> Json<Value> {
    Json(crate::trs::summary())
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
    let mut out = summarize(active, session.as_ref(), window, &records);
    out["health"] = if !active {
        json!({"control":"inactive"})
    } else if state.status().await != PipelineStatus::Running {
        json!({"control":"stopped"})
    } else {
        state
            .decoder_store()
            .snapshot_kind("flowdiag")
            .and_then(|k| k.current.into_values().next())
            .filter(|r| r.epoch == state.epoch() && r.at_ms >= since)
            .and_then(|r| {
                let block = r.data["blocks"]
                    .as_array()?
                    .iter()
                    .find(|b| b["type_name"] == "P25Trunk")?;
                follower_health(
                    &block["health"],
                    crate::decoder_store::now_ms().saturating_sub(r.at_ms),
                )
            })
            .unwrap_or_else(|| json!({"control":"pending"}))
    };
    // The control channel on the air — the follower may have hunted off
    // the one it started on.
    if let Some(f) = out["system"]["freq_hz"].as_f64() {
        out["cc_hz"] = json!(f);
    }
    // Which directory system the names come from, and the site the
    // control channel announces (CC frequencies repeat across a
    // statewide system's sites, so not the one found by frequency).
    let site = out["system"]["site_name"].clone();
    if let Some(cc) = out["health"]["cc_hz"].as_f64() {
        out["cc_hz"] = json!(cc);
    }
    out["directory"] = session
        .as_ref()
        .and_then(|s| crate::trs::directory().and_then(|d| d.by_cc(s.cc_hz)))
        .map_or(
            Value::Null,
            |(sys, _)| json!({"system": sys.sid, "site": site}),
        );
    out
}

/// Keep operational counters separate from call details. A stale health
/// record is not evidence that the receiver is still synchronized.
fn follower_health(h: &Value, age_ms: u64) -> Option<Value> {
    let control = h.get("control")?.as_str()?;
    if age_ms > 5000 {
        return Some(json!({"control":"stale","age_ms":age_ms}));
    }
    let alive = h["helpers_alive"].as_u64()?;
    let carriers = h["carriers"].as_u64()?;
    let workers = if h["voice_enabled"] == false {
        "disabled"
    } else if carriers == 0 {
        "idle"
    } else if alive < carriers {
        "degraded"
    } else {
        "running"
    };
    let mut out = json!({"control":control,"age_ms":age_ms,"workers":workers});
    for key in [
        "cc_hz",
        "last_valid_age_s",
        "syncs_cum",
        "tsbk_ok_cum",
        "tsbk_bad_cum",
        "cc_hunts_cum",
        "voice_enabled",
        "carriers",
        "helpers_alive",
        "calls_cum",
        "calls_followed_cum",
        "skipped_enc_cum",
        "skipped_busy_cum",
        "skipped_window_cum",
        "dropped_enc_cum",
        "tap_dropped_cum",
        "voice_samples_cum",
    ] {
        out[key] = h[key].clone();
    }
    Some(out)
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
    fn status_distinguishes_quiet_from_failed_and_stale() {
        let mut h = json!({"control":"locked","voice_enabled":true,"carriers":0,"helpers_alive":0,"skipped_busy_cum":4});
        assert_eq!(follower_health(&h, 1).unwrap()["workers"], "idle");
        h["carriers"] = json!(1);
        let v = follower_health(&h, 1).unwrap();
        assert_eq!(v["workers"], "degraded");
        assert_eq!(v["skipped_busy_cum"], 4);
        h["voice_enabled"] = json!(false);
        assert_eq!(follower_health(&h, 1).unwrap()["workers"], "disabled");
        assert_eq!(follower_health(&h, 6000).unwrap()["control"], "stale");
        assert!(follower_health(&Value::Null, 0).is_none());
    }

    #[test]
    fn a_site_window_holds_its_control_channels_and_most_voice_channels() {
        // SVRCS Central (site 2): 12 frequencies 769.08–774.48 MHz.
        let freqs = [
            769_081_250.0,
            769_368_750.0,
            769_618_750.0,
            770_281_250.0,
            770_556_250.0,
            770_831_250.0,
            771_181_250.0,
            771_481_250.0,
            771_781_250.0,
            772_081_250.0,
            774_206_250.0,
            774_481_250.0,
        ];
        let ccs = [771_781_250.0, 772_081_250.0, 774_206_250.0, 774_481_250.0];
        let c = plan_window(&freqs, &ccs, USABLE_HALF_HZ);
        assert!(
            freqs.iter().all(|f| (f - c).abs() <= USABLE_HALF_HZ),
            "all 12 fit: {c}"
        );
        assert_eq!(c % 50_000.0, 0.0);
        // BART: control channels 851.04–853.86 → one window.
        let bart = [851_037_500.0, 851_637_500.0, 853_862_500.0];
        let c = plan_window(&bart, &bart, USABLE_HALF_HZ);
        assert!(bart.iter().all(|f| (f - c).abs() <= USABLE_HALF_HZ));
        // CCs too far apart: centre on the lowest.
        let wide = [450_000_000.0, 470_000_000.0];
        assert_eq!(plan_window(&wide, &wide, USABLE_HALF_HZ), 450_000_000.0);
    }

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
