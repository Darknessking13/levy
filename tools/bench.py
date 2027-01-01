#!/usr/bin/env python3
"""Measure Levy compiler and generated-program performance. See benchmarks/README.md."""

import argparse
import hashlib
import json
import math
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from functools import partial
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BENCH = ROOT / "benchmarks"
REFERENCE = BENCH / "reference"
OUT = ROOT / "target" / "bench"
MODES = ("off", "requires", "full")
LANGUAGES = ("levy", "c", "rust")
CFLAGS = ("-std=c11", "-Wall", "-Wextra", "-Werror")
SANITIZE = ("-O1", "-fsanitize=address,undefined", "-fno-sanitize-recover=all")
SEED = 17
# Iterations, independently calculated checksum, unit of work.
KERNELS = {
    "arithmetic": (3_000_000, 1_403_332_638, "step"),
    "contracts": (3_000_000, 1_403_332_638, "step"),
    "arrays": (1_000_000, 2_200_793_590_824_550_760, "update"),
    "growth": (500_000, 62_229_533_667_930, "push+pop"),
    "results": (2_000_000, 1_600_026_000_000, "lookup"),
    "pool": (500_000, 2_125_140_250_000, "alloc+free"),
    "queue": (50_000, 41_687_917_075_000, "message"),
    "sort": (100_000, 333_456_268_158_126, "element"),
    "format": (120_000, 38_394_528_784_049, "record"),
}


def compiler_inputs(functions=256):
    """Each case is a standalone source and the stdout required of every build."""
    cases = {
        "hello": ((ROOT / "examples/01_hello.levy").read_bytes(), b"hello, Levy v1!\n"),
        "stdlib": ((ROOT / "tests/run/m16_arr/input.levy").read_bytes(),
                   (ROOT / "tests/run/m16_arr/expected.stdout").read_bytes()),
    }
    for name, count in [("functions", functions), ("generics", 64)]:
        indexes = range(1, count + 1)
        if name == "functions":
            defs = [f"fn add{i}(x: i64) -> i64 {{ return x + {i}; }}" for i in indexes]
            calls = [f"    x = add{i}(x);" for i in indexes]
        else:
            defs = ["fn end[const N: usize](v: i64) -> i64 {",
                    "    let a: [i64; N] = [v; N];", "    return a[N - 1];", "}"]
            calls = [f"    x += end.[const {i}]({i});" for i in indexes]
        lines = ["import std::io;", *defs, "fn main() {", "    var x: i64 = 0;",
                 *calls, "    io::println(str(x));", "}", ""]
        cases[name] = ("\n".join(lines).encode(), f"{sum(indexes)}\n".encode())
    return cases


def run(args):
    # No shell, and a stuck queue or compiler can't hang the whole suite.
    proc = subprocess.run(args, cwd=ROOT, capture_output=True, timeout=120)
    if proc.returncode:
        raise RuntimeError(f"{' '.join(map(str, args))} exited {proc.returncode}:\n"
                           + proc.stderr.decode(errors="replace"))
    return proc.stdout


def release_compiler():
    output = run(["cargo", "build", "--locked", "--release", "-p", "levyc",
                  "--message-format=json-render-diagnostics"])
    for line in output.splitlines():
        item = json.loads(line)
        if item.get("executable") and item["target"]["name"] == "levyc":
            return Path(item["executable"])
    raise RuntimeError("Cargo did not report the levyc executable")


def native_program(cc, flags, folder, compile_args, kernel):
    """Build a timed export or an ordinary executable for sanitizer validation."""
    c = folder / "program.c"
    exe = folder / "program"
    extra = ["--header", folder / "bench.h"] if kernel else []
    c.write_bytes(run([*compile_args, "--emit-c", *extra]))
    driver = ["-DLEVY_NO_MAIN", "-I", folder, BENCH / "driver.c"] if kernel else []
    run([cc, *CFLAGS, *flags, "-I", "runtime",
         c, *driver, "runtime/levy_rt.c", "runtime/levy_contract.c", "-pthread", "-lm", "-o", exe])
    return exe


def reference_program(folder, source, mode, cc, sanitize):
    """Use the same driver and the same out-of-line ABI for every language."""
    exe = folder / "program"
    cmd = [cc, *CFLAGS, "-I", REFERENCE, BENCH / "driver.c"]
    if source.suffix == ".c":
        if mode:
            cmd.append(f"-DCONTRACTS={MODES.index(mode)}")
        cmd.extend(SANITIZE if sanitize else ["-O2"])
        cmd.append(source)
    else:
        lib = folder / "kernel.a"
        rust = ["rustc", "--edition=2021", "--crate-type=staticlib", "-Dwarnings",
                "-Copt-level=2", "-Cpanic=abort"]
        if mode:
            rust.extend(["--cfg", f'contracts="{mode}"'])
        if sanitize:
            rust.extend(["-Coverflow-checks=yes", "-Cdebug-assertions=yes"])
        run([*rust, source, "-o", lib])
        cmd.extend(["-O2", lib, "-ldl"])
    run([*cmd, "-pthread", "-lm", "-o", exe])
    if source.suffix == ".rs":
        lib.unlink()  # Each archive includes a copy of the Rust standard library.
    return exe


