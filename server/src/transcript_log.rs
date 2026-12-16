//! On-disk transcript log: every `transcribe` (live voice — browser or
//! node) and `trunk_text` (per-call trunk transcripts) record the store
//! folds is appended as one JSON line to
//! `<captures>/transcripts/<kind>/<YYYY-MM-DD>.jsonl` (UTC date). The
//! store keeps only the last few hundred records for the panes; this is
//! the full history — grep-able, and what a night's summary is read
//! from.
//!
//! Each line is the store record as folded (`seq`, `at_ms`, `data`, and
//! `ctx` — where the radio was listening), plus `kind`.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::decoder_store::{DecoderStore, DeltaOp};

/// The kinds logged.
pub const KINDS: [&str; 2] = ["transcribe", "trunk_text"];

/// `YYYY-MM-DD` (UTC) for a Unix-ms time.
fn day(at_ms: u64) -> String {
    // Civil-from-days (Howard Hinnant), no date crate needed.
    let days = i64::try_from(at_ms / 86_400_000).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Appends lines, one open file per (kind, day).
struct Writer {
    root: PathBuf,
    open: HashMap<(String, String), File>,
}

impl Writer {
    fn append(&mut self, kind: &str, line: &Value) -> std::io::Result<()> {
        let at_ms = line["at_ms"].as_u64().unwrap_or(0);
        let key = (kind.to_string(), day(at_ms));
        if !self.open.contains_key(&key) {
            // A new day: close yesterday's files.
            self.open.retain(|(k, _), _| k != kind);
            let dir = self.root.join(kind);
            std::fs::create_dir_all(&dir)?;
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(format!("{}.jsonl", key.1)))?;
            self.open.insert(key.clone(), f);
        }
        let f = self.open.get_mut(&key).expect("just opened");
        let mut s = serde_json::to_string(line)?;
        s.push('\n');
        f.write_all(s.as_bytes())
    }
}

/// The log line for a folded record.
fn line(kind: &str, record: &Value) -> Value {
    let mut v = record.clone();
    if let Some(o) = v.as_object_mut() {
        o.insert("kind".into(), json!(kind));
    }
    v
}

/// Where the log lives under the captures tree.
pub fn dir(captures: &Path) -> PathBuf {
    captures.join("transcripts")
}

/// Append every new transcript record to the on-disk log.
pub fn spawn(store: &Arc<DecoderStore>, root: PathBuf) {
    let mut rx = store.subscribe();
    tokio::spawn(async move {
        let mut w = Writer {
            root,
            open: HashMap::new(),
        };
        let mut warned = false;
        loop {
            let delta = match rx.recv().await {
                Ok(d) => d,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(
                        missed = n,
                        "transcript log: store deltas lagged — lines lost"
                    );
                    continue;
                }
                Err(_) => return,
            };
            if !KINDS.contains(&delta.kind.as_str()) {
                continue;
            }
            let (DeltaOp::Add { record } | DeltaOp::Upsert { record }) = &delta.op else {
                continue;
            };
            let Ok(rec) = serde_json::to_value(record) else {
                continue;
            };
            // Appends are small and the kinds are slow (a line per spoken
            // segment / call); a blocking write here is fine.
            if let Err(e) = w.append(&delta.kind, &line(&delta.kind, &rec)) {
                if !warned {
                    tracing::warn!(error = %e, root = %w.root.display(), "transcript log: write failed");
                    warned = true;
                }
            }
        }
    });
}

/// A read of the log: `kind`'s lines between `since_ms` and `until_ms`
/// whose `data` contains `query` (case-insensitive), the newest `limit`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct Query {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub since_ms: Option<u64>,
    #[serde(default)]
    pub until_ms: Option<u64>,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Lines kept when no `limit` is given.
const DEFAULT_LIMIT: usize = 200;

