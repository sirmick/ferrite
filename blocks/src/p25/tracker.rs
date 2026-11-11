//! `TrunkTracker` — folds a control channel's TSBKs into what a trunk
//! follower acts on: the channel plan, the system / site identity, and
//! calls (a start when a talkgroup is first granted a channel, an end once
//! the control channel stops refreshing it). Pure and clocked by the
//! caller (seconds), so it is deterministic over a recording.
//!
//! Events are `ui:trunk` records:
//! `{"t":"trunk","event":"system"|"iden"|"site"|"call"|"end", …}`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::tsbk::{Channel, Iden, ServiceOptions, Tsbk};

/// A call with no grant / update for this long has ended.
pub const CALL_HANG_S: f64 = 2.0;

/// One `ui:trunk` record. Fields are omitted when unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TrunkEvent {
    pub t: &'static str,
    pub event: &'static str,
    pub proto: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wacn: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sysid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nac: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rfss: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<u8>,
    /// Talkgroup (group calls) or target unit (private calls).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tg: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub freq_hz: Option<f64>,
    /// TDMA timeslot, 0-based (Phase II carriers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enc: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emergency: Option<bool>,
    /// `group`, `private` or `patch` (calls only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    /// Channel-plan entry (`iden` events).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iden: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spacing_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots: Option<u8>,
    /// `this` (the site we hear), `adjacent` or `secondary` (site events).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    pub text: String,
}

#[derive(Debug, Clone)]
struct Call {
    kind: &'static str,
    src: Option<u32>,
    opts: Option<ServiceOptions>,
    start_s: f64,
    last_s: f64,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct TrackerStats {
    pub calls: u64,
    pub grants: u64,
    pub updates: u64,
}

#[derive(Default)]
pub struct TrunkTracker {
    idens: BTreeMap<u8, Iden>,
    nac: Option<u16>,
    wacn: Option<u32>,
    sysid: Option<u16>,
    this_site: Option<(u8, u8, Channel)>,
    /// When the system identity was last announced (`now_s`). Re-sent
    /// every [`SYSTEM_REFRESH_S`] even unchanged: the store's trunk log is
    /// capped, and call chatter would otherwise push the only `system`
    /// record out — leaving a newly opened view without the system.
    system_at: Option<f64>,
    /// Every (role, rfss, site, control channel) announced so far — a site
    /// broadcasts several secondaries, rotating which two it names.
    sites: BTreeSet<(&'static str, u8, u8, Channel)>,
    /// Active calls by (talkgroup / target, channel).
    calls: BTreeMap<(u32, Channel), Call>,
    events: Vec<TrunkEvent>,
    pub stats: TrackerStats,
}

/// Re-announce an unchanged system identity this often (s).
const SYSTEM_REFRESH_S: f64 = 60.0;

fn mhz(hz: f64) -> String {
    format!("{:.5} MHz", hz / 1e6)
}

impl TrunkTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn drain_events(&mut self) -> Vec<TrunkEvent> {
        std::mem::take(&mut self.events)
    }

    /// The channel plan learnt so far.
    #[must_use]
    pub fn idens(&self) -> Vec<Iden> {
        self.idens.values().copied().collect()
    }

    /// Calls in progress.
    #[must_use]
    pub fn active_calls(&self) -> usize {
        self.calls.len()
    }

    /// dsd-fme's `-X` Phase II parameters (WACN, SYSID, NAC as one hex
    /// string, `BEE005E45E2`) once the control channel has named them —
    /// a single-frequency Phase II decoder can't descramble without them.
    #[must_use]
    pub fn p2_params(&self) -> Option<String> {
        Some(format!(
            "{:05X}{:03X}{:03X}",
            self.wacn?, self.sysid?, self.nac?
        ))
    }

    /// Frequency and slot of `ch`, once its iden is known.
    #[must_use]
    pub fn resolve(&self, ch: Channel) -> Option<(f64, u8)> {
        self.idens.get(&ch.iden()).map(|i| i.resolve(ch.number()))
    }

    fn base(&self, event: &'static str) -> TrunkEvent {
        TrunkEvent {
            t: "trunk",
            event,
            proto: "P25",
            ..TrunkEvent::default()
        }
    }

