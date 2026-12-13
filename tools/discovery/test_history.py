import json
from pathlib import Path
import tempfile
import time
import unittest
from unittest.mock import patch

import history
import survey


class HistoryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.db = history.open_history(self.root)
        self.addCleanup(self.db.close)
        self.now = int(time.time())
        self.band = survey.BANDS[0]
        self.peak = dict(freq_hz=14020001, width_hz=70, peak_db=21, duty=0.5, keyed=True)

    def visit(self, at, *peaks):
        return history.record(self.db, self.band, dict(
            secs=8, floor_dbfs=-98, profile=[], peaks=list(peaks)), at)

    def test_occupancy_excludes_failures_and_deduplicates_bins(self):
        self.visit(self.now-2)
        self.visit(self.now-1, self.peak, dict(self.peak, freq_hz=14020007, peak_db=25))
        history.failure(self.db, "20m", "radio busy")
        report = history.report(self.db, self.now-3)
        self.assertEqual(report["most_active"][0]["visit_fraction"], 0.5)
        self.assertEqual(report["most_active"][0]["max_db"], 25)
        self.assertEqual(report["errors"], {"radio busy": 1})
        self.assertFalse(history.report(self.db, self.now-3, "40m")["coverage"])

    def test_novelty_ignores_known_cells_even_after_restart(self):
        self.visit(self.now-100, self.peak)
        other = dict(self.peak, freq_hz=14025000, peak_db=14)
        v = self.visit(self.now, self.peak, other)
        self.assertEqual(history.candidates(self.db, v)[0]["cell"], 14025000)
        report = history.report(self.db, self.now-5)
        self.assertEqual([r["cell"] for r in report["first_in_retained_history"]], [14025000])
        with self.db:
            self.db.execute("INSERT INTO ignored VALUES(14025000, 'test')")
        second = history.open_history(self.root)
        self.addCleanup(second.close)
        self.assertEqual([r["cell"] for r in history.candidates(second, v)], [14020000])

    def test_prune_bounds_iq_and_cascades(self):
        self.visit(1, self.peak)
        for i in range(3):
            (self.root/f"iq-{i}.cf32").write_bytes(b"12345678")
            (self.root/f"iq-{i}.json").write_text("{}")
        history.prune(self.db, self.root, self.now, 8)
        self.assertFalse(self.db.execute("SELECT * FROM peaks").fetchall())
        self.assertTrue((self.root/"iq-2.cf32").exists())
        self.assertFalse((self.root/"iq-1.json").exists())
        self.assertEqual(len(list(self.root.glob("*.cf32"))), 1)

    def test_rank_and_privacy(self):
        attempts = [
            dict(preset="cw", freq_hz=1, text="example", quality={"word_groups": 1}),
            dict(preset="rtty", freq_hz=2, text="sample", quality={"word_groups": 5}),
        ]
        ranked = history.rank(attempts)
        self.assertEqual(ranked[0]["preset"], "rtty")
        self.assertNotIn("text", json.dumps(ranked))

    def test_never_takes_over_a_running_daemon(self):
        with patch.object(survey, "radio_busy", return_value=True):
            with self.assertRaisesRegex(RuntimeError, "another ferrited"):
                with survey.receiver():
                    self.fail("unexpected lease")

    def test_hourly_keeps_quiet_hours(self):
        self.visit(self.now-7200)
        self.visit(self.now, self.peak)
        rows = history.hourly(self.db, 0, 14020000)
        self.assertEqual([r["hits"] for r in rows], [0, 1])
        self.assertEqual(history.hourly(self.db, 0, 7040000), [])

    def test_no_decoding_for_vhf(self):
        band = survey.BANDS[-1]
        def api(route, *args, **kw):
            if route == "listen":
                return {"readback": {"antenna":"Antenna A"}}
            self.assertEqual(route, "spectrum")
            return dict(frames=4, secs=4, floor_dbfs=-80, profile=[],
                        peaks=[dict(self.peak, freq_hz=band.lo+25000)])
        with patch.object(survey.time, "sleep"):
            survey.visit_band(self.db, api, self.root, band, 0)
        self.assertEqual(self.db.execute("SELECT count(*) FROM peaks").fetchone()[0], 1)
