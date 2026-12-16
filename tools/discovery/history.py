"""Local sampled occupancy. An empty successful visit counts. A failure does not."""
from collections import Counter
from datetime import datetime, timezone
import json
import sqlite3
import time


def utc(stamp):
    return datetime.fromtimestamp(stamp, timezone.utc).isoformat(timespec="seconds")


def open_history(root):
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    db = sqlite3.connect(root / "history.sqlite3", timeout=10)
    db.row_factory = sqlite3.Row
    db.executescript("""
        PRAGMA journal_mode=WAL;
        PRAGMA foreign_keys=ON;
        CREATE TABLE IF NOT EXISTS visits (
            id INTEGER PRIMARY KEY, at INTEGER NOT NULL, band TEXT NOT NULL,
            lo INTEGER, hi INTEGER, antenna TEXT, gain REAL, seconds REAL,
            floor REAL, profile TEXT, limited INTEGER DEFAULT 0, error TEXT);
        CREATE INDEX IF NOT EXISTS times ON visits(at,band);
        CREATE TABLE IF NOT EXISTS peaks (
            visit INTEGER REFERENCES visits(id) ON DELETE CASCADE,
            cell INTEGER, hz REAL, width REAL, snr REAL, duty REAL, keyed INTEGER,
            PRIMARY KEY(visit,cell));
        CREATE INDEX IF NOT EXISTS channels ON peaks(cell,visit);
        CREATE TABLE IF NOT EXISTS findings (
            visit INTEGER, cell INTEGER, kind TEXT, features TEXT, evidence TEXT,
            iq TEXT, PRIMARY KEY(visit,cell),
            FOREIGN KEY(visit,cell) REFERENCES peaks(visit,cell) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS ignored (cell INTEGER PRIMARY KEY, note TEXT);
        CREATE TABLE IF NOT EXISTS slots (
            at INTEGER PRIMARY KEY, dial INTEGER, drained INTEGER, messages INTEGER);
    """)
    return db


