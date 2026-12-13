//! `POST /api/listen` — "listen to this frequency with this decoder":
//! load the preset (if it changes), set the front end from the station
//! profile's row for the frequency (or the caller's overrides), tune,
//! start — one call instead of four that could each fail quietly. With
//! `secs`, it then listens: the decodes that arrived, what each decoder
//! saw (its `flowdiag` health, as deltas over the window) and a verdict
//! that tells "nothing there" from "a signal it can't sync" from "syncs
//! that never decode".
//!
//! Lease: like `tune` — while the spectrum analyzer owns the radio this
//! is 409 `RADIO_BUSY` unless `force`.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::app_state::{AppState, PipelineStatus};
use crate::error::AppError;

/// Longest listen window, seconds.
const MAX_SECS: f64 = 300.0;
/// Decodes returned in full (the rest are counted).
const MAX_RECORDS: usize = 20;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListenReq {
    /// Frequency to listen at, Hz (the dial, as `tune`). Omit when
    /// giving `carrier_hz`.
    #[serde(default)]
    pub freq_hz: f64,
    /// Or: the signal's RF centre. The dial is derived after the preset
    /// loads, so the signal lands on its decoder's `rx_freq_hz` (the
    /// fldigi modes' 1500 Hz, CW's tone) — `tune --carrier`'s rule.
    #[serde(default)]
    pub carrier_hz: Option<f64>,
    /// Preset slug (`nbfm`, `ft8-ft8`, `dsd-fme`, …). Omit to keep the
    /// running receiver preset.
    #[serde(default)]
    pub preset: Option<String>,
    /// Front-end overrides; unset ones come from the station profile.
    #[serde(default)]
    pub antenna: Option<String>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub agc: Option<bool>,
    /// Apply the station profile's row for `freq_hz` (default true).
    #[serde(default)]
    pub station: Option<bool>,
    /// Listen this long after tuning and report (0 / omitted = return
    /// once tuned).
    #[serde(default)]
    pub secs: Option<f64>,
    /// Take the radio from the spectrum analyzer.
    #[serde(default)]
    pub force: bool,
    /// Replace private message bodies (pager) in the reply.
    #[serde(default)]
    pub redact: bool,
    /// Record the channel IQ (`.cf32` + sidecar) for exactly the listen
    /// window, so the decodes in this reply are that capture's live
    /// proof — no second call, no guessing a capture length.
    #[serde(default)]
    pub capture_out: Option<String>,
    /// Stop listening (and capturing) early once this many decodes have
    /// arrived — for bursty channels (APRS, pagers): give `secs` as the
    /// ceiling.
    #[serde(default)]
    pub until: Option<u64>,
}

/// Records of `kinds` folded after `start_seq`, each seq once.
fn count_new(store: &crate::decoder_store::DecoderStore, kinds: &[String], start_seq: u64) -> u64 {
    kinds
        .iter()
        .filter_map(|k| store.snapshot_kind(k))
        .map(|ks| {
            let mut seen = std::collections::HashSet::new();
            ks.recent
                .iter()
                .chain(ks.current.values())
                .filter(|r| r.seq > start_seq && seen.insert(r.seq))
                .count() as u64
        })
        .sum()
}

fn caller(headers: &HeaderMap) -> String {
    headers
        .get("x-ferrite-via")
        .and_then(|v| v.to_str().ok())
        .map_or_else(|| "ui".to_string(), str::to_string)
}

/// The decode kinds a preset publishes: every `ui:<kind>` wire target
/// that carries decodes (not meters / views).
fn decode_kinds(doc: &ferrite_runtime::FlowgraphDoc) -> Vec<String> {
    let mut kinds: Vec<String> = doc
        .wires
        .iter()
        .filter_map(|w| w.dst.strip_prefix("ui:"))
        .map(|k| k.split('.').next().unwrap_or(k).to_string())
        .filter(|k| crate::decoder_store::is_decode_kind(k))
        .filter(|k| !matches!(k.as_str(), "fft" | "audio" | "waterfall" | "panorama"))
        .collect();
    kinds.sort();
    kinds.dedup();
    kinds
}

