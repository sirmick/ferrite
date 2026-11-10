//! Trunked-system directory — talkgroup and site names for the `trunk`
//! records, from RadioReference "TRS" CSV exports (`trs_tg_<sid>.csv`,
//! `trs_sites_<sid>.csv`, as the RRDB system page downloads them).
//!
//! The exports are the operator's (RadioReference premium data — not
//! redistributable), so they live outside the repo: `$FERRITE_TRS_DIR`,
//! else `<state-dir>/trs`, else `./trs` (gitignored). Every system found
//! there is loaded at boot; a lookup takes the first system that knows the
//! talkgroup / site.
//!
//! [`enrich`] stamps a record in place: group calls gain `tg_name` (the
//! alpha tag), `tg_desc`, `tg_tag` (service: "Fire Dispatch"), `tg_group`
//! (agency: "San Jose Fire") and `tg_enc` (listed encrypted); site and
//! system records gain `site_name`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Talkgroup {
    pub alpha: String,
    pub desc: String,
    pub tag: String,
    pub group: String,
    pub enc: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Site {
    pub name: String,
    pub nac: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    /// Hz; `true` = a control channel.
    pub freqs: Vec<(f64, bool)>,
}

#[derive(Debug, Default)]
pub struct System {
    pub talkgroups: BTreeMap<u32, Talkgroup>,
    /// Keyed by (RFSS, site).
    pub sites: BTreeMap<(u32, u32), Site>,
}

#[derive(Debug, Default)]
pub struct Directory {
    pub systems: Vec<System>,
}

static DIR: OnceLock<Directory> = OnceLock::new();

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

fn dir() -> Option<&'static Directory> {
    DIR.get()
}

pub fn talkgroup(tg: u32) -> Option<&'static Talkgroup> {
    dir()?.talkgroup(tg)
}

/// Stamp names onto one `trunk`-kind record (see the module docs).
pub fn enrich(data: &mut Value) {
    if let Some(d) = dir() {
        d.enrich(data);
    }
}

impl Directory {
    pub fn talkgroup(&self, tg: u32) -> Option<&Talkgroup> {
        self.systems.iter().find_map(|s| s.talkgroups.get(&tg))
    }

    pub fn site(&self, rfss: u32, site: u32) -> Option<&Site> {
        self.systems.iter().find_map(|s| s.sites.get(&(rfss, site)))
    }

    pub fn enrich(&self, data: &mut Value) {
        let Some(obj) = data.as_object_mut() else {
            return;
        };
        // A private call's `tg` is the target unit, not a talkgroup.
        let private = obj.get("kind").and_then(Value::as_str) == Some("private");
        if let (false, Some(tg)) = (private, obj.get("tg").and_then(Value::as_u64)) {
            if let Some(t) = u32::try_from(tg).ok().and_then(|tg| self.talkgroup(tg)) {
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
            if let Some(s) = self.site(rfss, site) {
                obj.insert("site_name".into(), json!(s.name));
            }
        }
    }
}

/// Every `trs_tg_<sid>.csv` / `trs_sites_<sid>.csv` pair under `dir`
/// (`<sid>` = the RadioReference system id).
pub fn load_dir(dir: &Path) -> Directory {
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
        let sys = by_sid.entry(sid.to_string()).or_default();
        if is_tg {
            sys.talkgroups = parse_talkgroups(&text);
        } else {
            sys.sites = parse_sites(&text);
        }
    }
    Directory {
        systems: by_sid.into_values().collect(),
    }
}

/// `Decimal,Hex,Alpha Tag,Mode,Description,Tag,Category` — Mode `T`
/// clear, `TE` encrypted (`D`/`DE` digital conventional, `A` analog).
pub fn parse_talkgroups(text: &str) -> BTreeMap<u32, Talkgroup> {
    let mut out = BTreeMap::new();
    for row in text.lines().skip(1).map(split_csv) {
        let [dec, _hex, alpha, mode, desc, tag, group, ..] = row.as_slice() else {
            continue;
        };
        let Ok(tg) = dec.trim().parse::<u32>() else {
            continue;
        };
        out.insert(
            tg,
            Talkgroup {
                alpha: alpha.trim().to_string(),
                desc: desc.trim().to_string(),
                tag: tag.trim().to_string(),
                group: group.trim().to_string(),
                enc: mode.trim().ends_with('E'),
            },
        );
    }
    out
}

