//! Trunked-system directory — talkgroup and site names for the `trunk`
//! records, from RadioReference "TRS" CSV exports (`trs_tg_<sid>.csv`,
//! `trs_sites_<sid>.csv`, as the RRDB system page downloads them; `<sid>`
//! is the RadioReference system id).
//!
//! The exports are the operator's (RadioReference premium data — not
//! redistributable), so they live outside the repo: `$FERRITE_TRS_DIR`,
//! else `<state-dir>/trs`, else `./trs` (gitignored). Every system found
//! there is loaded at boot. Columns are read by header name: a P25
//! system's sites file carries `RFSS` and `Site NAC`, other system types'
//! don't. An optional `systems.csv` (`sid,name,type,location`, the
//! RadioReference area listing) names each system and its type — which
//! then decides whether it is P25 — and lists systems not downloaded yet.
//!
//! The exports carry no WACN / SYSID, and talkgroup numbers collide
//! between systems (TG 1558 is SJPD on SVRCS, eBART on BART). So names
//! come from the system [`bind`] picked — the one whose sites file lists
//! the control channel being followed. Unbound, a talkgroup is named only
//! when exactly one loaded system knows it.
//!
//! [`enrich`] stamps a record in place: group calls gain `tg_name` (the
//! alpha tag), `tg_desc`, `tg_tag` (service: "Fire Dispatch"), `tg_group`
//! (agency: "San Jose Fire") and `tg_enc` (listed encrypted — `TE`; `Te`,
//! partly encrypted, isn't); site and system records gain `site_name`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Talkgroup {
    pub alpha: String,
    pub desc: String,
    pub tag: String,
    pub group: String,
    /// RadioReference mode: `T` / `TE` / `Te` (trunked digital clear /
    /// encrypted / partly encrypted), `D` / `DE` (conventional digital),
    /// `A` (analog).
    pub mode: String,
    pub enc: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    /// `None` for system types without RFSSs (non-P25).
    pub rfss: Option<u32>,
    pub site: u32,
    pub name: String,
    pub nac: String,
    pub county: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// Hz; `true` = a control channel.
    pub freqs: Vec<(f64, bool)>,
}

impl Site {
    pub fn control_channels(&self) -> impl Iterator<Item = f64> + '_ {
        self.freqs.iter().filter(|(_, cc)| *cc).map(|(f, _)| *f)
    }
}

#[derive(Debug, Default)]
pub struct System {
    /// The RadioReference system id (the file suffix).
    pub sid: String,
    /// From `systems.csv` (empty when unlisted).
    pub name: String,
    /// RadioReference system type (`Project 25 Phase II`, `DMR Tier 3
    /// Capacity Max`, `LTR Standard`, …), from `systems.csv`.
    pub kind: String,
    pub location: String,
    /// The type says Project 25 — or, unlisted, the sites file has P25's
    /// `RFSS` / `Site NAC` columns.
    pub p25: bool,
    pub talkgroups: BTreeMap<u32, Talkgroup>,
    pub sites: Vec<Site>,
}

impl System {
    pub fn site(&self, rfss: u32, site: u32) -> Option<&Site> {
        self.sites
            .iter()
            .find(|s| s.site == site && s.rfss.is_none_or(|r| r == rfss))
    }

    /// The site whose control channels include `cc_hz` (±1 kHz).
    pub fn site_by_cc(&self, cc_hz: f64) -> Option<&Site> {
        self.sites
            .iter()
            .find(|s| s.control_channels().any(|f| (f - cc_hz).abs() < 1_000.0))
    }
}

#[derive(Debug, Default)]
pub struct Directory {
    pub systems: Vec<System>,
    /// Listed in `systems.csv` but not downloaded: `(sid, name, type,
    /// location)`.
    pub missing: Vec<(String, String, String, String)>,
}

static DIR: OnceLock<Directory> = OnceLock::new();
/// The bound system's sid (see [`bind`]).
static BOUND: RwLock<Option<String>> = RwLock::new(None);

/// Where the exports are read from.
pub fn default_dir(state_dir: Option<&Path>) -> PathBuf {
    if let Some(d) = std::env::var_os("FERRITE_TRS_DIR") {
        return PathBuf::from(d);
    }
    state_dir.map_or_else(|| PathBuf::from("trs"), |d| d.join("trs"))
}

