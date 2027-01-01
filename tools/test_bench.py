"""Fast harness tests, independent of compiler performance and clock resolution."""

import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import bench


class BenchmarkTests(unittest.TestCase):
    def test_rotate_modes_and_discard_warmups(self):
        calls = []

        def sample(mode):
            calls.append(mode)
            return len(calls)

        tasks = {m: (lambda m=m: sample(m)) for m in bench.MODES}
        self.assertEqual(bench.samples_by_mode(tasks, 1, 2),
                         {"off": [6, 8], "requires": [4, 9], "full": [5, 7]})
        self.assertEqual(calls[:3], list(bench.MODES))

    def test_summary_keeps_outliers(self):
        self.assertEqual(bench.summarize([1000, 4, 2, 6]), {
            "median_ns": 5, "mad_ns": 2, "min_ns": 2, "max_ns": 1000,
            "samples_ns": [1000, 4, 2, 6],
        })

    def test_baseline_identity_and_direction(self):
        row = {"id": "check/hello/full", "workload": {"lines": 4}, "median_ns": 80}
        self.assertEqual(bench.compare(row, {}), "new")
        old = {row["id"]: {"workload": {"lines": 5}, "median_ns": 100}}
        self.assertEqual(bench.compare(row, old), "changed")
        self.assertNotIn("change_pct", row)
        old[row["id"]]["workload"] = row["workload"]
        self.assertEqual(bench.compare(row, old), "-20.0%")

    def test_reject_invalid_baseline(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "base.json"
            path.write_text(json.dumps({"schema": 1, "environment": {}, "results": [
                {"id": "bad", "workload": {}, "median_ns": 0}]}))
            with self.assertRaises(ValueError):
                bench.load_baseline(path)

    def test_checked_runtime_output(self):
        _, checksum, _ = bench.KERNELS["pool"]
        with patch.object(bench, "run", return_value=f"25 {checksum}".encode()):
            self.assertEqual(bench.kernel_time("binary", "pool"), 25)
        for output in [b"25 0", f"0 {checksum}".encode(), b"extra 5 7"]:
            with patch.object(bench, "run", return_value=output), self.assertRaises(ValueError):
                bench.kernel_time("binary", "pool")

    def test_build_validation_is_outside_timer(self):
        events = []

        def run(cmd):
            events.append(cmd[0])
            return b"ok"

        def clock():
            events.append("clock")
            return len(events)

        with tempfile.TemporaryDirectory() as directory:
            exe = Path(directory) / "program"
            with patch.object(bench, "run", run), patch.object(bench.time, "perf_counter_ns", clock):
                bench.compiler_time(["levyc"], exe, b"ok")
                self.assertEqual(events, ["clock", "levyc", "clock", exe])
                with self.assertRaises(ValueError):
                    bench.compiler_time(["levyc"], exe, b"wrong")

    def test_workload_registry(self):
        self.assertEqual({p.stem for p in bench.BENCH.glob("*.levy")}, set(bench.KERNELS))
        for extension in ["c", "rs"]:
            self.assertEqual({p.stem for p in bench.REFERENCE.glob(f"*.{extension}")}, set(bench.KERNELS))
        src, expected = bench.compiler_inputs(10)["functions"]
        self.assertEqual(src.count(b"fn add"), 10)
        self.assertEqual(expected, b"55\n")

    def test_shared_references_and_legacy_levy_baseline(self):
        keys = list(bench.variants(bench.LANGUAGES, bench.MODES, "growth"))
        self.assertEqual(keys, [("levy", m) for m in bench.MODES] + [("c", None), ("rust", None)])
        workloads = {lang: {} for lang in bench.LANGUAGES}
        _, baseline = bench.load_baseline(bench.BENCH / "baselines/m0-m16.json")
        workloads["levy"] = baseline["runtime/growth/requires"]["workload"]
        times = dict(zip(keys, [[10], [40], [50], [20, 1000, 10], [80]]))
        rows = list(bench.measurement_rows("runtime", "growth", workloads, times))
        self.assertEqual(rows[1]["levy_over_c"], 2)
        self.assertEqual(rows[1]["levy_over_rust"], 0.5)
        self.assertNotIn("vs_off_pct", rows[3])
        self.assertEqual(rows[3]["id"], "runtime/growth/c")
        self.assertEqual(rows[1]["id"], "runtime/growth/requires")
        bench.compare(rows[1], baseline)
        self.assertEqual(rows[1]["comparison"], "matched")
        self.assertEqual(bench.compare(rows[3], baseline), "new")
        with patch.object(bench.sys, "stdout", io.StringIO()) as output:
            bench.print_comparison(rows)
            self.assertIn("Levy/Rust", output.getvalue())
            self.assertEqual(output.getvalue().count("growth"), 3)

    def test_contract_ratios_use_matching_mode_and_language(self):
        keys = list(bench.variants(bench.LANGUAGES, bench.MODES, "contracts"))
        self.assertEqual(len(keys), 9)
        times = dict(zip(keys, [[10], [40], [60], [2], [10], [15], [5], [20], [40]]))
        rows = {r["id"]: r for r in bench.measurement_rows("runtime", "contracts",
                                                     dict.fromkeys(bench.LANGUAGES, {}), times)}
        self.assertEqual(rows["runtime/contracts/requires"]["levy_over_c"], 4)
        self.assertEqual(rows["runtime/contracts/full"]["levy_over_rust"], 1.5)
        self.assertEqual(rows["runtime/contracts/c/requires"]["vs_off_pct"], 400)
        self.assertEqual(rows["runtime/contracts/rust/full"]["vs_off_pct"], 700)

    def test_selected_references_without_levy(self):
        keys = list(bench.variants(["rust", "c"], bench.MODES, "pool"))
        self.assertEqual(keys, [("rust", None), ("c", None)])
        rows = list(bench.measurement_rows("runtime", "pool", {"rust": {}, "c": {}},
                                           {keys[0]: [500000], keys[1]: [1000000]}))
        with patch.object(bench.sys, "stdout", io.StringIO()) as output:
            bench.print_comparison(rows)
            self.assertNotIn("Levy", output.getvalue())
            self.assertEqual(output.getvalue().splitlines()[-1].split(), ["pool", "-", "2.00", "1.00"])

    def test_report_and_comparison(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            before, after = root / "before.json", root / "after.json"
            argv = ["bench.py", "check", "--case", "hello", "--contracts", "all", "--quick"]
            meta = dict.fromkeys(["revision", "cpu", "platform", "cc", "rustc", "python", "runner_sha256"], "test")
            with patch.object(bench, "OUT", root), patch.dict(bench.os.environ), \
                    patch.object(bench, "release_compiler", return_value="levyc"), \
                    patch.object(bench, "metadata", return_value=meta), \
                    patch.object(bench, "compiler_time", side_effect=[10, 15, 20, 20, 30, 40]), \
                    patch.object(bench.sys, "stdout", io.StringIO()):
                with patch.object(bench.sys, "argv", argv + ["--output", str(before)]):
                    bench.main()
                with patch.object(bench.sys, "argv", argv + ["--baseline", str(before), "--output", str(after)]):
                    bench.main()
            report = json.loads(after.read_text())
            self.assertEqual((report["samples"], report["warmups"]), (1, 0))
            rows = report["results"]
            self.assertEqual([r["id"] for r in rows], [f"check/hello/{m}" for m in bench.MODES])
            self.assertEqual([r["change_pct"] for r in rows], [100, 100, 100])
            self.assertEqual([r.get("vs_off_pct") for r in rows], [None, 50, 100])


if __name__ == "__main__":
    unittest.main()