def bucket(hz, size):
    return int((hz + size / 2) // size * size)


def record(db, band, spectrum, now):
    # One observation per frequency cell per visit. Keep the strongest bin.
    cells = {}
    for peak in sorted(spectrum["peaks"], key=lambda p: -p["peak_db"]):
        if band.lo <= peak["freq_hz"] < band.hi:
            cells.setdefault(bucket(peak["freq_hz"], band.cell), peak)
    with db:
        visit = db.execute("""
            INSERT INTO visits(at,band,lo,hi,antenna,gain,seconds,floor,profile,limited)
            VALUES(?,?,?,?,?,?,?,?,?,?)""", (
                now, band.name, band.lo, band.hi, band.antenna, band.gain,
                spectrum["secs"], spectrum["floor_dbfs"], json.dumps(spectrum["profile"]),
                int(len(spectrum["peaks"]) >= 200))).lastrowid
        db.executemany("INSERT INTO peaks VALUES(?,?,?,?,?,?,?)", [
            (visit, cell, p["freq_hz"], p["width_hz"], p["peak_db"], p["duty"],
             int(p["keyed"])) for cell, p in cells.items()])
    return visit


def failure(db, band, message):
    with db:
        db.execute("INSERT INTO visits(at,band,error) VALUES(?,?,?)",
                   (int(time.time()), band, message[:250]))


def candidates(db, visit):
    return db.execute("""
        SELECT p.*, (SELECT count(*) FROM peaks old
            WHERE old.cell=p.cell AND old.visit<p.visit) AS prior
        FROM peaks p LEFT JOIN ignored i USING(cell)
        WHERE visit=? AND i.cell IS NULL AND p.snr>=12
        ORDER BY (prior=0) DESC, keyed DESC, prior, snr DESC""", (visit,)).fetchall()


def rank(attempts):
    # Rank for manual review. Never persist received text.
    ranked = []
    for a in attempts:
        q = a.get("quality", {})
        ranked.append(dict(preset=a["preset"], dial=a["freq_hz"],
                           evidence=q.get("evidence", "error"),
                           words=q.get("word_groups", 0), chars=q.get("characters", 0)))
    return sorted(ranked, key=lambda r: (-r["words"], -r["chars"]))


def classify(f):
    if f["snr_db"] < 12:
        return "weak"
    if f["occupied_hz"] > 200 and len(f.get("tones", [])) >= 5:
        return "multiple tones"
    if f.get("fsk_shift_hz"):
        return "alternating tones"
    if f["keyed"] and f["occupied_hz"] < 180:
        return "keyed narrow"
    if len(f.get("tones", [])) == 1 and f["occupied_hz"] <= 4*f["res_hz"]:
        return "carrier"
    if f.get("bursts", {}).get("regular"):
        return "periodic bursts"
    return "unclassified"


def report(db, since, band=None):
    params = (since, band, band)
    counts = db.execute("""
        SELECT band, count(*) AS visits, sum(limited) AS at_peak_limit,
        round(sum(seconds),1) AS sampled_s FROM visits
        WHERE at>=? AND (? IS NULL OR band=?) AND error IS NULL GROUP BY band""", params)
    coverage = {r["band"]: dict(r) for r in counts}
    rows = db.execute("""
        SELECT v.band,p.cell,count(*) AS hits, round(max(p.snr),1) AS max_db,
            min(v.at) AS first_seen, max(v.at) AS last_seen
        FROM peaks p JOIN visits v ON p.visit=v.id LEFT JOIN ignored i USING(cell)
        WHERE v.at>=? AND (? IS NULL OR v.band=?) AND i.cell IS NULL
        GROUP BY v.band,p.cell ORDER BY hits DESC, max_db DESC""", params)
    active, new = [], []
    for row in rows:
        item = dict(row)
        item["visit_fraction"] = round(row["hits"]/coverage[row["band"]]["visits"], 3)
        item["first_seen"] = utc(row["first_seen"])
        item["last_seen"] = utc(row["last_seen"])
        if len(active) < 25:
            active.append(item)
        if len(new) < 25 and not db.execute("""
            SELECT 1 FROM peaks JOIN visits ON visit=id
            WHERE cell=? AND at<? LIMIT 1""", (row["cell"], since)).fetchone():
            new.append(item)
    findings = []
    for row in db.execute("""
        SELECT at,band,cell,kind,evidence,iq FROM findings JOIN visits ON id=visit
        LEFT JOIN ignored USING(cell) WHERE ignored.cell IS NULL AND at>=? AND (? IS NULL OR band=?) ORDER BY at DESC""", params):
        evidence = json.loads(row["evidence"])
        findings.append({"utc": utc(row["at"]), "band": row["band"], "cell": row["cell"],
                         "class": row["kind"], "ranked": evidence, "iq": row["iq"]})
    findings.sort(key=lambda x: -(x["ranked"] or [{"words": 0}])[0]["words"])
    errors = db.execute("""
        SELECT error FROM visits WHERE at>=? AND (? IS NULL OR band=?)
        AND error IS NOT NULL""", params)
    return dict(since_utc=utc(since), updated_utc=utc(time.time()), coverage=coverage,
                most_active=active, first_in_retained_history=new,
                classes=dict(Counter(f["class"] for f in findings)), inspections=findings[:15],
                errors=dict(Counter(r[0] for r in errors)),
                ft8=[] if band else [dict(r) for r in db.execute("""
                    SELECT dial,sum(drained) slots,sum(messages) messages
                    FROM slots WHERE at>=? GROUP BY dial""", (since,))])


def prune(db, root, now, cap):
    cutoff = now - 30*86400
    with db:
        db.execute("DELETE FROM visits WHERE at<?", (cutoff,))
        db.execute("DELETE FROM slots WHERE at<?", (cutoff,))
    used = 0
    for path in sorted(root.glob("iq-*.cf32"), reverse=True):
        size = path.stat().st_size
        if used + size <= cap and path.stat().st_mtime >= cutoff:
            used += size
            continue
        path.unlink()
        path.with_suffix(".json").unlink(missing_ok=True)
        with db:
            db.execute("UPDATE findings SET iq=NULL WHERE iq=?", (path.name,))


def hourly(db, since, cell):
    """Include hours with visits but no hits. No entry means no measurement."""
    return [dict(r) for r in db.execute("""
        SELECT strftime('%Y-%m-%dT%H:00Z',v.at,'unixepoch') AS hour_utc, v.band,
            count(*) visits, count(p.cell) hits,
            round(1.0*count(p.cell)/count(*),3) AS visit_fraction,
            round(max(p.snr),1) AS max_db
        FROM visits v LEFT JOIN peaks p ON p.visit=v.id AND p.cell=?
        WHERE v.at>=? AND v.error IS NULL AND ? BETWEEN v.lo AND v.hi
        GROUP BY hour_utc,v.band ORDER BY hour_utc""", (cell, since, cell))]
