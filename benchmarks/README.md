# Levy benchmarks

From the repository root, with Python 3.9+, Cargo, `rustc` and a POSIX C11 toolchain
(`cc`, GCC or Clang, pthreads and `clock_gettime`):

```sh
python3 tools/bench.py --quick                     # smoke test
python3 tools/bench.py                             # both suites, release defaults
python3 tools/bench.py compiler                    # check and native build
python3 tools/bench.py check --case functions --functions 512
python3 tools/bench.py runtime                     # Levy, C and Rust side by side
python3 tools/bench.py runtime --languages levy c   # choose a subset
python3 tools/bench.py runtime --contracts all
python3 tools/bench.py runtime --case arithmetic --case contracts --contracts all --samples 15
```

Runtime cases default to `--languages levy c rust`. `--languages levy` runs
the original suite. Compiler phases always measure Levy. A runtime run with
only C and/or Rust skips the Cargo build. Otherwise the harness builds the
release compiler once with Cargo before measuring.
`--levyc /path/to/levyc` selects an existing binary. Both choices use `std/`
and `runtime/` from this checkout. `--list` shows the available cases.
Defaults: `--contracts requires --warmups 1 --samples 7`. `--quick` uses
one sample and zero warmups; use it for correctness checks only.

## Timing boundaries

| Phase | What the clock includes |
| --- | --- |
| `check` | A fresh `levyc check --release` process, from launch through C generation in memory. |
| `build` | A fresh `levyc build --release` process, including C compilation of the program and runtime, linking and writing the executable. The harness runs each output and checks stdout **after** stopping the clock. |
| `runtime` | One call to an exported function with a runtime seed and iteration count. The clock includes the export wrapper, workload and checksum computation. |

For Levy runtime cases, `levyc check --release --emit-c --header ...` generates
the code once per case and mode. The harness builds the program and the
[C host](driver.c) as separate translation units at `-O2` without LTO.
Every sample launches a fresh process. The host reads the inputs from argv,
calls `levy_init`, measures `levy_bench` with `CLOCK_MONOTONIC`, calls
`levy_exit`, then prints elapsed nanoseconds and the result. The Python
runner checks every result, including warmups, against a fixed checksum.
Process startup, initialization, teardown and printing are outside this timer.
For the queue case, spawning and joining the worker are part of the workload.

## Comparing languages

The [C and Rust implementations](reference/) export the same `levy_bench`
signature to the same timing host. Their init and exit hooks are empty.
Levy-generated C and handwritten C use the same compiler at `-O2` with
strict C11 warnings. `rustc` builds a static library with `-Copt-level=2`
and `-Cpanic=abort` using only the standard library. Each implementation
gets the same count, seed, warmups, sample count and expected checksum.
The runner rotates the first implementation each round.

The final table shows median **nanoseconds per unit** (lower is faster).
`Levy/C` and `Levy/Rust` divide Levy's median time by the respective median:
2.00 means Levy took twice as long; 0.50 means it took half as long. JSON
includes `language`, `contracts`, and, for Levy, `levy_over_c` and
`levy_over_rust` when those references were measured. Levy retains its
original result IDs for comparison with earlier reports.

Only `contracts` changes the C and Rust implementations by mode. Ordinary
assertions mirror Levy's parameter refinement and precondition in `requires`,
adding result, postcondition and local refinement checks in `full`. For other
cases each C and Rust reference runs once per round, and its median appears
beside every selected Levy mode. Its JSON `contracts` field is `null`.

These comparisons include implementation differences. All three sorts use
the same heapsort. All queues are unbounded FIFOs with one producer, one
consumer, a mutex and a condition variable. C and Rust store integers in
the queue; Levy's general queue copies each payload into allocated storage.
The reference pools use checked generational handles and a free list, with
out-of-line operations to keep the single live slot from being optimized
away. Formatting uses `snprintf` in C and `write!` into a Rust `String`.
Allocators, representation, inlining and bounds checks vary by language.

## Workloads

Compiler inputs are the hello example, the `m16_arr` standard library fixture,
a generated program calling 256 distinct functions (`--functions N`), and a
program instantiating 64 const-generic fixed array lengths. The generated
programs must print the sum of the integers from 1 to the case size. Reported
source sizes count the entry file; imported modules also contribute to timing.

| Runtime case | Work per sample | Unit |
| --- | ---: | --- |
| `arithmetic` | 3,000,000 integer recurrence steps | step |
| `contracts` | Same recurrence with refined parameters, return and assignment plus `requires`/`ensures` | step |
| `arrays` | 1,000,000 indexed histogram updates through a slice of a fixed array | update |
| `growth` | 500,000 pushes to a growable array, then 500,000 pops | push + pop |
| `results` | 2,000,000 lookups with optional, error propagation and pattern matching | lookup |
| `pool` | 500,000 generational slot allocations, indexed mutations, reads and frees | allocation + free |
| `queue` | 50,000 FIFO transfers between two threads | message |
| `sort` | Generate and sort 100,000 integers using `std::arr::sort` and a closure | element |
| `format` | Append 120,000 decimal records to a growable byte buffer and scan the bytes | record |

