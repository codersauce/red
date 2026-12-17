"""Exercise Metal timing joins without launching a window or playing audio."""

import io
import sys
import tempfile
import tomllib
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import compare
import product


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
        self.assertEqual(row["dispatch_to_gpu_end_p50"], 7.0)
        self.assertEqual(row["render_to_display_p50"], 23.0)
        self.assertEqual(row["render_to_display_over_budget"], 1)
        self.assertEqual(row["render_to_display_no_pending_n"], 1)
        self.assertEqual(row["render_to_display_no_pending_p95"], 23.0)
        self.assertEqual(row["render_to_display_no_pending_over_budget"], 1)
        self.assertEqual(row["present_to_display_p50"], 22.0)
        self.assertIsNone(row["present_gpu_p50"])
        self.assertEqual(row["pending_at_dispatch_p50"], 0)

    def test_motion_counts_fresh_paints_and_excludes_skips_repeats_and_tails(self):
        log = Mock()
        log.read_text.return_value = """L 1120 740 2 1
E 1 scroll 39 j 1 1.000 1
E 2 scroll 40 j 1 1.011 1
E 3 scroll 41 j 1 1.035 1
E 4 scroll 42 j 1 1.036 1
ROUTE 1 early
ROUTE 2 early
ROUTE 3 early
ROUTE 4 early
R 1 1.001
R 2 1.012
R 3 1.036
R 4 1.037
U 1 1.002
A 1.003 1.004
U 2 1.013
A 1.014 1.015
A 1.016 1.017
U 2 1.019
A 1.020 1.021
U 2 1.023
A 1.024 1.025
U 2 1.027
A 1.028 1.029
U 4 1.038
A 1.039 1.040
U 4 1.051
A 1.052 1.053
P 0 1 1.005 1.010
P 1 2 1.016 1.020
P 2 2 1.018 1.025
P 3 2 1.022 0
P 5 2 1.029 1.030
P 4 2 1.026 1.030
P 6 4 1.041 1.050
P 7 4 1.054 1.060
"""
        events = [
            dict(
                seq=seq,
                case="scroll",
                focus=1,
                stale=0,
                newer=seq == 3,
                presented=displayed,
                visible=10.0,
                ready=1.0,
                render_wait=2.0,
                metal=7.0,
            )
            for seq, displayed in [(2, 1.020), (3, 1.050), (4, 1.050)]
        ]
        with patch.object(compare, "analyze", return_value=(events, {"keys": 4})):
            _, rows = compare.compare(log, "test")
        # 1.020, 1.030 and 1.050 count. 1.025 has no fresh paint,
        # 1.030 is duplicated and 1.050 includes two measured commands.
        self.assertEqual(rows[0]["painted_frames"], 3)
        self.assertEqual(rows[0]["painted_fps"], 66.667)
        self.assertEqual(rows[0]["frame_gap_p95"], 20.0)
        self.assertEqual(rows[0]["pending_at_dispatch_p95"], 0)

    def test_pending_counts_submissions_before_dispatch_still_awaiting_display(self):
        log = Mock()
        log.read_text.return_value = """L 1120 740 2 1
E 1 type 10 x 1 1.010 1
ROUTE 1 early
R 1 1.012
A 1.001 1.002
A 1.004 1.005
A 1.007 1.008
A 1.014 1.015
P 2 0 1.009 1.030
P 1 0 1.006 1.020
P 0 0 1.003 1.010
P 3 1 1.016 1.040
G 3 render 1.015 1.016 1.017 1.018
"""
        event = dict(
            seq=1,
            case="type",
            focus=1,
            stale=0,
            newer=0,
            presented=1.040,
            visible=30.0,
            ready=2.0,
            render_wait=4.0,
            metal=24.0,
        )
        with patch.object(compare, "analyze", return_value=([event], {"keys": 1})):
            _, rows = compare.compare(log, "test")
        # Draw 0 displayed exactly at dispatch. Draw 3 was submitted later.
        self.assertEqual(rows[0]["pending_at_dispatch_p50"], 2)
        self.assertEqual(rows[0]["pending_at_dispatch_p95"], 2)
        self.assertEqual(rows[0]["render_to_display_over_budget"], 1)
        self.assertEqual(rows[0]["render_to_display_no_pending_n"], 0)
        self.assertIsNone(rows[0]["render_to_display_no_pending_p95"])
        self.assertIsNone(rows[0]["render_to_display_no_pending_over_budget"])

    def test_last_movement_can_share_a_frame_with_the_next_phase(self):
        rows = [dict(seq=2, presented=1.020), dict(seq=3, presented=1.040)]
        frames = [(1.020, 2, 1.011, 1), (1.040, 4, 1.031, 2), (1.060, 4, 1.051, 3)]
        paints = {1: 1.010, 2: 1.030, 3: 1.050}
        self.assertEqual(compare.cadence("scroll", rows, frames, paints), (2, 50, 20))

    def test_typing_counts_intermediate_paints_between_edits(self):
        rows = [dict(seq=2, presented=1.020), dict(seq=3, presented=1.060)]
        frames = [
            (1.010, 1, 1.001, 0),  # Warmup
            (1.020, 2, 1.011, 1),
            (1.030, 2, 1.021, 2),  # Reused draw without a paint
            (1.040, 2, 1.031, 3),  # Cursor trail
            (1.060, 3, 1.051, 4),
            (1.080, 3, 1.071, 5),  # Settling
        ]
        paints = {0: 1.000, 1: 1.010, 3: 1.030, 4: 1.050, 5: 1.070}
        for case in ("type", "paced"):
            self.assertEqual(compare.cadence(case, rows, frames, paints), (3, 50, 20))

    def test_cadence_requires_two_distinct_frames_for_intervals(self):
        rows = [dict(seq=2, presented=1.020)]
        frames = [(1.020, 2, 1.011, 1)]
        for case in ("move", "scroll", "fast", "type", "paced"):
            self.assertEqual(
                compare.cadence(case, rows, frames, {1: 1.010}), (1, None, None)
            )
        self.assertEqual(self.summarize()["painted_frames"], 1)
        self.assertEqual(compare.cadence("burst", rows, frames, {}), (None, None, None))

    def typing_log(self):
        log = Mock()
        log.stem = "product-motion"
        lines = [
            "TYPING 240 40",
            "L 1120 740 2 1",
            "BIN 10 0",
            "M idle 1 0 0 0",
            "M active 2 0 0 0",
            "M end 80 0 0 0",
            "A 1 1",
            "P 0 0 1 1.01",
            "C 0 - 1 1 0 0 0 0 1 0",
            "R 0 1",
        ]
        # All warmup keys miss budget, along with one measured regular key.
        for seq, ch in enumerate("i" + "xa" * 125 + "ax" * 21, 1):
            case, i = (
                ("insert", 0)
                if seq == 1
                else (("type", seq - 2) if seq <= 251 else ("paced", seq - 252))
            )
            t = 2 + seq / 8
            late = seq <= 12 or 252 <= seq <= 253
            shown = t + (0.018 if late else 0.016)
            lines.extend(
                [
                    f"DUE {seq} {t}",
                    f"E {seq} {case} {i} {ch} 1 {t} 1",
                    f"K {ch} {t}",
                    f"ROUTE {seq} early",
                    f"C {seq} {ch} {t} {t} 1 1 1 1 1 {seq-1}",
                    f"R {seq} {t}",
                    f"U {seq} {t}",
                    f"A {t} {t}",
                    f"P {seq} {seq} {t} {shown}",
                ]
            )
        lines.append("END 80")
        log.read_text.return_value = "\n".join(lines)
        return log

    def test_typing_budget_excludes_warmups_and_rejects_a_changed_script(self):
        log = self.typing_log()
        _, rows = compare.compare(log, "test")
        self.assertEqual(
            [(r["case"], r["groups"], r["within_budget"]) for r in rows],
            [("type", 240, 239), ("paced", 40, 40)],
        )
        self.assertEqual(rows[0]["input_wait_p95"], 0.0)
        window = log.read_text.return_value
        log.read_text.return_value = window.replace(
            "E 1 insert 0 i 1 2.125 1", "E 1 insert 0 i 1 2.125 0"
        )
        with self.assertRaisesRegex(AssertionError, "lost focus"):
            compare.compare(log, "test")
        log.read_text.return_value = window.replace("type 10 ", "type 9 ")
        with self.assertRaisesRegex(AssertionError, "wrong phase or warmup"):
            compare.compare(log, "test")

    def test_different_surfaces_timers_and_completion_settings_do_not_pool(self):
        log = self.typing_log()
        window = log.read_text.return_value
        _, rows = compare.compare(log, "default")
        _, control = compare.analyze(log)
        for change in [
            window.replace("L 1120 740 2 1", "L 1120 740 2 0"),
            "FULL 6144 2560 1.00 120 1\n" + window,
            "AUTO_COMPLETION off\n" + window,
            "TIMER strict\n" + window,
            "FONT_SIZE 24\n" + window,
        ]:
            log.read_text.return_value = change
            _, changed = compare.analyze(log)
            self.assertNotEqual(control["backend"], changed["backend"])
        log.read_text.return_value = "AUTO_COMPLETION off\n" + window
        _, trails = compare.compare(log, "trails")
        self.assertEqual(rows[0]["auto_completion"], "default")
        self.assertEqual(trails[0]["auto_completion"], "off")
        log.read_text.return_value = "AUTO_COMPLETION off\n" + log.read_text.return_value
        with self.assertRaisesRegex(AssertionError, "invalid completion setting"):
            compare.analyze(log)
        log.read_text.return_value = "TIMER strict\n" + window
        _, strict = compare.compare(log, "strict")
        self.assertEqual(rows[0]["strict_timer"], 0)
        self.assertEqual(strict[0]["strict_timer"], 1)
        log.read_text.return_value = "TIMER strict\nTIMER strict\n" + window
        with self.assertRaisesRegex(AssertionError, "invalid timer marker"):
            compare.analyze(log)

    def test_probe_applies_strict_timer_and_completion_settings(self):
        def run_probe(args, *, cwd, env, stdout, **kwargs):
            config = tomllib.loads((cwd / "config/red/config.toml").read_text())
            self.assertEqual(args[args.index("--font-size") + 1], "24")
            self.assertFalse(config["completion"]["auto_trigger"])
            self.assertEqual(env["LAB_STRICT_TIMER"], "1")
            self.assertEqual(env["LAB_FIXED_CADENCE"], "1")
            stdout.write("TIMER strict\n" + self.typing_log().read_text.return_value)
            return Mock(returncode=0)

        with (
            tempfile.TemporaryDirectory() as tmp,
            patch.object(product, "EXE", Path(__file__)),
            patch.object(product.subprocess, "run", side_effect=run_probe),
            redirect_stdout(io.StringIO()),
        ):
            self.assertTrue(
                product.run(
                    "product-motion",
                    Path(tmp),
                    smoke=False,
                    no_vsync=False,
                    typing=True,
                    no_auto_completion=True,
                    strict_timer=True,
                    font_size=24,
                )
            )
            _, rows = compare.compare(Path(tmp) / "product-motion.log", "test")
            self.assertEqual(rows[0]["strict_timer"], 1)
            self.assertEqual(rows[0]["font_size"], 24)
            self.assertEqual(rows[0]["auto_completion"], "off")

    def test_fullscreen_uses_measured_dimensions(self):
        row = self.summarize("FULL 6144 2560 1.00 120 1\n")
        self.assertEqual(
            (row["width"], row["height"], row["fullscreen"]), (6144, 2560, 1)
        )
        window = self.summarize()
        self.assertEqual(
            (window["width"], window["height"], window["fullscreen"]), (1120, 740, 0)
        )

    def test_slow_command_does_not_count_as_a_long_display_wait(self):
        row = self.summarize("G 1 render 1.015 1.016 1.030 1.031\n")
        self.assertEqual(row["within_budget"], 0)
        self.assertEqual(row["render_to_display_n"], 1)
        self.assertEqual(row["render_to_display_over_budget"], 0)
        self.assertEqual(row["render_to_display_no_pending_over_budget"], 0)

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
                self.assertEqual(row["dispatch_to_gpu_end_n"], 0)
                self.assertEqual(row["render_to_display_n"], 0)
                self.assertIsNone(row["render_to_display_over_budget"])
                self.assertEqual(row["render_to_display_no_pending_n"], 0)
                self.assertIsNone(row["render_to_display_no_pending_over_budget"])
                self.assertIsNone(row["render_to_display_p95"])
                self.assertIsNone(row["due_to_dispatch_p50"])


if __name__ == "__main__":
    unittest.main()