    /// Fold one CRC-valid TSBK heard at `now_s` on a frame with `nac`.
    pub fn push(&mut self, now_s: f64, nac: u16, msg: &Tsbk) {
        if self.nac != Some(nac) {
            self.nac = Some(nac);
        }
        match *msg {
            Tsbk::Iden(iden) => {
                if self.idens.get(&iden.iden) != Some(&iden) {
                    self.idens.insert(iden.iden, iden);
                    let mut e = self.base("iden");
                    e.iden = Some(iden.iden);
                    e.base_hz = Some(iden.base_hz);
                    e.spacing_hz = Some(iden.spacing_hz);
                    e.slots = Some(iden.slots);
                    e.text = format!(
                        "iden {}: base {} spacing {:.2} kHz, {}",
                        iden.iden,
                        mhz(iden.base_hz),
                        iden.spacing_hz / 1e3,
                        if iden.slots > 1 {
                            format!("TDMA {} slots", iden.slots)
                        } else {
                            "FDMA".to_string()
                        }
                    );
                    self.events.push(e);
                }
            }
            Tsbk::NetStatus { wacn, sysid, .. } => {
                if self.wacn != Some(wacn) || self.sysid != Some(sysid) || self.system_due(now_s) {
                    self.wacn = Some(wacn);
                    self.sysid = Some(sysid);
                    self.emit_system(now_s);
                }
            }
            Tsbk::RfssStatus {
                sysid,
                rfss,
                site,
                channel,
            } => {
                let changed = self.this_site != Some((rfss, site, channel));
                if changed || self.sysid != Some(sysid) || self.system_due(now_s) {
                    self.sysid = Some(sysid);
                    self.this_site = Some((rfss, site, channel));
                    self.emit_system(now_s);
                }
            }
            Tsbk::AdjacentSite {
                rfss,
                site,
                channel,
                ..
            } => self.site("adjacent", rfss, site, channel),
            Tsbk::SecondaryCc {
                rfss,
                site,
                ref channels,
            } => {
                for &c in channels {
                    self.site("secondary", rfss, site, c);
                }
            }
            Tsbk::GroupGrant {
                opts,
                channel,
                group,
                source,
            } => {
                self.stats.grants += 1;
                self.call(
                    now_s,
                    "group",
                    u32::from(group),
                    channel,
                    Some(source),
                    Some(opts),
                );
            }
            Tsbk::PatchGrant {
                opts,
                channel,
                group,
                source,
            } => {
                self.stats.grants += 1;
                self.call(
                    now_s,
                    "patch",
                    u32::from(group),
                    channel,
                    Some(source),
                    Some(opts),
                );
            }
            Tsbk::UnitGrant {
                channel,
                target,
                source,
            } => {
                self.stats.grants += 1;
                self.call(now_s, "private", target, channel, Some(source), None);
            }
            Tsbk::GroupUpdate { ref calls, opts } => {
                self.stats.updates += 1;
                for &(ch, tg) in calls {
                    // A zero group or an all-ones channel is padding.
                    if tg != 0 && ch.0 != 0xFFFF && ch.0 != 0 {
                        self.call(now_s, "group", u32::from(tg), ch, None, opts);
                    }
                }
            }
            Tsbk::Other { .. } => {}
        }
        self.expire(now_s);
    }

    fn system_due(&self, now_s: f64) -> bool {
        self.system_at
            .is_some_and(|t| now_s - t >= SYSTEM_REFRESH_S)
    }

    fn emit_system(&mut self, now_s: f64) {
        self.system_at = Some(now_s);
        let mut e = self.base("system");
        e.wacn = self.wacn.map(|w| format!("{w:05X}"));
        e.sysid = self.sysid.map(|s| format!("{s:03X}"));
        e.nac = self.nac.map(|n| format!("{n:03X}"));
        if let Some((rfss, site, ch)) = self.this_site {
            e.rfss = Some(rfss);
            e.site = Some(site);
            e.ch = Some(ch.to_string());
            e.freq_hz = self.resolve(ch).map(|(f, _)| f);
        }
        e.text = format!(
            "P25 WACN {} SYSID {} NAC {} RFSS {} site {}",
            e.wacn.as_deref().unwrap_or("?"),
            e.sysid.as_deref().unwrap_or("?"),
            e.nac.as_deref().unwrap_or("?"),
            e.rfss.map_or("?".into(), |v| v.to_string()),
            e.site.map_or("?".into(), |v| v.to_string()),
        );
        self.events.push(e);
    }

