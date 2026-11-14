//! Server-side source policy: the "smart defaults" that make a bare tune
//! Do The Right Thing on the hardware, regardless of which client asked.
//!
//! Historically the two derived source settings — the anti-alias
//! **bandwidth** that should track the sample rate, and the SDRplay
//! **broadcast-notch** filters that should follow the tuned frequency —
//! were computed client-side: once in the browser (`bandwidthForRate` +
//! the `autoSettings` `$effect`) and once in ferrite-ctl (`tune_op`). A
//! headless MCP / AI driver with no browser got neither, so a span-driven
//! retune left an 8 MHz IF feeding a 2.4 MHz digitizer and the AM/FM notch
//! switched on while tuned into the broadcast band.
//!
//! These pure helpers are the single authority the daemon applies at the
//! `patch_source` choke point (see [`crate::app_state::AppState`]), so the
//! mouse, ferrite-ctl, and a fresh AI all get identical behaviour. They
//! make no device calls — bandwidth is derived from the already-probed
//! [`DeviceCapabilities`], notch bands from a tiny fixed table — so they
//! are trivially unit-testable.

use ferrite_runtime::SourceConfig;
use serde_json::Value;

use crate::device::DeviceCapabilities;

/// Fill the daemon-owned derived source settings into `next`, given the
/// already-resolved device `caps` and the `current` config (for override
/// detection). Pure — no device access, no async — so the policy decision
/// is exhaustively unit-testable; the async caps probe lives in the thin
/// `AppState::apply_source_policy` wrapper.
///
/// Rules:
/// - **Bandwidth**: when the sample rate is present and the caller didn't
///   explicitly change `bandwidth_hz` in this patch, set it to the largest
///   advertised filter ≤ rate — but only when the rate changed or the
///   existing BW is unset / `0` / wider-than-rate (so a center-only retune
///   isn't perturbed).
/// - **Notch** (SDRplay only): when the tuned span moves (centre or rate),
///   set `rfnotch_ctrl` / `dabnotch_ctrl` from it, unless the caller changed
///   that key in this patch. Other patches leave them — an override holds
///   until the next retune.
///
/// Writing an unchanged value is a no-op the caller's `shallow_source_delta`
/// suppresses, so center-only retunes stay a hot apply and the notch only
/// forces a rebuild at a broadcast-band edge.
pub fn apply(current: &SourceConfig, next: &mut SourceConfig, caps: &DeviceCapabilities) {
    let cur = current.params.as_object();
    let cur_f64 = |k: &str| cur.and_then(|o| o.get(k)).and_then(Value::as_f64);
    let cur_setting = |k: &str| {
        cur.and_then(|o| o.get("settings"))
            .and_then(Value::as_object)
            .and_then(|s| s.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
    };

    let Some(params) = next.params.as_object_mut() else {
        return;
    };

    // --- Sample rate: seed a device-open default, then clamp to the
    // per-driver usable ceiling. The default fills ONLY when the caller left
    // the rate implicit — a fresh `select_device` sends just `args`, so a
    // headless driver lands on the same rate the UI's `defaultsFor` picks
    // instead of the block default. (Every other path merges into the full
    // config first, so the rate is already present and the fill is a no-op.)
    // The clamp keeps a requested rate under the firmware-usable max
    // (SDRplay advertises 10.66 MS/s but `activateStream` fails above 10) for
    // every caller. Both run before the BW/notch derivation so those key off
    // the resolved rate.
    if !params.contains_key("sample_rate_hz") {
        if let Some(def) = ferrite_sdr_tables::default_sample_rate_for(&caps.driver_key) {
            params.insert("sample_rate_hz".into(), serde_json::json!(def));
        }
    }
    if let Some(rate) = params.get("sample_rate_hz").and_then(Value::as_f64) {
        if let Some(max) = ferrite_sdr_tables::max_sample_rate_for(&caps.driver_key) {
            if rate > max {
                params.insert("sample_rate_hz".into(), serde_json::json!(max));
            }
        }
    }

    // --- Anti-alias bandwidth: derive from the (possibly new) rate. ---
    if let Some(rate) = params.get("sample_rate_hz").and_then(Value::as_f64) {
        let new_bw = params.get("bandwidth_hz").and_then(Value::as_f64);
        let caller_set_bw = new_bw != cur_f64("bandwidth_hz"); // explicit this patch
        let rate_changed = cur_f64("sample_rate_hz") != Some(rate);
        // Stale-wide / unset: absent, the documented 0 "auto" sentinel, or
        // an IF wider than the digitizer (the 8 MHz-into-2.4 failure).
        let stale = new_bw.is_none_or(|b| b <= 0.0 || b > rate);
        if !caller_set_bw && (rate_changed || stale) {
            // Prefer the curated per-driver IF-filter ladder (the real
            // discrete filters the hardware has) over the device's advertised
            // ranges: HackRF advertises a *continuous* range, so a caps-only
            // pick would land on `rate` itself rather than the nearest real
            // filter. Fall back to caps for drivers with no ladder.
            let bw = ferrite_sdr_tables::recommended_bandwidth_for(&caps.driver_key, rate)
                .or_else(|| bandwidth_from_caps(caps, rate));
            if let Some(bw) = bw {
                if Some(bw) != new_bw {
                    params.insert("bandwidth_hz".into(), serde_json::json!(bw));
                }
            }
        }
    }

    // --- SDRplay broadcast notches: follow the tuned span. ---
    // Case-insensitive: the opened device reports driver_key "SDRplay",
    // while the Soapy args string uses lowercase `driver=sdrplay` — match
    // either so the notch policy actually fires headless.
    //
    // Only when the span moves (centre or rate). Any other source patch —
    // a snapshot arming `record_path`, a gain or antenna change — leaves
    // the notches alone, so an operator's override holds until the next
    // retune. (Re-deriving on every patch reverted it, and the revert's
    // settings change restarted the stream under the snapshot, which then
    // recorded nothing.)
    if ferrite_sdr_tables::policy_family(&caps.driver_key) == "sdrplay" {
        let center = params.get("center_freq_hz").and_then(Value::as_f64);
        let rate_now = params.get("sample_rate_hz").and_then(Value::as_f64);
        let span_moved =
            center != cur_f64("center_freq_hz") || rate_now != cur_f64("sample_rate_hz");
        if let Some(center) = center.filter(|_| span_moved) {
            let rate = rate_now.unwrap_or(0.0);
            let desired = ferrite_sdr_tables::sdrplay_notch_settings(center, rate);
            let settings = params
                .entry("settings")
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if let Some(smap) = settings.as_object_mut() {
                for (key, val) in desired {
                    let new_val = smap.get(key).and_then(Value::as_str).map(str::to_string);
                    // Respect a deliberate override: caller changed this key.
                    if new_val != cur_setting(key) {
                        continue;
                    }
                    smap.insert(key.to_string(), Value::String(val.to_string()));
                }
            }
        }
    }
}

/// Largest analog IF bandwidth the bound device advertises that does not
/// exceed `rate_hz` — the safe anti-alias choice (never wider than the
/// digitizer). Reads the device's own `bandwidth_ranges_hz` (channel 0),
/// so it's driver-agnostic: SDRplay advertises discrete filter rungs
/// (`min == max`), other drivers a continuous span. Returns `None` when
/// the device advertises no usable bandwidth ≤ rate (e.g. the smallest
/// filter is wider than the requested rate, or no ranges at all) — the
/// caller should then leave `bandwidth_hz` untouched rather than force a
/// value above Nyquist.
#[must_use]
pub fn bandwidth_from_caps(caps: &DeviceCapabilities, rate_hz: f64) -> Option<f64> {
    if !(rate_hz.is_finite() && rate_hz > 0.0) {
        return None;
    }
    let ch = caps.rx_channels.first()?;
    let mut best: Option<f64> = None;
    for r in &ch.bandwidth_ranges_hz {
        // Each range contributes its largest value ≤ rate: the range top
        // when it fits entirely, else `rate` itself when the range spans
        // it (continuous drivers). Discrete rungs have min == max so this
        // reduces to "the rung if it's ≤ rate".
        let candidate = if r.max <= rate_hz {
            Some(r.max)
        } else if r.min <= rate_hz {
            Some(rate_hz)
        } else {
            None
        };
        if let Some(c) = candidate {
            if best.is_none_or(|b| c > b) {
                best = Some(c);
            }
        }
    }
    best
}

// Per-driver policy tables (dodge ratio, DC-block default, SDRplay notch
// bands) + the Soapy driver-arg parser now live in `ferrite-sdr-tables` —
// the single source of truth shared by the daemon, ferrite-ctl, and the
// runtime's `inject_dc_block`. Callers reach them via `ferrite_sdr_tables::`.

/// The device-side writes a tune resolves to. `AppState::tune` turns each
/// present field into a `patch_source` (LO/rate) or `apply_block_params`
/// (channelizer shift) call. All `None` = nothing to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TunePlan {
    /// New source LO centre (Hz), or `None` to leave the LO where it is.
    /// Suppressed by a 0.5 Hz floor so readback jitter doesn't churn the
    /// graph — but always `Some` on the first tune (unknown centre).
    pub src_center_hz: Option<f64>,
    /// New source sample rate (Hz) when widening the span; `None` to keep
    /// the current rate.
    pub src_rate_hz: Option<f64>,
    /// Channelizer `freq_shift_hz` to apply; `None` when the graph has no
    /// channelizer (the LO alone carries the tune).
    pub chan_shift_hz: Option<f64>,
}