/// Load the directory once (later calls are no-ops).
pub fn init(dir: &Path) {
    let d = load_dir(dir);
    let tgs: usize = d.systems.iter().map(|s| s.talkgroups.len()).sum();
    if !d.systems.is_empty() {
        tracing::info!(dir = %dir.display(), systems = d.systems.len(), talkgroups = tgs, "trunked-system directory loaded");
    }
    let _ = DIR.set(d);
}

pub fn directory() -> Option<&'static Directory> {
    DIR.get()
}

fn bound() -> Option<String> {
    BOUND.read().ok().and_then(|b| b.clone())
}

/// Name the system being followed from its control channel; `None` (and
/// unbound) when no loaded sites file lists it. Returns `(sid, site)`.
pub fn bind(cc_hz: f64) -> Option<(String, String)> {
    let hit = directory().and_then(|d| d.by_cc(cc_hz));
    let sid = hit.as_ref().map(|(sys, _)| sys.sid.clone());
    if let Ok(mut b) = BOUND.write() {
        b.clone_from(&sid);
    }
    let (sys, site) = hit?;
    tracing::info!(sid = %sys.sid, site = %site.name, cc_hz, "trunked-system directory bound");
    Some((sys.sid.clone(), site.name.clone()))
}

/// The bound system's talkgroup `tg` (or the only system's that has it).
pub fn talkgroup(tg: u32) -> Option<&'static Talkgroup> {
    directory()?.talkgroup(bound().as_deref(), tg)
}

/// The talkgroup text the follower's priority rules match
/// (`{"2451": "SJFD Dispatch | Fire Dispatch | Fire Dispatch | San Jose
/// Fire"}`), for the system whose control channel is `cc_hz`; empty when
/// the directory doesn't know it.
pub fn talkgroup_texts(cc_hz: f64) -> Value {
    let Some((sys, _)) = directory().and_then(|d| d.by_cc(cc_hz)) else {
        return json!({});
    };
    let m: serde_json::Map<String, Value> = sys
        .talkgroups
        .iter()
        .map(|(tg, t)| {
            (
                tg.to_string(),
                json!(format!(
                    "{} | {} | {} | {}",
                    t.alpha, t.desc, t.tag, t.group
                )),
            )
        })
        .collect();
    Value::Object(m)
}

/// Stamp names onto one `trunk`-kind record (see the module docs).
pub fn enrich(data: &mut Value) {
    if let Some(d) = directory() {
        d.enrich(bound().as_deref(), data);
    }
}

impl Directory {
    pub fn system(&self, sid: &str) -> Option<&System> {
        self.systems.iter().find(|s| s.sid == sid)
    }

    /// The P25 system and site whose control channels include `cc_hz`.
    pub fn by_cc(&self, cc_hz: f64) -> Option<(&System, &Site)> {
        self.systems
            .iter()
            .filter(|s| s.p25)
            .find_map(|s| s.site_by_cc(cc_hz).map(|site| (s, site)))
    }