def validate(exe, expected):
    got = run([exe])
    if got != expected:
        raise ValueError(f"{exe}: expected {expected!r}, got {got!r}")


def kernel_time(exe, name):
    n, expected, _ = KERNELS[name]
    elapsed, checksum = map(int, run([exe, str(n), str(SEED)]).split())
    if checksum != expected or elapsed <= 0:
        raise ValueError(f"{exe} ({name}): expected checksum {expected}, got {checksum} in {elapsed} ns")
    return elapsed


def compiler_time(command, exe, expected):
    if exe:
        exe.unlink(missing_ok=True)
    start = time.perf_counter_ns()
    run(command)
    elapsed = time.perf_counter_ns() - start
    if exe:
        validate(exe, expected)
    return elapsed


def samples_by_mode(tasks, warmups, samples):
    # Rotate the first mode each round to spread ordering effects across modes.
    modes = list(tasks)
    timings = {mode: [] for mode in modes}
    for i in range(warmups + samples):
        for mode in modes:
            ns = tasks[mode]()
            if i >= warmups:
                timings[mode].append(ns)
        modes = modes[1:] + modes[:1]
    return timings


def summarize(samples):
    median = statistics.median(samples)
    mad = statistics.median(abs(ns - median) for ns in samples)
    return {"samples_ns": samples, "median_ns": median, "mad_ns": mad,
            "min_ns": min(samples), "max_ns": max(samples)}


def compare(row, baseline):
    old = baseline.get(row["id"])
    if old is None:
        row["comparison"] = "new"
        return "new"
    if old["workload"] != row["workload"]:
        row["comparison"] = "changed"
        return "changed"
    row["comparison"] = "matched"
    row["change_pct"] = 100 * (row["median_ns"] / old["median_ns"] - 1)
    return f'{row["change_pct"]:+.1f}%'


def load_baseline(path):
    report = json.loads(path.read_text())
    try:
        if report["schema"] != 1 or not isinstance(report["environment"], dict):
            raise ValueError(f"unsupported baseline format: {path}")
        rows = {}
        for row in report["results"]:
            median = row["median_ns"]
            if not math.isfinite(median) or median <= 0 or not isinstance(row["workload"], dict):
                raise ValueError(f"invalid measurement in {path}")
            rows[row["id"]] = row
        return report["environment"], rows
    except (KeyError, TypeError) as exc:
        raise ValueError(f"invalid baseline report: {path}") from exc


def metadata(compiler, cc):
    def version(*cmd):
        try:
            return run(cmd).decode().strip().splitlines()[0]
        except (OSError, RuntimeError, IndexError):
            return "unknown"

    cpu = platform.processor() or platform.machine()
    if Path("/proc/cpuinfo").exists():
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu = line.partition(":")[2].strip()
                break
    compiler_path = compiler.relative_to(ROOT) if compiler and compiler.is_relative_to(ROOT) else compiler
    return {
        "utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(), "cpu": cpu,
        "revision": version("git", "describe", "--always", "--dirty", "--abbrev=12"),
        "levyc": str(compiler_path) if compiler else None,
        "levyc_sha256": hashlib.sha256(compiler.read_bytes()).hexdigest() if compiler else None,
        "runner_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "python": platform.python_version(),
        "rustc": version("rustc", "--version"), "cc": version(cc, "--version"),
    }


def fingerprint(source, kernel, reference=False):
    workload = {"source_sha256": hashlib.sha256(source).hexdigest(),
                "source_bytes": len(source), "lines": len(source.splitlines())}
    if kernel:
        n, checksum, unit = KERNELS[kernel]
        workload.update(iterations=n, seed=SEED, checksum=checksum, unit=unit,
                        driver_sha256=hashlib.sha256((BENCH / "driver.c").read_bytes()).hexdigest())
    if reference:
        workload["header_sha256"] = hashlib.sha256((REFERENCE / "bench.h").read_bytes()).hexdigest()
    return workload


def variants(languages, modes, name):
    # Only the contracts kernel has mode-dependent reference implementations.
    for language in languages:
        if language == "levy" or name == "contracts":
            for mode in modes:
                yield language, mode
        else:
            yield language, None