/// One channelizer of a graph: its VFO shift from the LO and its output
/// rate (the channel width), as declared in the doc.
#[derive(Debug, Clone, PartialEq)]
pub struct ChanMember {
    pub id: String,
    pub shift_hz: f64,
    pub rate_hz: f64,
}

/// Every `Channelizer` in a graph, tuned as one rigid group. Most presets
/// have one (`chan`); a few cover several channels off one source — `ais`
/// (AIS-1 / AIS-2, ±25 kHz) and `digital-hf-20m` (FT8 / FT4 / WSPR dials).
/// A tune moves the whole group so the members keep their spacing; moving
/// only the first one parked the others off their channels (AIS decoded
/// nothing, the 20 m bundle fed FT8 audio to the FT4 decoder).
///
/// The tuned frequency lands on the **anchor**: the member named `chan`
/// when there is one (the preset's primary channel — the one heard), else
/// the midpoint of the members' centres (AIS: between its two channels).
#[derive(Debug, Clone, PartialEq)]
pub struct ChanGroup {
    pub members: Vec<ChanMember>,
    /// Shift (Hz from the LO) of the anchor, in the same frame as the
    /// members' shifts.
    pub anchor_shift_hz: f64,
}

impl ChanGroup {
    /// The group in `doc`, or `None` when it has no channelizer. Members
    /// without an `output_rate_hz` are skipped (no width to plan with).
    #[must_use]
    pub fn from_doc(doc: &ferrite_runtime::FlowgraphDoc) -> Option<Self> {
        let members: Vec<ChanMember> = doc
            .blocks
            .iter()
            .filter(|(_, b)| b.type_name == "Channelizer")
            .filter_map(|(id, b)| {
                let p = b.params.as_ref();
                let rate = p
                    .and_then(|p| p.get("output_rate_hz"))
                    .and_then(Value::as_f64)?;
                let shift = p
                    .and_then(|p| p.get("freq_shift_hz"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                Some(ChanMember {
                    id: id.clone(),
                    shift_hz: shift,
                    rate_hz: rate,
                })
            })
            .collect();
        let anchor_shift_hz = if let Some(m) = members.iter().find(|m| m.id == "chan") {
            m.shift_hz
        } else {
            let lo = members
                .iter()
                .map(|m| m.shift_hz)
                .fold(f64::INFINITY, f64::min);
            let hi = members
                .iter()
                .map(|m| m.shift_hz)
                .fold(f64::NEG_INFINITY, f64::max);
            lo.midpoint(hi)
        };
        (!members.is_empty()).then_some(Self {
            members,
            anchor_shift_hz,
        })
    }

    /// Lowest and highest edge (Hz from the LO) of the members' channels.
    fn edges(&self) -> (f64, f64) {
        self.members
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), m| {
                (
                    lo.min(m.shift_hz - m.rate_hz / 2.0),
                    hi.max(m.shift_hz + m.rate_hz / 2.0),
                )
            })
    }