    /// P25 sites whose name contains `query` (case-insensitive), in
    /// system `sid` when given.
    pub fn find_sites<'a>(
        &'a self,
        sid: Option<&'a str>,
        query: &str,
    ) -> impl Iterator<Item = (&'a System, &'a Site)> + 'a {
        let q = query.to_lowercase();
        self.systems
            .iter()
            .filter(move |s| s.p25 && sid.is_none_or(|id| s.sid == id))
            .flat_map(|s| s.sites.iter().map(move |site| (s, site)))
            .filter(move |(_, site)| site.name.to_lowercase().contains(&q))
    }

    /// `bound`'s talkgroup; unbound, the one system's that has it.
    pub fn talkgroup(&self, bound: Option<&str>, tg: u32) -> Option<&Talkgroup> {
        if let Some(sys) = bound.and_then(|b| self.system(b)) {
            return sys.talkgroups.get(&tg);
        }
        let mut hits = self.systems.iter().filter_map(|s| s.talkgroups.get(&tg));
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }

    fn site(&self, bound: Option<&str>, rfss: u32, site: u32) -> Option<&Site> {
        if let Some(sys) = bound.and_then(|b| self.system(b)) {
            return sys.site(rfss, site);
        }
        let mut hits = self
            .systems
            .iter()
            .filter(|s| s.p25)
            .filter_map(|s| s.site(rfss, site));
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }

    pub fn enrich(&self, bound: Option<&str>, data: &mut Value) {
        let Some(obj) = data.as_object_mut() else {
            return;
        };
        // A private call's `tg` is the target unit, not a talkgroup.
        let private = obj.get("kind").and_then(Value::as_str) == Some("private");
        if let (false, Some(tg)) = (private, obj.get("tg").and_then(Value::as_u64)) {
            if let Some(t) = u32::try_from(tg)
                .ok()
                .and_then(|tg| self.talkgroup(bound, tg))
            {
                obj.insert("tg_name".into(), json!(t.alpha));
                obj.insert("tg_desc".into(), json!(t.desc));
                obj.insert("tg_tag".into(), json!(t.tag));
                obj.insert("tg_group".into(), json!(t.group));
                if t.enc {
                    obj.insert("tg_enc".into(), json!(true));
                }
            }
        }
        let num = |k: &str| {
            obj.get(k)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        };
        if let (Some(rfss), Some(site)) = (num("rfss"), num("site")) {
            if let Some(s) = self.site(bound, rfss, site) {
                obj.insert("site_name".into(), json!(s.name));
            }
        }
    }

    /// What's loaded, for `GET /api/trunk/systems`: per system its type,
    /// size and sites with their control channels; `bound` marks the one
    /// being followed.
    pub fn summary(&self, bound: Option<&str>) -> Value {
        let systems: Vec<Value> = self
            .systems
            .iter()
            .map(|s| {
                let sites: Vec<Value> = s
                    .sites
                    .iter()
                    .map(|site| {
                        json!({
                            "rfss": site.rfss,
                            "site": site.site,
                            "name": site.name,
                            "county": site.county,
                            "nac": site.nac,
                            "lat": site.lat,
                            "lon": site.lon,
                            "control_hz": site.control_channels().collect::<Vec<_>>(),
                            "freqs": site.freqs.len(),
                        })
                    })
                    .collect();
                let enc = s.talkgroups.values().filter(|t| t.enc).count();
                json!({
                    "sid": s.sid,
                    "name": s.name,
                    "type": s.kind,
                    "location": s.location,
                    "p25": s.p25,
                    "followable": s.p25 && s.sites.iter().any(|x| x.control_channels().next().is_some()),
                    "bound": bound == Some(s.sid.as_str()),
                    "talkgroups": s.talkgroups.len(),
                    "talkgroups_enc": enc,
                    "agencies": top_groups(s),
                    "sites": sites,
                })
            })
            .collect();
        let missing: Vec<Value> = self
            .missing
            .iter()
            .map(|(sid, name, kind, loc)| json!({"sid": sid, "name": name, "type": kind, "location": loc}))
            .collect();
        json!({ "bound": bound, "systems": systems, "not_downloaded": missing })
    }
}

/// The agencies (talkgroup categories) with the most talkgroups.
fn top_groups(s: &System) -> Vec<String> {
    let mut n: BTreeMap<&str, usize> = BTreeMap::new();
    for t in s.talkgroups.values() {
        *n.entry(t.group.as_str()).or_default() += 1;
    }
    let mut v: Vec<(&str, usize)> = n.into_iter().collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.1));
    v.into_iter().take(5).map(|(g, _)| g.to_string()).collect()
}

/// `GET /api/trunk/systems` payload (empty directory when none loaded).
pub fn summary() -> Value {
    directory().map_or_else(
        || json!({ "bound": null, "systems": [], "not_downloaded": [] }),
        |d| d.summary(bound().as_deref()),
    )
}

/// Every `trs_tg_<sid>.csv` / `trs_sites_<sid>.csv` pair under `dir`,
/// named and typed by `systems.csv` when present.
pub fn load_dir(dir: &Path) -> Directory {
    let mut d = load_exports(dir);
    let index = std::fs::read_to_string(dir.join("systems.csv")).unwrap_or_default();
    apply_index(&mut d, &index);
    d
}