/// `{block_id: health}` from the store's latest `flowdiag`, plus each
/// block's type and input sample count. Empty while the latest flowdiag
/// still describes the previous graph: right after a preset load the
/// store holds the *old* decoder's counters, and diffing the new block
/// against them zeroed every delta ("no slot completed" next to 19 FT8
/// decodes).
fn health_now(state: &AppState) -> BTreeMap<String, Value> {
    let Some(diag) = state
        .decoder_store()
        .snapshot_kind("flowdiag")
        .and_then(|k| k.current.into_values().next())
        .filter(|d| d.epoch == state.epoch())
    else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for b in diag.data["blocks"].as_array().into_iter().flatten() {
        let Some(h) = b.get("health").filter(|h| h.is_object()) else {
            continue;
        };
        let id = b["id"].as_str().unwrap_or_default().to_string();
        let mut h = h.clone();
        h["type"] = b["type_name"].clone();
        out.insert(id, h);
    }
    out
}

/// `after` with every `*_cum` counter replaced by its increase since
/// `before` (keys renamed without `_cum`; `frames_cum` maps diffed per
/// frame type).
pub(crate) fn health_delta(before: Option<&Value>, after: &Value) -> Value {
    let mut out = Map::new();
    for (k, v) in after.as_object().into_iter().flatten() {
        let Some(name) = k.strip_suffix("_cum") else {
            out.insert(k.clone(), v.clone());
            continue;
        };
        let prev = before.and_then(|b| b.get(k));
        // A counter below its baseline was reset (the block was rebuilt
        // mid-window): everything it counted is new.
        let d = match (v, prev) {
            (Value::Number(a), Some(Value::Number(b))) => {
                let (a, b) = (a.as_u64().unwrap_or(0), b.as_u64().unwrap_or(0));
                json!(if a < b { a } else { a - b })
            }
            (Value::Object(a), prev) => {
                let mut m = Map::new();
                for (fk, fv) in a {
                    let p = prev
                        .and_then(|p| p.get(fk))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let a = fv.as_u64().unwrap_or(0);
                    let n = if a < p { a } else { a - p };
                    if n > 0 {
                        m.insert(fk.clone(), json!(n));
                    }
                }
                Value::Object(m)
            }
            _ => v.clone(),
        };
        out.insert(name.to_string(), d);
    }
    Value::Object(out)
}