/// `RFSS,Site Dec,Site Hex,Site NAC,Description,County Name,Lat,Lon,Range,
/// Frequencies…` — frequencies in MHz, a trailing `c` marks a control
/// channel.
pub fn parse_sites(text: &str) -> BTreeMap<(u32, u32), Site> {
    let mut out = BTreeMap::new();
    for row in text.lines().skip(1).map(split_csv) {
        if row.len() < 9 {
            continue;
        }
        let (Ok(rfss), Ok(site)) = (row[0].trim().parse::<u32>(), row[1].trim().parse::<u32>())
        else {
            continue;
        };
        let freqs = row[9..]
            .iter()
            .filter_map(|f| {
                let f = f.trim();
                let (mhz, cc) = f.strip_suffix('c').map_or((f, false), |m| (m, true));
                mhz.parse::<f64>().ok().map(|m| ((m * 1e6).round(), cc))
            })
            .collect();
        out.insert(
            (rfss, site),
            Site {
                name: row[4].trim().to_string(),
                nac: row[3].trim().to_string(),
                lat: row[6].trim().parse().ok(),
                lon: row[7].trim().parse().ok(),
                freqs,
            },
        );
    }
    out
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

    const TG: &str = "Decimal,Hex,Alpha Tag,Mode,Description,Tag,Category\n\
        2451,993,\"SJFD Dispatch\",\"T\",\"Fire Dispatch\",\"Fire Dispatch\",\"San Jose Fire\"\n\
        1551,60f,\"7 SJPD 1\",\"TE\",\"Police Ch 1 - District R, V\",\"Law Dispatch\",\"San Jose Police\"\n";
    const SITES: &str = "RFSS,Site Dec,Site Hex,Site NAC,Description,County Name,Lat,Lon,Range,Frequencies\n\
        1,002,2,5E2,\"Central Simulcast Cell\",\"Santa Clara\",37.30119,-121.78483,14,769.081250,774.206250c\n";

    fn directory() -> Directory {
        Directory {
            systems: vec![System {
                talkgroups: parse_talkgroups(TG),
                sites: parse_sites(SITES),
            }],
        }
    }

    #[test]
    fn parses_the_radioreference_exports() {
        let d = directory();
        let pd = d.talkgroup(1551).unwrap();
        assert_eq!(pd.alpha, "7 SJPD 1");
        assert_eq!(pd.desc, "Police Ch 1 - District R, V"); // quoted comma
        assert!(pd.enc);
        assert!(!d.talkgroup(2451).unwrap().enc);
        let s = d.site(1, 2).unwrap();
        assert_eq!(s.name, "Central Simulcast Cell");
        assert_eq!(s.freqs, vec![(769_081_250.0, false), (774_206_250.0, true)]);
    }

    #[test]
    fn enriches_group_calls_and_sites_but_not_private_calls() {
        let d = directory();
        let mut call = json!({"t":"trunk","event":"end","kind":"group","tg":2451});
        d.enrich(&mut call);
        assert_eq!(call["tg_name"], "SJFD Dispatch");
        assert_eq!(call["tg_group"], "San Jose Fire");
        assert!(call.get("tg_enc").is_none());
        let mut unit = json!({"t":"trunk","event":"call","kind":"private","tg":2451});
        d.enrich(&mut unit);
        assert!(unit.get("tg_name").is_none());
        let mut sys = json!({"t":"trunk","event":"system","rfss":1,"site":2});
        d.enrich(&mut sys);
        assert_eq!(sys["site_name"], "Central Simulcast Cell");
    }
}