/// Fold `systems.csv` (`sid,name,type,location`) into `d`.
pub fn apply_index(d: &mut Directory, text: &str) {
    let mut lines = text.lines();
    let h = Header(lines.next().map(split_csv).unwrap_or_default());
    let (sid, name, kind, loc) = (
        h.col("sid"),
        h.col("name"),
        h.col("type"),
        h.col("location"),
    );
    for row in lines.map(split_csv) {
        let id = get(&row, sid);
        if id.is_empty() {
            continue;
        }
        let (n, k, l) = (get(&row, name), get(&row, kind), get(&row, loc));
        match d.systems.iter_mut().find(|s| s.sid == id) {
            Some(s) => {
                s.name = n.to_string();
                s.kind = k.to_string();
                s.location = l.to_string();
                if !k.is_empty() {
                    s.p25 = k.starts_with("Project 25");
                }
            }
            // Only what Ferrite could follow is worth asking for.
            None if k.starts_with("Project 25") => {
                d.missing
                    .push((id.to_string(), n.to_string(), k.to_string(), l.to_string()))
            }
            None => {}
        }
    }
}

fn load_exports(dir: &Path) -> Directory {
    let mut by_sid: BTreeMap<String, System> = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Directory::default();
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".csv") else {
            continue;
        };
        let (sid, is_tg) = if let Some(s) = stem.strip_prefix("trs_tg_") {
            (s, true)
        } else if let Some(s) = stem.strip_prefix("trs_sites_") {
            (s, false)
        } else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let sys = by_sid.entry(sid.to_string()).or_insert_with(|| System {
            sid: sid.to_string(),
            ..System::default()
        });
        if is_tg {
            sys.talkgroups = parse_talkgroups(&text);
        } else {
            (sys.p25, sys.sites) = parse_sites(&text);
        }
    }
    Directory {
        systems: by_sid.into_values().collect(),
        missing: Vec::new(),
    }
}

/// Column lookup by header name.
struct Header(Vec<String>);

impl Header {
    fn col(&self, name: &str) -> Option<usize> {
        self.0
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(name))
    }
}

fn get(row: &[String], col: Option<usize>) -> &str {
    col.and_then(|c| row.get(c)).map_or("", |s| s.trim())
}

/// `Decimal,Hex,Alpha Tag,Mode,Description,Tag,Category`.
pub fn parse_talkgroups(text: &str) -> BTreeMap<u32, Talkgroup> {
    let mut lines = text.lines();
    let h = Header(lines.next().map(split_csv).unwrap_or_default());
    let (dec, alpha, mode, desc, tag, cat) = (
        h.col("Decimal"),
        h.col("Alpha Tag"),
        h.col("Mode"),
        h.col("Description"),
        h.col("Tag"),
        h.col("Category"),
    );
    let mut out = BTreeMap::new();
    for row in lines.map(split_csv) {
        let Ok(tg) = get(&row, dec).parse::<u32>() else {
            continue;
        };
        let m = get(&row, mode).to_string();
        out.insert(
            tg,
            Talkgroup {
                alpha: get(&row, alpha).to_string(),
                desc: get(&row, desc).to_string(),
                tag: get(&row, tag).to_string(),
                group: get(&row, cat).to_string(),
                // `TE` / `DE` encrypted; `Te` (partly encrypted) is not.
                enc: m.ends_with('E'),
                mode: m,
            },
        );
    }
    out
}

