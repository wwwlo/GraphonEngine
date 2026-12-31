import tempfile
import unittest
from pathlib import Path

from component_benchmark_report import compare, read_run, summarize


class ComponentBenchmarkReportTests(unittest.TestCase):
    def test_percentiles_use_nearest_rank_and_milliseconds(self):
        metrics = summarize([ns * 1_000_000 for ns in range(1, 101)])
        self.assertEqual(metrics, {"n": 100, "p50_ms": 50, "p95_ms": 95, "p99_ms": 99})

    def test_non_contiguous_frames_cannot_silently_change_tail(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "run.csv"
            p.write_text("section,objects,active,frame,ns\na,1,1,0,500\na,1,1,2,500\n")
            with self.assertRaisesRegex(ValueError, "noncontiguous"):
                read_run(p, 2)

    def test_new_dirty_api_has_no_synthetic_baseline(self):
        with tempfile.TemporaryDirectory() as d:
            paths = [Path(d) / (label + ".csv") for label in ("A1", "B1", "B2", "A2")]
            for i, p in enumerate(paths):
                lines = ["section,objects,active,frame,ns", "common,1,0,0,95000"]
                if i in (1, 2):
                    lines += ["dirty,1,1,0,100"]
                p.write_text("\n".join(lines))
            common, dirty = compare(paths, 1)
            self.assertFalse(common["p95_regressed"])
            self.assertNotIn("A", dirty)
            self.assertNotIn("delta_p95_ms", dirty)