    fn site(&mut self, role: &'static str, rfss: u8, site: u8, ch: Channel) {
        if !self.sites.insert((role, rfss, site, ch)) {
            return;
        }
        let mut e = self.base("site");
        e.role = Some(role);
        e.rfss = Some(rfss);
        e.site = Some(site);
        e.ch = Some(ch.to_string());
        e.freq_hz = self.resolve(ch).map(|(f, _)| f);
        e.text = format!(
            "{role} site {rfss}-{site} CC {}",
            e.freq_hz.map_or_else(|| format!("ch {ch}"), mhz)
        );
        self.events.push(e);
    }

    fn call(
        &mut self,
        now_s: f64,
        kind: &'static str,
        tg: u32,
        ch: Channel,
        src: Option<u32>,
        opts: Option<ServiceOptions>,
    ) {
        if let Some(c) = self.calls.get_mut(&(tg, ch)) {
            c.last_s = now_s;
            c.src = src.or(c.src);
            c.opts = opts.or(c.opts);
            return;
        }
        self.stats.calls += 1;
        self.calls.insert(
            (tg, ch),
            Call {
                kind,
                src,
                opts,
                start_s: now_s,
                last_s: now_s,
            },
        );
        let mut e = self.call_event("call", tg, ch);
        e.text = format!(
            "{kind} call {} {tg} on {}{}{}",
            if kind == "private" { "unit" } else { "TG" },
            e.freq_hz.map_or_else(|| format!("ch {ch}"), mhz),
            e.slot.map_or(String::new(), |s| format!(" slot {}", s + 1)),
            match opts {
                Some(o) if o.encrypted => " (encrypted)",
                _ => "",
            }
        );
        self.events.push(e);
    }

    fn call_event(&self, event: &'static str, tg: u32, ch: Channel) -> TrunkEvent {
        let c = &self.calls[&(tg, ch)];
        let mut e = self.base(event);
        e.kind = Some(c.kind);
        e.tg = Some(tg);
        e.src = c.src;
        e.ch = Some(ch.to_string());
        if let Some((f, slot)) = self.resolve(ch) {
            e.freq_hz = Some(f);
            let slotted = self.idens.get(&ch.iden()).is_some_and(|i| i.slots > 1);
            e.slot = slotted.then_some(slot);
        }
        e.enc = c.opts.map(|o| o.encrypted);
        e.emergency = c.opts.map(|o| o.emergency).filter(|&b| b);
        e
    }

    /// End calls the control channel stopped refreshing.
    pub fn expire(&mut self, now_s: f64) {
        let done: Vec<(u32, Channel)> = self
            .calls
            .iter()
            .filter(|(_, c)| now_s - c.last_s > CALL_HANG_S)
            .map(|(k, _)| *k)
            .collect();
        for (tg, ch) in done {
            let mut e = self.call_event("end", tg, ch);
            let c = &self.calls[&(tg, ch)];
            let dur = ((c.last_s - c.start_s) * 10.0).round() / 10.0;
            e.duration_s = Some(dur);
            let who = if c.kind == "private" { "unit" } else { "TG" };
            e.text = format!("{who} {tg} call ended ({dur:.1} s)");
            self.events.push(e);
            self.calls.remove(&(tg, ch));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unchanged system is re-announced once a minute, so a capped
    /// event log always holds a recent `system` record.
    #[test]
    fn unchanged_system_is_reannounced_every_minute() {
        let mut t = TrunkTracker::new();
        let net = Tsbk::NetStatus {
            wacn: 0xBEE00,
            sysid: 0x5E4,
            channel: Channel(0x17A0),
        };
        let systems = |t: &mut TrunkTracker| {
            t.drain_events()
                .iter()
                .filter(|e| e.event == "system")
                .count()
        };
        t.push(0.0, 0x5E2, &net);
        assert_eq!(systems(&mut t), 1, "first sighting announces");
        t.push(10.0, 0x5E2, &net);
        assert_eq!(systems(&mut t), 0, "unchanged within a minute: quiet");
        t.push(61.0, 0x5E2, &net);
        assert_eq!(systems(&mut t), 1, "re-announced after a minute");
    }
}
