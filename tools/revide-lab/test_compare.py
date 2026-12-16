"""Exercise Metal timing joins without launching a window or playing audio."""

import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare


class TimingTests(unittest.TestCase):
    def summarize(self, extra=""):
        # Frame zero is skipped. Completion callbacks can be delivered out of
        # order. The first displayed frame for the input is drawable one.
        log = Mock()
        log.stem = "product-motion"
        log.read_text.return_value = """L 1120 740 2 1
A 1.001 1.002
E 1 type 10 x 1 1.010 1
ROUTE 1 early
R 1 1.012
U 1 1.013
A 1.014 1.015
P 1 1 1.016 1.040
P 0 0 1.003 0
G 0 render 1.003 1.004 1.005 1.006
""" + extra
        event = {
            "seq": 1,
            "case": "type",
            "focus": 1,
            "stale": 0,
            "newer": 0,
            "presented": 1.040,
            "visible": 30.0,
            "ready": 2.0,
            "render_wait": 4.0,
            "metal": 24.0,
        }
        with patch.object(compare, "analyze", return_value=([event], {"keys": 1})):
            _, rows = compare.compare(log, "test")
        return rows[0]

    def test_distinct_draw_and_input_ids(self):
        row = self.summarize("""DUE 1 1.008
G 1 present 1.016 1.018 1.018 1.019
G 1 render 1.015 1.016 1.017 1.018
""")
        self.assertEqual(row["due_to_dispatch_p50"], 2.0)
        self.assertEqual(row["due_to_display_p50"], 32.0)
        self.assertEqual(row["ready_to_ui_p50"], 1.0)
        self.assertEqual(row["render_complete_p50"], 3.0)
        self.assertEqual(row["render_gpu_p50"], 1.0)
        self.assertEqual(row["render_to_display_p50"], 23.0)
        self.assertEqual(row["present_to_display_p50"], 22.0)
        self.assertIsNone(row["present_gpu_p50"])

    def test_missing_ambiguous_and_invalid_samples(self):
        good = "G 1 render 1.015 1.016 1.017 1.018\n"
        for extra in (
            "",
            good + good,
            "G 1 render 1.015 0 0 1.018\n",
            "G 1 render 1.015 1.017 1.016 1.018\n",
        ):
            with self.subTest(extra=extra):
                row = self.summarize(extra)
                self.assertEqual(row["render_to_display_n"], 0)
                self.assertIsNone(row["render_to_display_p95"])
                self.assertIsNone(row["due_to_dispatch_p50"])


if __name__ == "__main__":
    unittest.main()