/// A sites export: `[RFSS,]Site Dec,Site Hex,[Site NAC,]Description,
/// County Name,Lat,Lon,Range,Frequencies…` — frequencies in MHz, a
/// trailing `c` marks a control channel. Returns (is P25, sites).
pub fn parse_sites(text: &str) -> (bool, Vec<Site>) {
    let mut lines = text.lines();
    let h = Header(lines.next().map(split_csv).unwrap_or_default());
    let p25 = h.col("RFSS").is_some() && h.col("Site NAC").is_some();
    let (rfss, site, nac, desc, county, lat, lon, freqs) = (
        h.col("RFSS"),
        h.col("Site Dec"),
        h.col("Site NAC"),
        h.col("Description"),
        h.col("County Name"),
        h.col("Lat"),
        h.col("Lon"),
        h.col("Frequencies"),
    );
    let mut out = Vec::new();
    for row in lines.map(split_csv) {
        let Ok(site_no) = get(&row, site).parse::<u32>() else {
            continue;
        };
        let freqs = freqs
            .and_then(|c| row.get(c..))
            .unwrap_or_default()
            .iter()
            .filter_map(|f| {
                let f = f.trim();
                let (mhz, cc) = f.strip_suffix('c').map_or((f, false), |m| (m, true));
                mhz.parse::<f64>().ok().map(|m| ((m * 1e6).round(), cc))
            })
            .collect();
        out.push(Site {
            rfss: get(&row, rfss).parse().ok(),
            site: site_no,
            name: get(&row, desc).to_string(),
            nac: get(&row, nac).to_string(),
            county: get(&row, county).to_string(),
            lat: get(&row, lat).parse().ok(),
            lon: get(&row, lon).parse().ok(),
            freqs,
        });
    }
    (p25, out)
}