/// Read the on-disk log (see [`Query`]); oldest first, with the counts.
pub fn read(root: &Path, q: &Query) -> Value {
    let kind = q.kind.as_deref().unwrap_or("trunk_text");
    if !KINDS.contains(&kind) {
        return json!({"error": format!("kind must be one of {KINDS:?}")});
    }
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis()),
    )
    .unwrap_or(u64::MAX);
    let until = q.until_ms.unwrap_or(now);
    // Default window: the last 24 h.
    let since = q
        .since_ms
        .unwrap_or_else(|| until.saturating_sub(86_400_000));
    let needle = q
        .query
        .as_deref()
        .map(str::to_lowercase)
        .filter(|n| !n.is_empty());
    let mut days: Vec<String> = Vec::new();
    let mut t = since - since % 86_400_000;
    while t <= until {
        days.push(day(t));
        t += 86_400_000;
    }
    let mut lines = Vec::new();
    let mut scanned = 0usize;
    let mut quality_counts = std::collections::BTreeMap::<String, usize>::new();
    for d in days {
        let Ok(text) = std::fs::read_to_string(root.join(kind).join(format!("{d}.jsonl"))) else {
            continue;
        };
        for l in text.lines() {
            let Ok(mut v) = serde_json::from_str::<Value>(l) else {
                continue;
            };
            let at = v["data"]["started_ms"]
                .as_u64()
                .or(v["at_ms"].as_u64())
                .unwrap_or(0);
            if at < since || at > until {
                continue;
            }
            scanned += 1;
            if needle
                .as_ref()
                .is_some_and(|n| !v["data"].to_string().to_lowercase().contains(n))
            {
                continue;
            }
            if let Some(data) = v.get_mut("data") {
                crate::decoder_store::annotate_speech(kind, data);
                if let Some(label) = data["speech_quality"]["label"].as_str() {
                    *quality_counts.entry(label.to_owned()).or_default() += 1;
                }
            }
            lines.push(v);
        }
    }
    lines.sort_by_key(|v| {
        v["data"]["started_ms"]
            .as_u64()
            .or(v["at_ms"].as_u64())
            .unwrap_or(0)
    });
    let matched = lines.len();
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    if limit > 0 && matched > limit {
        lines.drain(..matched - limit);
    }
    json!({
        "kind": kind,
        "since_ms": since,
        "until_ms": until,
        "in_window": scanned,
        "matched": matched,
        "quality_counts":quality_counts,
        "returned": lines.len(),
        "truncated": lines.len() < matched,
        "records": lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_utc_calendar_days() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_794_366_987_805), "2026-11-11"); // 03:16Z
        assert_eq!(day(951_782_400_000), "2000-02-29"); // a leap day
        assert_eq!(day(1_794_355_199_999), "2026-11-10"); // 23:59:59.999Z
    }

    #[test]
    fn appends_one_line_per_record_into_a_file_per_kind_and_day() {
        let root = std::env::temp_dir().join(format!("ferrite-tlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut w = Writer {
            root: root.clone(),
            open: HashMap::new(),
        };
        let a = json!({"seq": 1, "at_ms": 1_794_366_987_805_u64, "data": {"text": "Engine 8"}});
        let b = json!({"seq": 2, "at_ms": 1_794_366_990_000_u64, "data": {"text": "Medic 42"}});
        let next_day = json!({"seq": 3, "at_ms": 1_794_441_600_000_u64, "data": {"text": "next"}});
        w.append("trunk_text", &line("trunk_text", &a)).unwrap();
        w.append("trunk_text", &line("trunk_text", &b)).unwrap();
        w.append("trunk_text", &line("trunk_text", &next_day))
            .unwrap();
        let today = std::fs::read_to_string(root.join("trunk_text/2026-11-11.jsonl")).unwrap();
        let lines: Vec<Value> = today
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["data"]["text"], "Medic 42");
        assert_eq!(lines[0]["kind"], "trunk_text");
        assert!(root.join("trunk_text/2026-11-12.jsonl").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_back_a_window_with_a_query_and_a_limit() {
        let root = std::env::temp_dir().join(format!("ferrite-tlog-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut w = Writer {
            root: root.clone(),
            open: HashMap::new(),
        };
        for (i, text) in [
            "Engine 8 county fire",
            "Medic 42 on scene",
            "Engine 34 back in service",
        ]
        .iter()
        .enumerate()
        {
            let at = 1_794_366_987_805_u64 + i as u64 * 60_000;
            w.append(
                "trunk_text",
                &line(
                    "trunk_text",
                    &json!({"seq": i, "at_ms": at, "data": {"text": text, "started_ms": at}}),
                ),
            )
            .unwrap();
        }
        let q = |query: Option<&str>, limit| Query {
            kind: Some("trunk_text".into()),
            since_ms: Some(1_794_366_900_000),
            until_ms: Some(1_794_367_200_000),
            query: query.map(String::from),
            limit: Some(limit),
        };
        let all = read(&root, &q(None, 0));
        assert_eq!(all["matched"], 3);
        let engines = read(&root, &q(Some("ENGINE"), 0));
        assert_eq!(engines["matched"], 2);
        let last = read(&root, &q(Some("engine"), 1));
        assert_eq!(last["returned"], 1);
        assert_eq!(last["truncated"], true);
        assert_eq!(last["quality_counts"]["fragment"], 1);
        assert_eq!(last["quality_counts"]["candidate"], 1);
        assert_eq!(
            last["records"][0]["data"]["text"],
            "Engine 34 back in service"
        );
        assert!(read(
            &root,
            &Query {
                kind: Some("adsb".into()),
                ..Query::default()
            }
        )["error"]
            .is_string());
        let _ = std::fs::remove_dir_all(&root);
    }
}