def measurement_rows(phase, name, workloads, timings):
    for (language, mode), samples in timings.items():
        # Preserve the original Levy IDs and workload fingerprints for saved reports.
        suffix = mode if language == "levy" else language + (f"/{mode}" if mode else "")
        row = {"id": f"{phase}/{name}/{suffix}", "language": language, "contracts": mode,
               "workload": workloads[language], **summarize(samples)}
        if mode != "off" and (language, "off") in timings:
            row["vs_off_pct"] = 100 * (row["median_ns"] / statistics.median(timings[language, "off"]) - 1)
        if phase == "runtime":
            row["ns_per_unit"] = row["median_ns"] / KERNELS[name][0]
            if language == "levy":
                for other in ("c", "rust"):
                    reference = timings.get((other, mode if name == "contracts" else None))
                    if reference:
                        row[f"levy_over_{other}"] = row["median_ns"] / statistics.median(reference)
        yield row


def measure(args, compiler, cc, temp, phase, name, source, expected):
    kernel = phase == "runtime"
    path = temp / f"{name}.levy"
    path.write_bytes(source)
    workloads = {"levy": fingerprint(source, name if kernel else None)}
    tasks = {}
    for language, mode in variants(args.languages if kernel else ["levy"], args.modes, name):
        folder = temp / f"{phase}-{name}-{language}-{mode or 'default'}"
        folder.mkdir()
        key = (language, mode)
        if language != "levy":
            ref = REFERENCE / (name + (".c" if language == "c" else ".rs"))
            workloads[language] = fingerprint(ref.read_bytes(), name, reference=True)
            if args.sanitize:
                tools = ["gcc", "clang"] if language == "c" else [cc]
                for tool in tools:
                    kernel_time(reference_program(folder, ref, mode, tool, True), name)
                checks = "GCC + Clang ASan/UBSan" if language == "c" else "Rust overflow checks + debug assertions"
                print(f"{name}/{language}/{mode or 'default'}: {checks} passed", flush=True)
            else:
                exe = reference_program(folder, ref, mode, cc, False)
                tasks[key] = partial(kernel_time, exe, name)
            continue
        flags = [path, "--release", f"--contracts={mode}"]
        check = [compiler, "check", *flags]
        if args.sanitize:
            for tool in ["gcc", "clang"]:
                exe = native_program(tool, SANITIZE, folder, check, kernel)
                if kernel:
                    kernel_time(exe, name)
                else:
                    validate(exe, expected)
            print(f"{name}/levy/{mode}: GCC + Clang ASan/UBSan passed", flush=True)
        elif kernel:
            exe = native_program(cc, ["-O2"], folder, check, True)
            tasks[key] = partial(kernel_time, exe, name)
        elif phase == "build":
            exe = folder / "program"
            cmd = [compiler, "build", *flags, "-o", exe]
            tasks[key] = partial(compiler_time, cmd, exe, expected)
        else:
            tasks[key] = partial(compiler_time, check, None, None)
    if args.sanitize:
        return
    timings = samples_by_mode(tasks, args.warmups, args.samples)
    yield from measurement_rows(phase, name, workloads, timings)


