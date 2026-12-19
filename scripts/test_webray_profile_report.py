import csv
import tempfile
import unittest
from pathlib import Path
from webray_profile_report import analyze, classify


class WebRayReportTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.folder = Path(self.temp.name)
        (self.folder/"frames.csv").write_text("frame,ms\n4,100\n")

    def write(self, names):
        with (self.folder/"passes.csv").open("w", newline="") as out:
            writer = csv.DictWriter(out, ("frame","pass","ms"))
            writer.writeheader()
            for name in names:
                writer.writerow({"frame":4,"pass":name,"ms":1})

    def test_secondary_is_not_double_counted(self):
        self.write(classify())
        vals = analyze(self.folder)["metrics"]
        self.assertEqual(vals["38 timed passes total"]["median_ms"], 38)
        self.assertEqual(vals["secondary bounces (subtotal, included above)"]["median_ms"], 24)
        self.assertEqual(vals["raygen"]["median_ms"], 4)

    def test_missing_duplicate_or_fused_is_not_a_breakdown(self):
        names = list(classify())
        for data in (names[1:], names+[names[0]], ["pathtrace trace"]):
            with self.subTest(data=data[-1]):
                self.write(data)
                with self.assertRaises(ValueError):
                    analyze(self.folder)


if __name__ == "__main__":
    unittest.main()