fn u(h: &Value, k: &str) -> u64 {
    h.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// One line per decoder about what it saw over the window.
pub(crate) fn decoder_verdict(id: &str, h: &Value, secs: f64) -> Option<String> {
    let level = h
        .get("input_dbfs")
        .and_then(Value::as_f64)
        .map(|d| format!(" (input {d:.1} dBFS)"))
        .unwrap_or_default();
    if h.get("samples").is_some() && u(h, "samples") == 0 {
        return Some(format!(
            "{id}: no samples reached it — the chain is stalled or the source is down (check `health` / `flowdiag`)"
        ));
    }
    let line = match h["type"].as_str().unwrap_or_default() {
        "Ft8Demod" => {
            let (slots, dec) = (u(h, "slots"), u(h, "decodes"));
            let cand = u(h, "last_slot_candidates");
            if slots == 0 {
                format!("{id}: no slot completed in {secs:.0} s — listen at least one full slot (15 s FT8, 7.5 s FT4)")
            } else if dec > 0 {
                format!("{id}: {dec} decodes over {slots} slots{level}")
            } else if cand > 0 {
                format!("{id}: {cand} sync candidates last slot but nothing decoded — signals too weak or QRM; check gain / antenna{level}")
            } else {
                format!("{id}: {slots} slots, no FT8-shaped signal at all — dead band or wrong dial{level}")
            }
        }
        "Rtl433Demod" => {
            let pk = u(h, "ook_packages") + u(h, "fsk_packages");
            let dec = u(h, "decodes");
            if dec > 0 {
                format!("{id}: {dec} decodes from {pk} pulse packages{level}")
            } else if pk > 0 {
                format!("{id}: {pk} pulse packages but none matched a decoder — an unsupported protocol (try decoder_set=all) or a rate too narrow for it{level}")
            } else {
                format!("{id}: no pulses above the detector's threshold{level} — nothing keyed here, or too weak")
            }
        }
        "DsdHelper" => {
            if h.get("helper_alive") == Some(&Value::Bool(false)) {
                format!("{id}: dsd-fme isn't running — install it / set FERRITE_DSD_FME")
            } else {
                let syncs = u(h, "sync_lines");
                if syncs == 0 {
                    format!("{id}: no digital sync in {secs:.0} s — not a DMR / P25 / NXDN / D-STAR / YSF signal, off-centre, or too weak{level}")
                } else {
                    let proto = h["protocol"].as_str().unwrap_or("?");
                    let cc = h["cc"]
                        .as_u64()
                        .map(|c| format!(" CC {c}"))
                        .unwrap_or_default();
                    let frames = h.get("frames").map(Value::to_string).unwrap_or_default();
                    let sys = h
                        .get("system")
                        .map(|s| format!("; network {s}"))
                        .unwrap_or_default();
                    format!("{id}: {proto}{cc} sync ×{syncs}, frames {frames}{sys}")
                }
            }
        }
        "RdsDemod" => {
            let (groups, blocks) = (u(h, "groups"), u(h, "blocks_ok"));
            #[allow(clippy::cast_precision_loss)]
            let rate = groups as f64 / secs.max(1.0);
            if groups > 0 {
                let pi = h["pi"]
                    .as_u64()
                    .map(|p| format!(", PI {p:04X}"))
                    .unwrap_or_default();
                let ps = h["ps_raw"].as_str().unwrap_or_default().trim();
                format!(
                    "{id}: {groups} groups ({rate:.1}/s, ideal 11.4){pi}, PS so far \"{ps}\" — names emit only after a whole pass is seen twice (a scrolling PS can take minutes)"
                )
            } else if blocks > 0 {
                format!(
                    "{id}: {blocks} RDS blocks but no complete group — marginal SNR or multipath"
                )
            } else {
                format!("{id}: no RDS sync in {secs:.0} s — the station carries no RDS, or the signal is too weak / overloaded")
            }
        }
        "RttyDemod" | "Psk31Demod" | "OliviaDemod" | "ContestiaDemod" | "DominoexDemod"
        | "Mt63Demod" | "ThrobDemod" | "NavtexDemod" | "CwDemod" | "FldigiAuto" => {
            let chars = u(h, "decodes");
            let rx = h["rx_freq_hz"].as_f64().unwrap_or(0.0);
            if chars == 0 {
                format!("{id}: no characters in {secs:.0} s — nothing in the passband, or not this mode{level}")
            } else {
                // fldigi turns noise and off-tune signals into confident
                // random letters, and headless AFC can't search for the
                // carrier — so the count alone proves nothing.
                // rx 0 = "fldigi's default carrier" (FldigiAuto), not 0 Hz.
                let tone = if rx > 0.0 {
                    format!("the {rx:.0} Hz audio tone")
                } else {
                    "the decoder's carrier".to_string()
                };
                format!("{id}: {chars} characters{level} — read the text: noise and off-tune signals decode as random letters too. Headless AFC can't search, so the signal must sit on {tone} (`listen --carrier <RF centre>`)")
            }
        }
        "WefaxDemod" => {
            let state = h["state"].as_str().unwrap_or("?");
            let (charts, lines) = (u(h, "decodes"), u(h, "lines"));
            match state {
                "image" => format!("{id}: painting a chart — {lines} lines so far{level}"),
                "phasing" => format!("{id}: chart started, locking phase{level}"),
                "start-tone" => format!("{id}: start tone heard — a chart is beginning{level}"),
                _ if charts > 0 => format!("{id}: {charts} chart(s) finished{level}"),
                _ => format!("{id}: no fax start tone in {secs:.0} s — between charts (check the schedule), or not tuned to the assigned − 1.9 kHz dial{level}"),
            }
        }
        "EasDemod" => {
            let dec = u(h, "decodes");
            if dec > 0 {
                format!("{id}: {dec} SAME headers{level}")
            } else {
                format!("{id}: no SAME header in {secs:.0} s — normal: EAS only sends during an alert or a test (the weekly test is Wednesdays){level}")
            }
        }
        "AisDemod" => {
            let (dec, sent) = (u(h, "decodes"), u(h, "sentences"));
            if dec > 0 {
                format!("{id}: {dec} AIS messages ({sent} sentences)")
            } else if sent > 0 {
                format!("{id}: {sent} AIS fragments but no complete message")
            } else {
                format!("{id}: no AIS frame passed CRC in {secs:.0} s — no vessel in range, or too weak / off-frequency")
            }
        }
        "AdsbDemod" => {
            let dec = u(h, "decodes");
            if dec > 0 {
                format!(
                    "{id}: {dec} Mode S messages, {} aircraft{level}",
                    u(h, "aircraft")
                )
            } else {
                format!("{id}: no Mode S message in {secs:.0} s — too little gain (SDRplay: AGC or dial ≥ 59), the wrong antenna, or no traffic{level}")
            }
        }
        "PagerDemod" => {
            let dec = u(h, "decodes");
            if dec > 0 {
                format!(
                    "{id}: {dec} pages (POCSAG {}, FLEX {}){level}",
                    u(h, "pocsag"),
                    u(h, "flex")
                )
            } else {
                format!("{id}: no page decoded in {secs:.0} s — not a POCSAG / FLEX channel, off-centre, or too weak{level}")
            }
        }
        "PacketDemod" => {
            let dec = u(h, "decodes");
            if dec > 0 {
                format!("{id}: {dec} AX.25 frames ({} APRS){level}", u(h, "aprs"))
            } else {
                format!("{id}: no AX.25 frame in {secs:.0} s — a quiet channel (APRS beacons are minutes apart), or too weak{level}")
            }
        }
        "DtmfDecoder" => format!(
            "{id}: {} released DTMF digits in {secs:.1} s",
            u(h, "decodes")
        ),
        "DmrDecode" => {
            let (syncs, lc) = (u(h, "syncs"), u(h, "lc_ok"));
            // A bare 24-symbol sync correlation false-locks on noise; only
            // a burst whose LC / embedded LC passes FEC is really DMR.
            let verified = lc + u(h, "emb_ok");
            if syncs == 0 {
                format!("{id}: no DMR sync")
            } else if verified == 0 {
                format!("{id}: no verified DMR — {syncs} raw sync matches but no burst passed FEC: noise or an idle channel, not a control channel{level}")
            } else if lc == 0 {
                format!("{id}: verified DMR, {verified} embedded LC blocks passed FEC, {} voice frames, no call header",u(h,"voice_frames"))
            } else {
                format!("{id}: {syncs} DMR syncs, {lc} call headers")
            }
        }
        _ => format!("{id}: {h}"),
    };
    Some(line)
}

/// `POST /api/listen`.
pub async fn post_listen(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ListenReq>,
) -> Result<Json<Value>, AppError> {
    let by = caller(&headers);
    let positive = |f: f64| f.is_finite() && f > 0.0;
    if !positive(req.freq_hz) && !req.carrier_hz.is_some_and(positive) {
        return Err(AppError::bad_request(
            "LISTEN_REJECTED",
            "give freq_hz (the dial) or carrier_hz (the signal's centre) as a positive frequency",
        ));
    }
    // 1. The radio: leave a radio-owning mode only when asked to.
    if let Some(mode) = state.mode_active().await {
        if !req.force {
            return Err(AppError::conflict(
                "RADIO_BUSY",
                format!(
                    "{} owns the radio — pass force=true to leave it",
                    crate::app_state::mode_label(&mode)
                ),
            ));
        }
        if req.preset.is_none() {
            state
                .return_from_mode()
                .await
                .map_err(|e| AppError::radio_or_bad_request("LISTEN_FAILED", &e))?;
        }
    }
    // 2. The preset.
    let mut loaded = false;
    if let Some(p) = &req.preset {
        if state.loaded_slug().as_deref() != Some(p.as_str()) || state.mode_active().await.is_some()
        {
            state
                .load_preset_by_name(p)
                .await
                .map_err(|e| AppError::radio_or_bad_request("LISTEN_FAILED", &e))?;
            loaded = true;
        }
    }
    let doc = state.get_flowgraph().await;
    if let Some(mode) = ferrite_runtime::radio_mode(&doc) {
        return Err(AppError::bad_request(
            "LISTEN_REJECTED",
            format!(
                "that's {} — listen needs a receiver preset",
                crate::app_state::mode_label(mode)
            ),
        ));
    }
    // The dial: given, or derived from the carrier under this preset.
    let carrier = match req.carrier_hz {
        Some(c) => Some(
            state
                .dial_for_carrier(c, None)
                .await
                .map_err(|e| AppError::bad_request("LISTEN_REJECTED", format!("{e:#}")))?,
        ),
        None => None,
    };
    let freq_hz = carrier.as_ref().map_or(req.freq_hz, |c| c.dial_hz);
    // 3. The front end: station row, then explicit overrides.
    let station = crate::station::load(&state.decoder_store());
    let row = if req.station.unwrap_or(true) {
        station.band_for(freq_hz).cloned()
    } else {
        None
    };
    let mut fe = row
        .as_ref()
        .map(crate::station::BandProfile::src_params)
        .unwrap_or_default();
    if let Some(a) = &req.antenna {
        fe.insert("antenna".into(), json!(a));
    }
    if let Some(g) = req.gain_db {
        fe.insert("gain_db".into(), json!(g));
        if req.agc.is_none() {
            fe.insert("agc".into(), json!(false));
        }
    }
    if let Some(agc) = req.agc {
        fe.insert("agc".into(), json!(agc));
    }
    let mut notes = Vec::new();
    if !fe.is_empty() {
        let (_, n) = state
            .apply_src_params(fe.clone())
            .await
            .map_err(|e| AppError::radio_or_bad_request("LISTEN_FAILED", &e))?;
        notes.extend(n);
    }
    // 4. Tune + run.
    state
        .tune(freq_hz, None, None, false)
        .await
        .map_err(|e| AppError::radio_or_bad_request("LISTEN_FAILED", &e))?;
    if state.status().await != PipelineStatus::Running {
        state
            .start()
            .await
            .map_err(|e| AppError::radio_or_bad_request("LISTEN_FAILED", &e))?;
    }
    let mut kinds = decode_kinds(&doc);
    // With transcription engaged, the transcript is this channel's
    // decode — for a voice preset the only one.
    if state.get_profile().await.transcribe && !kinds.iter().any(|k| k == "transcribe") {
        kinds.push("transcribe".into());
    }
    let preset = state.loaded_slug().unwrap_or_else(|| doc.name.clone());
    let mut out = json!({
        "freq_hz": freq_hz,
        "carrier": carrier,
        "preset": preset,
        "loaded": loaded,
        "front_end": {
            "applied": Value::Object(fe),
            "band": row.and_then(|r| r.label),
        },
        "decode_kinds": kinds,
        "notes": notes,
    });
    let secs = req.secs.unwrap_or(0.0).clamp(0.0, MAX_SECS);
    if secs <= 0.0 {
        out["readback"] = json!(state.source_readback().await);
        return Ok(Json(out));
    }
    // 5. Listen.
    let store = state.decoder_store();
    let start_seq = store.snapshot().seq;
    let before = health_now(&state);
    // Optional capture of the window: the channel tee, as `capture iq`.
    let capture = match &req.capture_out {
        Some(out) => {
            let block = state
                .iq_tee_block(None)
                .await
                .map_err(|e| AppError::bad_request("LISTEN_FAILED", format!("capture: {e:?}")))?;
            if let Some(parent) = std::path::Path::new(out).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let source = state.get_source().await;
            let started = crate::capture::now_ms();
            state
                .apply_block_params(
                    &block,
                    json!({ "record_path": out, "record_max_seconds": secs + 2.0 }),
                )
                .await
                .map_err(|e| AppError::bad_request("LISTEN_FAILED", format!("capture: {e:#}")))?;
            Some((block, out.clone(), started, source))
        }
        None => None,
    };
    let t_listen = std::time::Instant::now();
    let window = Duration::from_secs_f64(secs);
    loop {
        let left = window.saturating_sub(t_listen.elapsed());
        if left.is_zero() {
            break;
        }
        tokio::time::sleep(left.min(Duration::from_secs(1))).await;
        if req
            .until
            .is_some_and(|n| count_new(&store, &kinds, start_seq) >= n)
        {
            break;
        }
    }
    let secs = t_listen.elapsed().as_secs_f64();
    if let Some((block, path, started, source)) = &capture {
        let _ = state
            .apply_block_params(
                block,
                json!({ "record_path": "", "record_max_seconds": 0.0 }),
            )
            .await;
        let sidecar =
            crate::capture::stamp_sidecar(std::path::Path::new(path), *started, source).await;
        out["capture"] = json!({ "path": path, "block": block, "sidecar": sidecar });
    }
    // One diag tick so the counters cover the whole window.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let after = health_now(&state);
    let mut records = Vec::new();
    for k in &kinds {
        let Some(ks) = store.snapshot_kind(k) else {
            continue;
        };
        // A keyed kind (aprs / adsb / ais) holds each record twice: in the
        // `recent` frame log and, as the latest per key, in `current` —
        // same seq. Count each seq once (`current` alone covers the
        // replace / merge kinds, which keep no log).
        let mut seen = std::collections::HashSet::new();
        for r in ks.recent.iter().chain(ks.current.values()) {
            if r.seq > start_seq && seen.insert(r.seq) {
                records.push((
                    r.seq,
                    json!({ "kind": k, "seq": r.seq, "at_ms": r.at_ms, "data": r.data }),
                ));
            }
        }
    }
    records.sort_by_key(|(s, _)| *s);
    let total = records.len();
    let (by_kind, mut decodes) = listen_records(records, start_seq, req.redact);
    let health: Map<String, Value> = after
        .iter()
        .map(|(id, h)| (id.clone(), health_delta(before.get(id), h)))
        .collect();
    let mut lines: Vec<String> = Vec::new();
    let source_type = state.get_source().await.type_name;
    if source_type != "SoapySource" {
        lines.push(format!(
            "NO RADIO: the source is {source_type} (synthetic) — nothing below is RF. `device select <args>` first."
        ));
    }
    if total > 0 {
        lines.push(format!(
            "{total} decoder event(s) in {secs:.0} s: {}",
            by_kind
                .iter()
                .map(|(k, n)| format!("{k} {n}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    } else if kinds.is_empty() {
        lines.push(format!(
            "this preset publishes no decodes (listen-only); nothing to count in {secs:.0} s"
        ));
    } else {
        lines.push(format!(
            "nothing decoded in {secs:.0} s ({})",
            kinds.join(", ")
        ));
    }
    lines.extend(
        health
            .iter()
            .filter_map(|(id, h)| decoder_verdict(id, h, secs)),
    );
    if health.is_empty() && total == 0 && !kinds.is_empty() {
        lines.push(
            "(this preset's decoder reports no health — check level with `spectrum` / `inspect`)"
                .into(),
        );
    }
    decodes["by_kind"] = json!(by_kind);
    if total > MAX_RECORDS {
        lines.push(format!("Showing the newest {MAX_RECORDS} events. For each kind use decodes(kind=…, since_seq={start_seq}, through_seq={}, limit=0) while retained.",decodes["through_seq"]));
    }
    let verdict = lines.join("\n");
    out["secs"] = json!(secs);
    out["decodes"] = decodes;
    out["health"] = Value::Object(health);
    out["verdict"] = json!(verdict);
    out["readback"] = json!(state.source_readback().await);
    // Visible in the AI panel, whoever asked.
    store.apply(
        "analysis",
        json!({
            "id": format!("listen-{}", crate::capture::now_ms()),
            "tool": "listen",
            "by": by,
            "params": { "freq_hz": freq_hz, "carrier_hz": req.carrier_hz, "preset": out["preset"], "secs": secs },
            "result": { "decodes": out["decodes"]["count"], "by_kind": out["decodes"]["by_kind"] },
            "text": verdict,
        }),
    );
    Ok(Json(out))
}

/// Count retained events before trimming the display. Sequence bounds let
/// clients recover the same window even if new events arrive after the reply.
fn listen_records(
    records: Vec<(u64, Value)>,
    since: u64,
    redact: bool,
) -> (BTreeMap<String, usize>, Value) {
    let count = records.len();
    let through = records.last().map_or(since, |r| r.0);
    let mut by_kind = BTreeMap::new();
    for (_, record) in &records {
        if let Some(kind) = record["kind"].as_str() {
            *by_kind.entry(kind.to_owned()).or_insert(0usize) += 1;
        }
    }
    let mut recent: Vec<_> = records
        .into_iter()
        .skip(count.saturating_sub(MAX_RECORDS))
        .map(|(_, v)| v)
        .collect();
    crate::decoder_store::redact_records(&mut recent, redact);
    (
        by_kind,
        json!({
            "count": count, "unit": "events", "returned": recent.len(),
            "truncated": recent.len() < count, "since_seq": since,
            "through_seq": through, "recent": recent,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_window_labels_truncation_and_bounds() {
        let rows = (101..=146)
            .map(|seq| (seq, json!({"kind":"fldigi","seq":seq})))
            .collect();
        let (counts, d) = listen_records(rows, 100, false);
        assert_eq!(d["unit"], "events");
        assert_eq!(counts["fldigi"], 46);
        assert_eq!(d["returned"], 20);
        assert_eq!(d["truncated"], true);
        assert_eq!(d["recent"][0]["seq"], 127);
        assert_eq!(d["through_seq"], 146);
        let (_, empty) = listen_records(vec![], 100, false);
        assert_eq!(empty["through_seq"], 100);
        assert_eq!(empty["truncated"], false);
    }

    #[test]
    fn health_delta_treats_a_lower_counter_as_a_reset() {
        // Baseline from the previous decoder (FT4, 9 slots); the rebuilt
        // FT8 block has counted 3 slots / 19 decodes since.
        let before = json!({"slots_cum": 9, "decodes_cum": 40});
        let after = json!({"type": "Ft8Demod", "slots_cum": 3, "decodes_cum": 19});
        let d = health_delta(Some(&before), &after);
        assert_eq!(d["slots"], 3);
        assert_eq!(d["decodes"], 19);
    }

    #[test]
    fn health_delta_diffs_counters_and_keeps_latest_values() {
        let before = json!({"slots_cum": 4, "decodes_cum": 10, "frames_cum": {"IDLE": 5}});
        let after = json!({
            "type": "Ft8Demod", "slots_cum": 6, "decodes_cum": 10,
            "last_slot_candidates": 7, "input_dbfs": -40.0,
            "frames_cum": {"IDLE": 9, "CSBK": 2}
        });
        let d = health_delta(Some(&before), &after);
        assert_eq!(d["slots"], 2);
        assert_eq!(d["decodes"], 0);
        assert_eq!(d["last_slot_candidates"], 7);
        assert_eq!(d["frames"], json!({"IDLE": 4, "CSBK": 2}));
    }

    #[test]
    fn verdicts_tell_silence_from_unsynced_from_undecoded() {
        let h = json!({"type": "Ft8Demod", "slots": 2, "decodes": 0, "last_slot_candidates": 5, "samples": 9});
        assert!(decoder_verdict("ft8", &h, 30.0)
            .unwrap()
            .contains("candidates"));
        let h = json!({"type": "Rtl433Demod", "ook_packages": 3, "fsk_packages": 0, "decodes": 0, "samples": 9});
        assert!(decoder_verdict("rtl433", &h, 60.0)
            .unwrap()
            .contains("none matched"));
        let h = json!({"type": "DsdHelper", "helper_alive": true, "sync_lines": 0, "samples": 9});
        assert!(decoder_verdict("dsd", &h, 20.0)
            .unwrap()
            .contains("no digital sync"));
        let h = json!({"type": "DsdHelper", "helper_alive": true, "sync_lines": 40,
                       "protocol": "DMR", "cc": 3, "frames": {"CSBK": 20},
                       "system": {"system": "Connect Plus", "site_id": 28}, "samples": 9});
        let v = decoder_verdict("dsd", &h, 20.0).unwrap();
        assert!(v.contains("DMR CC 3") && v.contains("Connect Plus"), "{v}");
        let h = json!({"type": "Ft8Demod", "samples": 0});
        assert!(decoder_verdict("ft8", &h, 30.0)
            .unwrap()
            .contains("no samples"));
    }

    #[test]
    fn dmr_embedded_lc_counts_without_a_full_header() {
        let h = json!({"type":"DmrDecode","syncs":559,"emb_ok":4,"lc_ok":0,"voice_frames":84,"samples":1000});
        let v = decoder_verdict("dmr", &h, 16.0).unwrap();
        assert!(v.contains("4 embedded LC") && v.contains("84 voice frames"));
    }

    #[test]
    fn dmr_noise_syncs_are_not_called_a_control_channel() {
        let noise = json!({"type": "DmrDecode", "syncs": 1318, "lc_ok": 0, "emb_ok": 0});
        let v = decoder_verdict("dmr", &noise, 60.0).unwrap();
        assert!(v.contains("no verified DMR"), "{v}");
        let cc = json!({"type": "DmrDecode", "syncs": 900, "lc_ok": 0, "emb_ok": 40});
        let v = decoder_verdict("dmr", &cc, 60.0).unwrap();
        assert!(v.contains("no call header"), "{v}");
    }

    #[test]
    fn rds_verdict_tells_unconfirmed_names_from_no_rds() {
        let h = json!({"type": "RdsDemod", "groups": 339, "blocks_ok": 1400, "pi": 10539, "ps_raw": "Verdad  "});
        let v = decoder_verdict("rds", &h, 30.0).unwrap();
        assert!(
            v.contains("339 groups") && v.contains("PI 292B") && v.contains("\"Verdad\""),
            "{v}"
        );
        let h = json!({"type": "RdsDemod", "groups": 0, "blocks_ok": 0});
        assert!(decoder_verdict("rds", &h, 30.0)
            .unwrap()
            .contains("no RDS sync"));
    }

    #[test]
    fn verdicts_for_the_multimon_and_vendored_decoders() {
        let h = json!({"type": "EasDemod", "decodes": 0, "samples": 9, "input_dbfs": -20.0});
        let v = decoder_verdict("eas", &h, 40.0).unwrap();
        assert!(v.contains("normal") && v.contains("-20.0 dBFS"), "{v}");
        let h = json!({"type": "AisDemod", "decodes": 0, "sentences": 0, "samples": 9});
        assert!(decoder_verdict("ais", &h, 60.0)
            .unwrap()
            .contains("no AIS frame"));
        let h = json!({"type": "AisDemod", "decodes": 3, "sentences": 4, "samples": 9});
        assert!(decoder_verdict("ais", &h, 60.0)
            .unwrap()
            .contains("3 AIS messages"));
        let h = json!({"type": "AdsbDemod", "decodes": 0, "aircraft": 0, "samples": 9});
        assert!(decoder_verdict("adsb", &h, 30.0)
            .unwrap()
            .contains("too little gain"));
        let h = json!({"type": "AdsbDemod", "decodes": 120, "aircraft": 4, "samples": 9});
        assert!(decoder_verdict("adsb", &h, 30.0)
            .unwrap()
            .contains("4 aircraft"));
        let h = json!({"type": "PagerDemod", "decodes": 5, "pocsag": 1, "flex": 4, "samples": 9});
        assert!(decoder_verdict("pager", &h, 30.0)
            .unwrap()
            .contains("FLEX 4"));
        let h = json!({"type": "PacketDemod", "decodes": 0, "aprs": 0, "samples": 9});
        assert!(decoder_verdict("aprs", &h, 30.0)
            .unwrap()
            .contains("no AX.25"));
    }

    #[test]
    fn decode_kinds_skip_meters_and_views() {
        let doc: ferrite_runtime::FlowgraphDoc = serde_json::from_value(json!({
            "name": "t", "environments": ["node"], "blocks": {},
            "wires": [["a.events", "ui:ft8"], ["b.out", "ui:fft"], ["c.events", "ui:rssi"],
                      ["d.events", "ui:ft8"]]
        }))
        .unwrap();
        assert_eq!(decode_kinds(&doc), ["ft8"]);
    }
}