`ns/unit` divides the median time for the entire workload by the unit count.
It includes setup inside the timed function and any final scans. For example,
the sort result includes number generation and a weighted sum over sorted
elements. It cannot be interpreted as the cost of an individual comparison.

## Compare revisions

Compare against the [three-language runtime baseline](baselines/m0-m16-runtime.json):

```sh
python3 tools/bench.py runtime --contracts all --baseline benchmarks/baselines/m0-m16-runtime.json
```

Recorded at `02daaea` on Linux x86-64, AMD EPYC 7763, GCC 13.3.0 and Rust
1.101.0. Median ns/unit for the release default (`requires`), seven measured
samples after one warmup:

| Case | Levy | C | Rust | Levy/C | Levy/Rust |
| --- | ---: | ---: | ---: | ---: | ---: |
| Arithmetic | 9.77 | 4.09 | 4.11 | 2.39 | 2.37 |
| Contracts | 9.95 | 4.11 | 4.56 | 2.42 | 2.18 |
| Arrays | 4.56 | 4.46 | 4.73 | 1.02 | 0.96 |
| Growth | 36.87 | 6.52 | 7.55 | 5.65 | 4.89 |
| Results | 32.14 | 0.67 | 0.78 | 48.09 | 41.37 |
| Pool | 29.09 | 8.90 | 11.72 | 3.27 | 2.48 |
| Queue | 274.81 | 95.16 | 1,247.86 | 2.89 | 0.22 |
| Sort | 384.39 | 74.49 | 101.82 | 5.16 | 3.78 |
| Format | 102.43 | 69.79 | 37.10 | 1.47 | 2.76 |

Queue timing was especially variable: Levy's median was 13.74 ms with a
6.62 ms MAD. Repeat it on your target system before drawing conclusions
about thread performance. Ratios use unrounded timings.

Compare Levy alone against the [original M0–M16 baseline](baselines/m0-m16.json):

```sh
python3 tools/bench.py --languages levy --contracts all --baseline benchmarks/baselines/m0-m16.json
```

This run used the harness at `67c49bb`, with the compiler, runtime and
standard library unchanged from `19d0da7`. The machine was a Linux x86-64
host with an AMD EPYC 7763 and GCC 13.3.0. Each median uses seven samples
after one warmup. Here are the `requires` results in milliseconds:

| Compiler workload | Check | Build |
| --- | ---: | ---: |
| Hello | 7.29 | 664.91 |
| Standard library fixture | 1,055.13 | 2,456.23 |
| 256 functions | 837.57 | 2,870.40 |
| 64 const-generic instantiations | 350.40 | 1,606.37 |

The annotated recurrence took 28.24 ms with `off`, 28.93 ms with
`requires` and 32.55 ms with `full`. The `requires` difference is comparable
to the observed MAD (0.64 ms). The unannotated control ranged from 28.18 to
28.54 ms across the three modes. These figures describe this workload and host.

For changes on another machine, collect a local baseline first:

```sh
python3 tools/bench.py --output target/bench/before.json
# After making a change, run the same workloads on the same machine:
python3 tools/bench.py --baseline target/bench/before.json --output target/bench/after.json
```

Reports default to timestamped JSON files in `target/bench/`. They include
raw samples in nanoseconds, median, median absolute deviation (MAD), min/max,
workload fingerprints, compiler binary hash, Git revision, CPU and toolchain.
The harness retains all measured samples. `vs base` expresses the change in
median time: **negative is faster**. Missing and modified cases are marked
`new` and `changed`. Differences in toolchains or host metadata produce warnings.

`--contracts all` rotates the starting mode every round and reports `vs off`
for the same case. Use `arithmetic` as a control for `contracts`. Compiler
optimizations can remove redundant predicates. Repeat measurements on an
otherwise idle machine; small changes relative to MAD and scheduling noise,
especially for `queue`, need more samples.

## Verification and extension

```sh
python3 -B tools/test_bench.py
python3 tools/bench.py --sanitize --contracts all
```

Sanitizer validation builds and runs generated and handwritten C with **both**
GCC and Clang, strict C11 warnings as errors, ASan and UBSan. Rust uses stable
`rustc` with overflow checks and debug assertions enabled; this does not
instrument Rust with ASan/UBSan. This mode produces
no timing report. Each subprocess has a 120-second timeout. A failed build,
timeout, nonzero exit or incorrect output stops the run.

To add a runtime case, create `benchmarks/<name>.levy` with
`export "levy_bench" fn bench(n: i64, seed: i64) -> i64` and register its
count, independently computed checksum (seed 17) and unit in `KERNELS` in
`tools/bench.py`. Add `reference/<name>.c` and `reference/<name>.rs` with
the matching ABI and workload. Make the return value depend on the work and keep I/O
outside the function. For a compiler case, add source and expected stdout
bytes to `compiler_inputs()`.
