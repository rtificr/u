"""Exercise paired measurements with deterministic process clocks."""

from pathlib import Path
import runpy
from types import SimpleNamespace
import unittest
from unittest.mock import patch


bench = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name("bench-language.py"))))


def measure(u, py, clock):
    run = bench.Run(bench.Case("tiny", "", ""), u, py, u, py, 42)
    with patch.dict(bench.measure.__globals__, {
        "get_clock_info": lambda _: SimpleNamespace(resolution=1e-6),
        "process_time_ns": clock,
    }):
        samples, calls = bench.measure([run], 42, pairs=4, warmups=1, seed=71)
    return samples["tiny"], calls["tiny"]


class ClockTests(unittest.TestCase):
    def test_matched_batches_on_a_microsecond_clock(self):
        now = 0

        def work(cost):
            def run(n):
                nonlocal now
                now += cost
                return n
            return run

        samples, calls = measure(work(250), work(125), lambda: now // 1000 * 1000)
        self.assertEqual(calls, 64)
        self.assertEqual(len(samples), 4)
        self.assertEqual(sum(s["u_first"] for s in samples), 2)
        stats = bench.summarize(samples, calls)
        self.assertEqual(stats["u_median_ns"], 250)
        self.assertEqual(stats["py_median_ns"], 125)
        self.assertEqual(stats["u_over_py"], 2)

    def test_late_zero_restarts_warmup_and_all_pairs(self):
        # One warmup and one measured pair, then a short second pair.
        calls = 0
        now = 0

        def run(n):
            nonlocal calls, now
            calls += 1
            if calls != 5:
                now += 15_000
            return n

        samples, batch = measure(run, run, lambda: now)
        self.assertEqual(batch, 2)
        self.assertEqual(calls, 6 + 10 * batch + 4)  # Includes final checks.
        self.assertEqual([(s["u_ns"], s["py_ns"]) for s in samples], [(30_000, 30_000)] * 4)

    def test_stalled_clock_is_bounded_and_cannot_hide_bad_results(self):
        with self.assertRaisesRegex(RuntimeError, "tiny: insufficient"):
            measure(int, int, lambda: 0)
        with self.assertRaisesRegex(AssertionError, "tiny"):
            measure(int, lambda n: n + 1, lambda: 0)


if __name__ == "__main__":
    unittest.main()