    /// Total width the group occupies — what the dodge planner must fit
    /// in the span. A single channel's width is its rate.
    #[must_use]
    pub fn width_hz(&self) -> f64 {
        let (lo, hi) = self.edges();
        hi - lo
    }

    /// Offset from the anchor to the centre of the occupied width. Zero
    /// for a single channel or a symmetric group.
    #[must_use]
    pub fn centre_from_anchor_hz(&self) -> f64 {
        let (lo, hi) = self.edges();
        lo.midpoint(hi) - self.anchor_shift_hz
    }

    /// Every member's shift once the anchor sits at `anchor_shift_hz`.
    #[must_use]
    pub fn shifts_for_anchor(&self, anchor_shift_hz: f64) -> Vec<(String, f64)> {
        self.members
            .iter()
            .map(|m| {
                (
                    m.id.clone(),
                    m.shift_hz - self.anchor_shift_hz + anchor_shift_hz,
                )
            })
            .collect()
    }

    /// The member a single-channel consumer (narrowband IQ tee) should use:
    /// `chan`, or the only channelizer. `None` when the choice is ambiguous.
    #[must_use]
    pub fn primary_id(&self) -> Option<&str> {
        match self.members.iter().find(|m| m.id == "chan") {
            Some(m) => Some(&m.id),
            None if self.members.len() == 1 => Some(&self.members[0].id),
            None => None,
        }
    }
}

/// The IQ span (Hz) of a source that *replays a recording* — whose
/// `center_freq_hz` is metadata, not an LO — or `None` for a real or
/// synthesized radio. Retagging a replay's centre moves nothing, so a
/// tune on one must shift the channelizer instead (or the channel stays
/// put and the signal drifts out of it: replayed MT63 reached its decoder
/// 60 dB down as filter leakage).
#[must_use]
pub fn replay_span_hz(source: &SourceConfig) -> Option<f64> {
    let p = &source.params;
    let f = |k: &str| p.get(k).and_then(Value::as_f64).filter(|r| *r > 0.0);
    match source.type_name.as_str() {
        // `output_rate_hz` defaults to 240 kS/s in the block.
        "ModulatedFileSource" => Some(f("output_rate_hz").unwrap_or(240_000.0)),
        "FileIqSource" => f("rate_hz_hint"),
        _ => None,
    }
}