def print_comparison(rows):
    runtime = [r for r in rows if r["id"].startswith("runtime/")]
    languages = [lang for lang in LANGUAGES if any(r["language"] == lang for r in runtime)]
    if len(languages) < 2:
        return
    references = languages[1:] if "levy" in languages else []
    headings = [lang.title() for lang in languages] + [f"Levy/{lang.title()}" for lang in references]
    print("\nRuntime medians (ns/unit)." + (" Time ratio > 1 means Levy took longer." if references else ""))
    print(f"{'case':13} {'mode':9} " + " ".join(f"{s:>10}" for s in headings))
    for name in KERNELS:
        case = {(r["language"], r["contracts"]): r for r in runtime if r["id"].split('/')[1] == name}
        if not case:
            continue
        modes = list(dict.fromkeys(m for _, m in case if m)) or [None]
        for mode in modes:
            levy = case.get(("levy", mode), {})
            values = [case[lang, mode if (lang, mode) in case else None]["ns_per_unit"] for lang in languages]
            values.extend(levy[f"levy_over_{lang}"] for lang in references)
            cells = [f"{v:10.2f}" for v in values]
            print(f"{name:13} {mode or '-':9} " + " ".join(cells))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("suite", nargs="?", default="all", choices=["all", "compiler", "check", "build", "runtime"])
    p.add_argument("--case", action="append", help="exact workload name; repeat to select several")
    p.add_argument("--functions", type=int, default=256, help="function count in the functions workload (default 256)")
    p.add_argument("--list", action="store_true", help="list selected workloads and exit")
    p.add_argument("--contracts", choices=[*MODES, "all"], default="requires")
    p.add_argument("--languages", nargs="+", choices=LANGUAGES, default=LANGUAGES,
                   help="runtime implementations (default: levy c rust); compiler phases always use Levy")
    p.add_argument("--samples", type=int, default=7)
    p.add_argument("--warmups", type=int, default=1)
    p.add_argument("--quick", action="store_true", help="one sample, no warmups (smoke test)")
    p.add_argument("--sanitize", action="store_true", help="validate C with GCC/Clang sanitizers and Rust with extra checks")
    p.add_argument("--levyc", type=Path, help="use this executable instead of building levyc in release mode")
    p.add_argument("--output", type=Path, help="write JSON here (default: target/bench/<timestamp>.json)")
    p.add_argument("--baseline", type=Path, help="compare medians against a previous JSON report")
    args = p.parse_args()
    if args.samples < 1 or args.warmups < 0 or args.functions < 1:
        p.error("samples and functions must be positive and warmups nonnegative")
    if args.sanitize and (args.output or args.baseline or args.quick):
        p.error("--sanitize is validation only; omit --output, --baseline and --quick")
    if args.quick:
        args.samples, args.warmups = 1, 0
    args.modes = MODES if args.contracts == "all" else [args.contracts]
    args.languages = list(dict.fromkeys(args.languages))
    cases = compiler_inputs(args.functions)
    phases = {"all": ["check", "build", "runtime"], "compiler": ["check", "build"]}.get(args.suite, [args.suite])
    if args.sanitize and "build" in phases:
        phases = [phase for phase in phases if phase != "check"]
    selected = [(phase, name) for phase in phases for name in (KERNELS if phase == "runtime" else cases)
                if not args.case or name in args.case]
    missing = set(args.case or []) - {name for _, name in selected}
    if missing:
        p.error(f"unknown case(s) for {args.suite}: {', '.join(sorted(missing))}; see --list")
    if args.list:
        for phase, name in selected:
            print(f"{phase}/{name}")
        return

    OUT.mkdir(parents=True, exist_ok=True)
    output = args.output or OUT / datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ.json")
    baseline = {}
    if args.baseline:
        if args.baseline.resolve() == output.resolve():
            p.error("baseline and output must be different files")
        old_env, baseline = load_baseline(args.baseline)
    os.environ["LEVY_STD_DIR"] = str(ROOT / "std")
    os.environ["LEVY_RUNTIME_DIR"] = str(ROOT / "runtime")
    compiler = None
    if "levy" in args.languages or any(phase != "runtime" for phase, _ in selected):
        compiler = args.levyc.resolve() if args.levyc else release_compiler()
    cc = next((c for c in ["cc", "gcc", "clang"] if shutil.which(c)), "cc")
    meta = metadata(compiler, cc)
    report = {"schema": 1, "environment": meta, "warmups": args.warmups, "samples": args.samples,
              "functions": args.functions, "contracts": args.contracts, "runtime_languages": args.languages,
              "baseline": str(args.baseline) if args.baseline else None, "results": []}
    if args.baseline:
        for key in ["cpu", "platform", "cc", "rustc", "python", "runner_sha256"]:
            if old_env.get(key) != meta[key]:
                print(f"warning: {key} differs from baseline", file=sys.stderr)
    if not args.sanitize:
        print(f"{meta['revision']} | {meta['cpu']} | {args.samples} samples, {args.warmups} warmups")
        print(f"{'phase/case/implementation':38} {'median ms':>10} {'MAD ms':>9} {'ns/unit':>10} "
              f"{'vs off':>9} {'vs base':>9}", flush=True)
    with tempfile.TemporaryDirectory(dir=OUT) as work:
        for phase, name in selected:
            if phase == "runtime":
                source, expected = (BENCH / f"{name}.levy").read_bytes(), None
            else:
                source, expected = cases[name]
            for row in measure(args, compiler, cc, Path(work), phase, name, source, expected):
                delta = compare(row, baseline) if args.baseline else "-"
                unit = f"{row['ns_per_unit']:.2f}" if phase == "runtime" else "-"
                vs_off = f"{row['vs_off_pct']:+.1f}%" if "vs_off_pct" in row else "-"
                label = row["id"]
                if phase == "runtime" and row["language"] == "levy":
                    label = f"runtime/{name}/levy/{row['contracts']}"
                print(f"{label:38} {row['median_ns']/1e6:10.3f} {row['mad_ns']/1e6:9.3f} "
                      f"{unit:>10} {vs_off:>9} {delta:>9}", flush=True)
                report["results"].append(row)
    if not args.sanitize:
        print_comparison(report["results"])
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps(report, indent=2) + "\n")
        print(f"Report: {output}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
        sys.exit(f"benchmark failed: {error}")