/// One CSV line: commas split fields, `"…"` quotes (with `""` escapes).
fn split_csv(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.trim_end_matches('\r').chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => fields.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    fields.push(cur);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    const HDR: &str = "Decimal,Hex,Alpha Tag,Mode,Description,Tag,Category\n";
    const TG: &str = "2451,993,\"SJFD Dispatch\",\"T\",\"Fire Dispatch\",\"Fire Dispatch\",\"San Jose Fire\"\n\
        1551,60f,\"7 SJPD 1\",\"TE\",\"Police Ch 1 - District R, V\",\"Law Dispatch\",\"San Jose Police\"\n\
        1558,616,\"7 SJPD 8\",\"TE\",\"Police Ch 8\",\"Law Dispatch\",\"San Jose Police\"\n";
    const SITES: &str = "RFSS,Site Dec,Site Hex,Site NAC,Description,County Name,Lat,Lon,Range,Frequencies\n\
        1,002,2,5E2,\"Central Simulcast Cell\",\"Santa Clara\",37.30119,-121.78483,14,769.081250,774.206250c\n";
    const BART_TG: &str = "1558,616,\"eBART ICS\",\"T\",\"eBART ICS\",\"Interop\",\"Operations\"\n\
        1017,3f9,\"BPD Main\",\"Te\",\"Police Main\",\"Law Tac\",\"Police\"\n";
    const BART_SITES: &str = "RFSS,Site Dec,Site Hex,Site NAC,Description,County Name,Lat,Lon,Range,Frequencies\n\
        1,001,1,,\"Underground Simulcast\",\"Alameda\",37.70338,-121.934509,25,851.637500c,852.162500c\n";
    const OTHER_SITES: &str = "Site Dec,Site Hex,Description,County Name,Lat,Lon,Range,Frequencies\n\
        002,2,\"Apple Campus (Cupertino, CA)\",\"Santa Clara\",37.33,-122.03,1,452.175000c,461.512500\n";

    fn system(sid: &str, tg: &str, sites: &str) -> System {
        let (p25, sites) = parse_sites(sites);
        System {
            sid: sid.into(),
            p25,
            talkgroups: parse_talkgroups(&format!("{HDR}{tg}")),
            sites,
            ..System::default()
        }
    }

    fn directory() -> Directory {
        Directory {
            systems: vec![
                system("7804", TG, SITES),
                system("12049", BART_TG, BART_SITES),
                system("11523", "", OTHER_SITES),
            ],
            missing: Vec::new(),
        }
    }

    #[test]
    fn parses_both_site_layouts_and_every_mode() {
        let d = directory();
        let svrcs = d.system("7804").unwrap();
        assert!(svrcs.p25);
        let pd = &svrcs.talkgroups[&1551];
        assert_eq!(pd.desc, "Police Ch 1 - District R, V"); // quoted comma
        assert!(pd.enc);
        let s = svrcs.site(1, 2).unwrap();
        assert_eq!(s.name, "Central Simulcast Cell");
        assert_eq!(s.freqs, vec![(769_081_250.0, false), (774_206_250.0, true)]);
        // `Te` = partly encrypted: not flagged.
        assert!(!d.system("12049").unwrap().talkgroups[&1017].enc);
        // No RFSS / NAC columns: not P25, but the sites still parse.
        let apple = d.system("11523").unwrap();
        assert!(!apple.p25);
        assert_eq!(apple.sites[0].name, "Apple Campus (Cupertino, CA)");
        assert_eq!(apple.sites[0].rfss, None);
        assert_eq!(apple.sites[0].lat, Some(37.33));
    }

    #[test]
    fn names_come_from_the_system_whose_control_channel_is_followed() {
        let d = directory();
        let (sys, site) = d.by_cc(774_206_250.0).unwrap();
        assert_eq!(
            (sys.sid.as_str(), site.name.as_str()),
            ("7804", "Central Simulcast Cell")
        );
        assert_eq!(d.by_cc(852_162_500.0).unwrap().0.sid, "12049");
        assert!(d.by_cc(452_175_000.0).is_none(), "non-P25 isn't followable");
        // TG 1558 collides: bound → that system's name; unbound → none.
        assert_eq!(d.talkgroup(Some("7804"), 1558).unwrap().alpha, "7 SJPD 8");
        assert_eq!(d.talkgroup(Some("12049"), 1558).unwrap().alpha, "eBART ICS");
        assert!(d.talkgroup(None, 1558).is_none());
        assert_eq!(d.talkgroup(None, 2451).unwrap().alpha, "SJFD Dispatch");
        assert!(d.talkgroup(Some("12049"), 2451).is_none());
    }

    #[test]
    fn enriches_group_calls_and_sites_but_not_private_calls() {
        let d = directory();
        let mut call = json!({"t":"trunk","event":"end","kind":"group","tg":2451});
        d.enrich(Some("7804"), &mut call);
        assert_eq!(call["tg_name"], "SJFD Dispatch");
        assert_eq!(call["tg_group"], "San Jose Fire");
        assert!(call.get("tg_enc").is_none());
        let mut unit = json!({"t":"trunk","event":"call","kind":"private","tg":2451});
        d.enrich(Some("7804"), &mut unit);
        assert!(unit.get("tg_name").is_none());
        let mut sys = json!({"t":"trunk","event":"system","rfss":1,"site":2});
        d.enrich(Some("7804"), &mut sys);
        assert_eq!(sys["site_name"], "Central Simulcast Cell");
    }

    #[test]
    fn finds_sites_by_name_and_summarises() {
        let d = directory();
        let hits: Vec<_> = d
            .find_sites(None, "simulcast")
            .map(|(s, x)| (s.sid.clone(), x.site))
            .collect();
        assert_eq!(
            hits,
            vec![("7804".to_string(), 2), ("12049".to_string(), 1)]
        );
        assert_eq!(d.find_sites(Some("12049"), "SIMULCAST").count(), 1);
        let v = d.summary(Some("7804"));
        assert_eq!(v["systems"][0]["bound"], true);
        assert_eq!(v["systems"][2]["followable"], false);
        assert_eq!(v["systems"][0]["sites"][0]["control_hz"][0], 774_206_250.0);
    }

    #[test]
    fn the_systems_index_names_types_and_lists_what_is_not_downloaded() {
        let mut d = directory();
        apply_index(
            &mut d,
            "sid,name,type,location\n\
             12049,\"Bay Area Rapid Transit (BART) P25\",\"Project 25 Phase II\",\"Bay Area\"\n\
             11523,\"Apple\",\"DMR Tier 3 Capacity Max\",\"Cupertino\"\n\
             5303,\"NASA Ames Research Center\",\"Project 25 Phase II\",\"Moffett Field\"\n",
        );
        let bart = d.system("12049").unwrap();
        assert_eq!(bart.name, "Bay Area Rapid Transit (BART) P25");
        assert!(bart.p25);
        let apple = d.system("11523").unwrap();
        assert_eq!(apple.kind, "DMR Tier 3 Capacity Max");
        assert!(!apple.p25);
        assert_eq!(d.missing.len(), 1);
        let v = d.summary(None);
        assert_eq!(v["not_downloaded"][0]["name"], "NASA Ames Research Center");
        assert_eq!(v["systems"][1]["type"], "Project 25 Phase II");
    }
}