/// Pure DC-spike dodge / keep-out / DC-guard math behind [`AppState::tune`].
///
/// Given the target `freq_hz`, the per-driver `offset_ratio` (0 = no
/// dodge), the current source LO centre (`cur_src_center`, `None` = never
/// written) and rate (`cur_rate`), and the first channelizer's output rate
/// (`chan_rate`, `None` = no channelizer), decide what to write.
///
/// - **In-span fast path** (`keep_lo`): if the target already falls inside
///   the digitised span (half the rate, less half the channel width), move
///   the *channelizer only* and leave the LO + graph untouched — no source
///   restart. Ignores `span_hz`.
/// - **Sticky**: LO already parked such that the target sits within the
///   channel keep-out (`0.4·chan_rate`) and at least the DC-guard off it
///   (`0.1·chan_rate` when dodging, else 0) — reuse the LO, just re-shift.
/// - **Snap** (first tune / unknown centre / on-DC): park the LO low of
///   target by `offset_ratio·chan_rate` and let the channelizer recover
///   the carrier off the DC spike.
///
/// `passband_hz` is the source's analog anti-alias filter width at the
/// rate the plan lands on (`None` = unknown → the digitised span is the
/// limit). Every room calculation uses the narrower of span and passband:
/// the dodge scales with the *channel* rate, so at low sample rates —
/// where SDRplay's filter is only 200–300 kHz — an unclamped 0.7 × 240 kHz
/// dodge parked wbfm's channel at or beyond the filter edge (2026-10-12).
///
/// [`AppState::tune`]: crate::app_state::AppState::tune
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn plan_tune(
    freq_hz: f64,
    span_hz: Option<f64>,
    offset_ratio: f64,
    keep_lo: bool,
    cur_src_center: Option<f64>,
    cur_rate: f64,
    chan_rate: Option<f64>,
    passband_hz: Option<f64>,
) -> TunePlan {
    // The width the channel may actually occupy: the analog passband when
    // it is narrower than the digitised span.
    let usable = |span: f64| match passband_hz {
        Some(bw) if bw.is_finite() && bw > 0.0 && bw < span => bw,
        _ => span,
    };

    // In-span fast path: retune the channelizer, leave the LO + rate alone.
    if keep_lo {
        if let (Some(cur), Some(cr)) = (cur_src_center, chan_rate) {
            let usable_half = usable(cur_rate) / 2.0 - cr / 2.0;
            if cur_rate > 0.0 && usable_half > 0.0 && (freq_hz - cur).abs() <= usable_half {
                return TunePlan {
                    src_center_hz: None,
                    src_rate_hz: None,
                    chan_shift_hz: Some(freq_hz - cur),
                };
            }
        }
    }

    // Normal LO-moving path: dodge/keep-out/DC-guard.
    let (new_src_center, new_freq_shift) = match chan_rate {
        Some(cr) => {
            let keepout = 0.4 * cr;
            // The dodge parks the LO `offset_ratio × channel` off-target
            // so the DC spike lands outside the channel — but the whole
            // channel must still fit inside the source span. A full-rate
            // preset (channel == span, e.g. ADS-B at 2 MS/s) has no room
            // at all: an unclamped 0.7 × 2 MHz dodge put 1090 MHz 1.4 MHz
            // off a 2 MS/s LO, i.e. outside Nyquist, and the decoder saw
            // nothing. Clamp to the room available; zero room = tune
            // on-centre and rely on `dc_offset_correction`. The room is
            // measured inside the analog passband, not just Nyquist —
            // the filter at 0.5 MS/s is 300 kHz, so a 240 kHz channel has
            // 30 kHz of dodge there, not 168 kHz.
            let span = span_hz.unwrap_or(0.0).max(cur_rate);
            let width = usable(span);
            let room = if width > 0.0 {
                (width / 2.0 - cr / 2.0).max(0.0)
            } else {
                f64::INFINITY
            };
            let dodge = (offset_ratio * cr).min(room);
            let dc_guard = if dodge > 0.0 { 0.1 * cr } else { 0.0 };
            match cur_src_center {
                Some(cur)
                    if {
                        let off = (freq_hz - cur).abs();
                        // Sticky only while the channel stays inside the
                        // passband around the parked LO.
                        off <= keepout && off >= dc_guard && off <= room
                    } =>
                {
                    (cur, freq_hz - cur)
                }
                _ => (freq_hz - dodge, dodge),
            }
        }
        None => (freq_hz, 0.0),
    };

    let center_changed = cur_src_center.is_none_or(|cur| (new_src_center - cur).abs() > 0.5);
    TunePlan {
        src_center_hz: center_changed.then_some(new_src_center),
        src_rate_hz: span_hz.filter(|s| *s > cur_rate),
        chan_shift_hz: chan_rate.map(|_| new_freq_shift),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{DeviceCapabilities, DeviceInfo, RangeSpec, RxChannelCapabilities};

    // Per-driver dodge / notch tables moved to `ferrite-sdr-tables` and are
    // tested there; `plan_tune` below takes the resolved ratio as a param.

    // ── ChanGroup ──────────────────────────────────────────────────────
    fn doc_with_chans(chans: &[(&str, f64, f64)]) -> ferrite_runtime::FlowgraphDoc {
        let blocks: serde_json::Map<String, Value> = chans
            .iter()
            .map(|(id, shift, rate)| {
                (
                    (*id).to_string(),
                    serde_json::json!({
                        "type": "Channelizer",
                        "params": {"freq_shift_hz": shift, "output_rate_hz": rate}
                    }),
                )
            })
            .collect();
        serde_json::from_value(serde_json::json!({"name": "t", "environments": ["node"], "blocks": blocks, "wires": []}))
            .unwrap()
    }

    #[test]
    fn chan_group_single_channel_is_the_old_behaviour() {
        let g = ChanGroup::from_doc(&doc_with_chans(&[("chan", 33_600.0, CR)])).unwrap();
        assert_eq!(g.anchor_shift_hz, 33_600.0);
        assert_eq!(g.width_hz(), CR);
        assert_eq!(g.centre_from_anchor_hz(), 0.0);
        assert_eq!(
            g.shifts_for_anchor(1_000.0),
            vec![("chan".to_string(), 1_000.0)]
        );
        assert_eq!(g.primary_id(), Some("chan"));
    }

    #[test]
    fn chan_group_without_chan_anchors_on_the_midpoint() {
        // ais: AIS-1 / AIS-2 at ±25 kHz around the dial.
        let g = ChanGroup::from_doc(&doc_with_chans(&[
            ("chan_a", -25_000.0, 25_000.0),
            ("chan_b", 25_000.0, 25_000.0),
        ]))
        .unwrap();
        assert_eq!(g.anchor_shift_hz, 0.0);
        assert_eq!(g.width_hz(), 75_000.0);
        // Dodged LO 52.5 kHz below the dial: both channels follow.
        let s = g.shifts_for_anchor(52_500.0);
        assert_eq!(
            s,
            vec![("chan_a".into(), 27_500.0), ("chan_b".into(), 77_500.0)]
        );
        assert_eq!(g.primary_id(), None);
    }

    #[test]
    fn chan_group_anchors_on_chan_and_keeps_spacing() {
        // digital-hf-20m: FT8 is `chan`, FT4 6 kHz up, WSPR 21.6 kHz up.
        let g = ChanGroup::from_doc(&doc_with_chans(&[
            ("chan", 0.0, 12_000.0),
            ("chan_ft4", 6_000.0, 12_000.0),
            ("chan_wspr", 21_600.0, 12_000.0),
        ]))
        .unwrap();
        assert_eq!(g.width_hz(), 33_600.0);
        assert_eq!(g.centre_from_anchor_hz(), 10_800.0);
        let s = g.shifts_for_anchor(-8_400.0);
        assert_eq!(s[0], ("chan".into(), -8_400.0));
        assert_eq!(s[1], ("chan_ft4".into(), -2_400.0));
        assert_eq!(s[2], ("chan_wspr".into(), 13_200.0));
    }

    #[test]
    fn chan_group_none_without_channelizer() {
        assert!(ChanGroup::from_doc(&doc_with_chans(&[])).is_none());
    }

    // ── plan_tune ──────────────────────────────────────────────────────
    // chan_rate = 48 kHz, dodge ratio 0.7 (hackrf/sdrplay) → dodge = 33.6k,
    // keepout = 19.2k, dc_guard = 4.8k.
    const CR: f64 = 48_000.0;

    #[test]
    fn snap_on_first_tune_parks_lo_low_of_target_by_the_dodge() {
        // Unknown centre (fresh device) → always snap + always write.
        let p = plan_tune(100.0e6, None, 0.7, false, None, 2.4e6, Some(CR), None);
        let dodge = 0.7 * CR;
        assert_eq!(p.src_center_hz, Some(100.0e6 - dodge));
        assert_eq!(p.chan_shift_hz, Some(dodge));
        assert_eq!(p.src_rate_hz, None);
    }

    #[test]
    fn sticky_reuses_lo_when_target_inside_keepout_and_off_dc() {
        // LO parked at 100M-33.6k (the snap point); a new target 10 kHz up
        // sits within keepout (19.2k) and past the DC guard (4.8k) → reuse.
        let lo = 100.0e6 - 0.7 * CR;
        let target = lo + 10_000.0;
        let p = plan_tune(target, None, 0.7, false, Some(lo), 2.4e6, Some(CR), None);
        assert_eq!(p.src_center_hz, None, "LO must not move");
        assert_eq!(p.chan_shift_hz, Some(target - lo));
    }

    #[test]
    fn on_dc_target_re_snaps_instead_of_parking_on_the_spike() {
        // Target within 2 kHz of the LO — below the 4.8k DC guard. Sticky
        // would park it on the DC spike; must re-snap off it instead.
        let lo = 100.0e6;
        let target = lo + 2_000.0;
        let p = plan_tune(target, None, 0.7, false, Some(lo), 2.4e6, Some(CR), None);
        let dodge = 0.7 * CR;
        assert_eq!(p.src_center_hz, Some(target - dodge), "must re-snap off DC");
        assert_eq!(p.chan_shift_hz, Some(dodge));
    }

    /// A full-rate preset (channel == source span — ADS-B's `chan` at
    /// 2 MS/s in and out) has no room to dodge: 0.7 × 2 MHz would park
    /// the LO 1.4 MHz off a 2 MS/s stream, outside Nyquist, and the
    /// decoder would see nothing (observed live 2026-10-10). The dodge
    /// must clamp to the room available — here zero — and tune
    /// on-centre.
    #[test]
    fn full_span_channel_clamps_dodge_to_zero() {
        let rate = 2.0e6;
        let p = plan_tune(1090.0e6, None, 0.7, false, None, rate, Some(rate), None);
        assert_eq!(p.src_center_hz, Some(1090.0e6), "no room → on-centre");
        assert_eq!(p.chan_shift_hz, Some(0.0));
    }

    /// Partial room: a 1.5 MHz channel in a 2 MS/s span leaves 250 kHz
    /// of dodge, not 1.05 MHz.
    #[test]
    fn dodge_clamps_to_half_the_spare_span() {
        let p = plan_tune(1090.0e6, None, 0.7, false, None, 2.0e6, Some(1.5e6), None);
        assert_eq!(p.src_center_hz, Some(1090.0e6 - 250_000.0));
        assert_eq!(p.chan_shift_hz, Some(250_000.0));
    }

    /// The 2026-10-12 characterization: the dodge scaled with the channel
    /// rate only, so at 0.5 MS/s (300 kHz filter) wbfm's 240 kHz channel
    /// was parked 168 kHz off the LO — centred 18 kHz past the filter
    /// edge. The room must be measured inside the analog passband.
    #[test]
    fn dodge_clamps_to_the_analog_passband_at_low_rates() {
        let wbfm = 240_000.0;
        // 0.5 MS/s, 300 kHz filter → (300k − 240k) / 2 = 30 kHz of room.
        let p = plan_tune(
            98.1e6,
            None,
            0.7,
            false,
            None,
            0.5e6,
            Some(wbfm),
            Some(300_000.0),
        );
        assert_eq!(p.src_center_hz, Some(98.1e6 - 30_000.0));
        assert_eq!(p.chan_shift_hz, Some(30_000.0));
        // 0.25 MS/s, 200 kHz filter: the channel is wider than the
        // filter — no room at all, tune on-centre.
        let p = plan_tune(
            98.1e6,
            None,
            0.7,
            false,
            None,
            0.25e6,
            Some(wbfm),
            Some(200_000.0),
        );
        assert_eq!(p.src_center_hz, Some(98.1e6));
        assert_eq!(p.chan_shift_hz, Some(0.0));
        // 2.4 MS/s with the 1.536 MHz filter: plenty of room, full dodge.
        let p = plan_tune(
            98.1e6,
            None,
            0.7,
            false,
            None,
            2.4e6,
            Some(wbfm),
            Some(1_536_000.0),
        );
        assert_eq!(p.chan_shift_hz, Some(0.7 * wbfm));
        // A passband wider than the span (stale / nonsense) never widens it.
        let p = plan_tune(
            1090.0e6,
            None,
            0.7,
            false,
            None,
            2.0e6,
            Some(2.0e6),
            Some(8.0e6),
        );
        assert_eq!(p.chan_shift_hz, Some(0.0));
    }

    #[test]
    fn sticky_lo_respects_the_passband() {
        // LO parked 30 kHz low at 0.5 MS/s (300 kHz filter, 240 kHz
        // channel). A target 15 kHz further up is inside the keepout but
        // would push the channel past the filter edge → re-snap, not sticky.
        let wbfm = 240_000.0;
        let lo = 98.1e6 - 30_000.0;
        let p = plan_tune(
            lo + 45_000.0,
            None,
            0.7,
            false,
            Some(lo),
            0.5e6,
            Some(wbfm),
            Some(300_000.0),
        );
        assert_eq!(
            p.src_center_hz,
            Some(lo + 45_000.0 - 30_000.0),
            "must re-snap"
        );
        // …while the same move with a wide filter stays sticky.
        let p = plan_tune(
            lo + 45_000.0,
            None,
            0.7,
            false,
            Some(lo),
            2.4e6,
            Some(wbfm),
            Some(1_536_000.0),
        );
        assert_eq!(p.src_center_hz, None, "LO stays put");
        assert_eq!(p.chan_shift_hz, Some(45_000.0));
    }

    #[test]
    fn in_span_fast_path_is_bounded_by_the_passband() {
        // keep_lo: 2.4 MS/s but a 1.536 MHz filter — a target 1 MHz up is
        // inside Nyquist yet outside the filter → fall through to a snap.
        let lo = 100.0e6;
        let p = plan_tune(
            lo + 1.0e6,
            None,
            0.7,
            true,
            Some(lo),
            2.4e6,
            Some(CR),
            Some(1_536_000.0),
        );
        assert_eq!(p.src_center_hz, Some(lo + 1.0e6 - 0.7 * CR), "LO must snap");
        // 500 kHz up fits inside the filter → channelizer only.
        let p = plan_tune(
            lo + 0.5e6,
            None,
            0.7,
            true,
            Some(lo),
            2.4e6,
            Some(CR),
            Some(1_536_000.0),
        );
        assert_eq!(p.src_center_hz, None);
        assert_eq!(p.chan_shift_hz, Some(0.5e6));
    }

    #[test]
    fn dc_tracking_driver_may_sit_on_centre() {
        // offset_ratio 0 → dodge 0, dc_guard 0. Target exactly on the LO is
        // allowed (off=0 ≥ guard=0, ≤ keepout) → sticky, zero shift.
        let lo = 100.0e6;
        let p = plan_tune(lo, None, 0.0, false, Some(lo), 2.4e6, Some(CR), None);
        assert_eq!(p.src_center_hz, None);
        assert_eq!(p.chan_shift_hz, Some(0.0));
    }

    #[test]
    fn in_span_fast_path_moves_channelizer_only() {
        // keep_lo + target inside the usable half-span (1.2M - 24k) → LO and
        // rate untouched, channelizer takes the whole shift.
        let lo = 100.0e6;
        let target = lo + 500_000.0;
        let p = plan_tune(
            target,
            Some(4.0e6),
            0.7,
            true,
            Some(lo),
            2.4e6,
            Some(CR),
            None,
        );
        assert_eq!(p.src_center_hz, None, "fast path leaves the LO put");
        assert_eq!(p.src_rate_hz, None, "fast path ignores span widening");
        assert_eq!(p.chan_shift_hz, Some(target - lo));
    }

    #[test]
    fn out_of_span_keep_lo_falls_through_to_normal_snap() {
        // keep_lo but target beyond the usable half-span → normal LO move.
        let lo = 100.0e6;
        let target = lo + 2_000_000.0; // > 1.2M - 24k
        let p = plan_tune(target, None, 0.7, true, Some(lo), 2.4e6, Some(CR), None);
        assert_eq!(p.src_center_hz, Some(target - 0.7 * CR), "LO must snap");
    }

    #[test]
    fn no_channelizer_writes_lo_directly() {
        let p = plan_tune(100.0e6, None, 0.7, false, None, 2.4e6, None, None);
        assert_eq!(
            p.src_center_hz,
            Some(100.0e6),
            "LO carries the tune, no dodge"
        );
        assert_eq!(p.chan_shift_hz, None);
    }

    #[test]
    fn span_widens_rate_only_when_larger() {
        // span > cur_rate → set rate.
        let p = plan_tune(
            100.0e6,
            Some(4.0e6),
            0.7,
            false,
            None,
            2.4e6,
            Some(CR),
            None,
        );
        assert_eq!(p.src_rate_hz, Some(4.0e6));
        // span ≤ cur_rate → leave rate.
        let p = plan_tune(
            100.0e6,
            Some(1.0e6),
            0.7,
            false,
            None,
            2.4e6,
            Some(CR),
            None,
        );
        assert_eq!(p.src_rate_hz, None);
    }

    #[test]
    fn sub_half_hz_lo_move_is_suppressed() {
        // A recomputed LO within 0.5 Hz of the current one must not churn
        // the graph — but only sticky can produce that (snap moves by dodge).
        let lo = 100.0e6;
        // Target on the LO with a DC-tracking driver → sticky, LO unchanged.
        let p = plan_tune(lo, None, 0.0, false, Some(lo), 2.4e6, Some(CR), None);
        assert_eq!(p.src_center_hz, None);
    }

    fn rung(hz: f64) -> RangeSpec {
        RangeSpec {
            min: hz,
            max: hz,
            step: None,
        }
    }

    fn caps_with_bw(driver: &str, bws: &[f64]) -> DeviceCapabilities {
        DeviceCapabilities {
            info: DeviceInfo {
                driver: driver.to_string(),
                label: String::new(),
                serial: None,
                args: Default::default(),
            },
            driver_key: driver.to_string(),
            hardware_key: String::new(),
            hardware_info: Default::default(),
            rx_channels: vec![RxChannelCapabilities {
                index: 0,
                antennas: vec![],
                sample_rate_ranges_hz: vec![],
                bandwidth_ranges_hz: bws.iter().copied().map(rung).collect(),
                frequency_ranges_hz: vec![],
                frequency_components: vec![],
                gains: vec![],
                overall_gain_range_db: None,
                has_agc: false,
                has_dc_offset_mode: false,
            }],
            settings: vec![],
        }
    }

    // SDRplay's discrete IF-filter ladder.
    const SDRPLAY_LADDER: &[f64] = &[
        200_000.0,
        300_000.0,
        600_000.0,
        1_536_000.0,
        5_000_000.0,
        6_000_000.0,
        7_000_000.0,
        8_000_000.0,
    ];

    #[test]
    fn bw_rounds_down_to_largest_rung_under_rate() {
        let caps = caps_with_bw("sdrplay", SDRPLAY_LADDER);
        // 2.4 MHz rate -> 1.536 MHz (the gap: nothing between 1.536 and 5).
        assert_eq!(bandwidth_from_caps(&caps, 2_400_000.0), Some(1_536_000.0));
        // 2.0 MHz -> still 1.536.
        assert_eq!(bandwidth_from_caps(&caps, 2_000_000.0), Some(1_536_000.0));
        // 6 MHz -> exact rung 6 MHz.
        assert_eq!(bandwidth_from_caps(&caps, 6_000_000.0), Some(6_000_000.0));
        // 250 kHz -> 200 kHz.
        assert_eq!(bandwidth_from_caps(&caps, 250_000.0), Some(200_000.0));
    }

    #[test]
    fn bw_none_when_smallest_filter_exceeds_rate() {
        let caps = caps_with_bw("sdrplay", SDRPLAY_LADDER);
        // 100 kHz rate, smallest filter is 200 kHz -> leave BW alone.
        assert_eq!(bandwidth_from_caps(&caps, 100_000.0), None);
        // No ranges advertised -> None.
        assert_eq!(
            bandwidth_from_caps(&caps_with_bw("x", &[]), 2_400_000.0),
            None
        );
    }

    #[test]
    fn bw_continuous_range_picks_rate_within_span() {
        // A driver with one continuous range [0, 20M].
        let mut caps = caps_with_bw("hackrf", &[]);
        caps.rx_channels[0].bandwidth_ranges_hz = vec![RangeSpec {
            min: 1_750_000.0,
            max: 28_000_000.0,
            step: None,
        }];
        // rate inside the range -> the rate itself (largest ≤ rate).
        assert_eq!(bandwidth_from_caps(&caps, 10_000_000.0), Some(10_000_000.0));
        // rate below the range min -> None (can't go narrower than 1.75M).
        assert_eq!(bandwidth_from_caps(&caps, 1_000_000.0), None);
    }

    // SDRplay notch-band tests moved to `ferrite-sdr-tables` with the
    // `sdrplay_notch_settings` implementation; the `apply()` integration
    // below still exercises the notch path end-to-end.

    // --- apply(): the full server decision logic, hardware-free ---

    fn sdrplay_caps() -> DeviceCapabilities {
        // Real casing the opened device reports — guards the case-insensitive
        // driver match (the Soapy args string is lowercase `driver=sdrplay`).
        caps_with_bw("SDRplay", SDRPLAY_LADDER)
    }

    fn src(params: serde_json::Value) -> SourceConfig {
        SourceConfig {
            type_name: "SoapySource".into(),
            params,
        }
    }

    fn bw(cfg: &SourceConfig) -> Option<f64> {
        cfg.params.get("bandwidth_hz").and_then(|v| v.as_f64())
    }
    fn notch(cfg: &SourceConfig, key: &str) -> Option<String> {
        cfg.params
            .get("settings")
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    #[test]
    fn apply_fills_bw_from_rate_when_absent() {
        let current = src(serde_json::json!({ "sample_rate_hz": 240_000.0 }));
        let mut next =
            src(serde_json::json!({ "sample_rate_hz": 2_400_000.0, "center_freq_hz": 1.0e6 }));
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(bw(&next), Some(1_536_000.0));
    }

    #[test]
    fn apply_rewrites_stale_wide_bw() {
        // Rate dropped to 2.4M but BW carried over at 8M (the failure mode).
        let current =
            src(serde_json::json!({ "sample_rate_hz": 8_000_000.0, "bandwidth_hz": 8_000_000.0 }));
        let mut next = src(
            serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 8_000_000.0, "center_freq_hz": 1.0e6 }),
        );
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(bw(&next), Some(1_536_000.0));
    }

    fn rate(cfg: &SourceConfig) -> Option<f64> {
        cfg.params.get("sample_rate_hz").and_then(|v| v.as_f64())
    }

    #[test]
    fn apply_clamps_rate_to_driver_ceiling() {
        // SDRplay advertises 10.66 MS/s but the firmware streams ≤ 10.
        let current = src(serde_json::json!({ "sample_rate_hz": 2_000_000.0 }));
        let mut next =
            src(serde_json::json!({ "sample_rate_hz": 10_660_000.0, "center_freq_hz": 100.0e6 }));
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(rate(&next), Some(10_000_000.0));
    }

    #[test]
    fn apply_fills_default_rate_on_bare_device_select() {
        // A headless `select_device` sends just `args` — no rate. The daemon
        // seeds the per-driver default so it matches the UI's `defaultsFor`.
        let current = src(serde_json::json!({}));
        let mut next = src(serde_json::json!({ "args": "driver=sdrplay" }));
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(rate(&next), Some(2_000_000.0));
    }

    #[test]
    fn apply_leaves_present_sub_ceiling_rate_untouched() {
        // A normal patch already carries the rate; the fill is a no-op and a
        // sub-ceiling rate isn't clamped.
        let current = src(serde_json::json!({ "sample_rate_hz": 2_000_000.0 }));
        let mut next =
            src(serde_json::json!({ "sample_rate_hz": 6_000_000.0, "center_freq_hz": 100.0e6 }));
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(rate(&next), Some(6_000_000.0));
    }

    #[test]
    fn apply_zero_bw_sentinel_is_derived() {
        let current =
            src(serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 0.0 }));
        let mut next = src(
            serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 0.0, "center_freq_hz": 1.0e6 }),
        );
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(bw(&next), Some(1_536_000.0));
    }

    #[test]
    fn apply_preserves_explicit_caller_bw() {
        // Caller explicitly pins a valid BW <= rate this patch -> untouched.
        let current =
            src(serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 1_536_000.0 }));
        let mut next = src(
            serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 600_000.0, "center_freq_hz": 1.0e6 }),
        );
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(bw(&next), Some(600_000.0), "explicit caller BW must win");
    }

    #[test]
    fn apply_leaves_bw_on_center_only_retune() {
        // Same rate + same (valid) BW, only center moved -> BW untouched
        // (so a hot center retune isn't turned into a rebuild).
        let current = src(
            serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 1_536_000.0, "center_freq_hz": 1.0e6 }),
        );
        let mut next = src(
            serde_json::json!({ "sample_rate_hz": 2_400_000.0, "bandwidth_hz": 1_536_000.0, "center_freq_hz": 1.1e6 }),
        );
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(bw(&next), Some(1_536_000.0));
    }

    #[test]
    fn apply_sets_notch_off_in_am() {
        let current =
            src(serde_json::json!({ "sample_rate_hz": 2_400_000.0, "center_freq_hz": 5.0e6 }));
        let mut next =
            src(serde_json::json!({ "sample_rate_hz": 2_400_000.0, "center_freq_hz": 1.0e6 }));
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(notch(&next, "rfnotch_ctrl"), Some("false".into()));
        assert_eq!(notch(&next, "dabnotch_ctrl"), Some("true".into()));
    }

    #[test]
    fn apply_respects_explicit_notch_override() {
        // Caller flips rfnotch on this patch while tuned in AM -> kept.
        let current = src(
            serde_json::json!({ "center_freq_hz": 1.0e6, "settings": { "rfnotch_ctrl": "false" } }),
        );
        let mut next = src(
            serde_json::json!({ "center_freq_hz": 1.0e6, "settings": { "rfnotch_ctrl": "true" } }),
        );
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(
            notch(&next, "rfnotch_ctrl"),
            Some("true".into()),
            "explicit notch override must win"
        );
    }

    #[test]
    fn apply_keeps_notch_override_until_retune() {
        // Operator turned the DAB notch off at 300 MHz (where policy wants
        // it on); a snapshot then arms `record_path` on the same span.
        let current = src(serde_json::json!({
            "sample_rate_hz": 2_000_000.0, "center_freq_hz": 300.0e6,
            "settings": { "rfnotch_ctrl": "true", "dabnotch_ctrl": "false" }
        }));
        let mut next = src(serde_json::json!({
            "sample_rate_hz": 2_000_000.0, "center_freq_hz": 300.0e6, "record_path": "/tmp/x",
            "settings": { "rfnotch_ctrl": "true", "dabnotch_ctrl": "false" }
        }));
        apply(&current, &mut next, &sdrplay_caps());
        assert_eq!(
            notch(&next, "dabnotch_ctrl"),
            Some("false".into()),
            "a non-tuning patch must not revert the override"
        );

        // A retune hands the notch back to the policy.
        let mut retuned = src(serde_json::json!({
            "sample_rate_hz": 2_000_000.0, "center_freq_hz": 310.0e6,
            "settings": { "rfnotch_ctrl": "true", "dabnotch_ctrl": "false" }
        }));
        apply(&current, &mut retuned, &sdrplay_caps());
        assert_eq!(notch(&retuned, "dabnotch_ctrl"), Some("true".into()));
    }

    #[test]
    fn replays_have_a_fixed_span_radios_do_not() {
        let mfs = SourceConfig {
            type_name: "ModulatedFileSource".into(),
            params: serde_json::json!({ "center_freq_hz": 7.0e6 }),
        };
        assert_eq!(replay_span_hz(&mfs), Some(240_000.0));
        let iq = SourceConfig {
            type_name: "FileIqSource".into(),
            params: serde_json::json!({ "rate_hz_hint": 2.0e6 }),
        };
        assert_eq!(replay_span_hz(&iq), Some(2.0e6));
        assert_eq!(
            replay_span_hz(&src(serde_json::json!({ "sample_rate_hz": 2.4e6 }))),
            None
        );
    }

    #[test]
    fn apply_skips_non_sdrplay_notch_but_still_does_bw() {
        // HackRF: continuous BW range, no notches touched.
        let mut caps = caps_with_bw("hackrf", &[]);
        caps.rx_channels[0].bandwidth_ranges_hz = vec![RangeSpec {
            min: 1_750_000.0,
            max: 28_000_000.0,
            step: None,
        }];
        let current = src(serde_json::json!({ "sample_rate_hz": 8_000_000.0 }));
        let mut next =
            src(serde_json::json!({ "sample_rate_hz": 10_000_000.0, "center_freq_hz": 1.0e6 }));
        apply(&current, &mut next, &caps);
        assert_eq!(bw(&next), Some(10_000_000.0));
        assert_eq!(
            notch(&next, "rfnotch_ctrl"),
            None,
            "non-sdrplay drivers get no notch keys"
        );
    }
}
