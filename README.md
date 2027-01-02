<p align="center">
  <img src="docs/assets/levy-banner.svg" alt="Levy v1 compiler" width="100%">
</p>

<p align="center">
  <img src="docs/assets/badge-rust.svg" alt="Compiler: Rust">
  <img src="docs/assets/badge-c11.svg" alt="Target: C11">
  <img src="docs/assets/badge-stdlib.svg" alt="Standard library: 5 pure-Levy projects">
  <img src="docs/assets/badge-tests.svg" alt="Tests: Testy + ASan/UBSan">
  <img src="docs/assets/badge-milestones.svg" alt="Milestones: M0-M20">
</p>

<p align="center">
  <strong>A systems language with contracts, pools, threads, closures, generics and a pure-Levy standard library — compiled by Rust to portable C11.</strong>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#why-levy">Why Levy</a> ·
  <a href="#standard-library">Standard library</a> ·
  <a href="#testing-with-stdtesty">Testing</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="spec/LEVY_SPEC.md">Spec</a>
</p>

Levy is an integrated v1 compiler (milestones M0–M20) targeting readable,
portable C11. Programs are checked for ownership, bounds, contracts and
refinements, then lowered to C and built with your local C toolchain. The
compiler ships with the self-hosted `std::testy` testing framework, five
standard-library projects and a release workflow for prebuilt compiler archives.

See [progress](docs/PROGRESS.md) for coverage and known limitations, and
[the language spec](spec/LEVY_SPEC.md) for the normative reference.

<img src="docs/assets/divider.svg" alt="" width="100%">

## Why Levy

- **Contracts and refinements built in** — `requires`, `ensures`, `assert`,
  loop invariants and constrained types, checked in debug by default and
  selectively in release (`off` / `requires` / `full`).
- **Memory and ownership you can see** — slices, fixed arrays, growable
  buffers, data-stack arenas, copy/borrow rules and compile-time diagnostics.
- **Concurrency as a first-class primitive** — `thread fn`, `spawn`,
  `spawn_contained`, `Queue[T]`, `Sender[T]`/`Receiver[T]` and race-free
  mutable-global snapshots.
- **Generics and closures without a runtime** — monomorphized generic
  functions, const generics, compile-time closures with capture references and
  generic higher-order helpers.
- **Pool and handle safety** — generational `Pool[T]` / `T@` handles with
  stale-handle detection.
- **C interop** — `extern fn`, `extern struct`, `export fn`, `--header` and
  automatic `levy_init` / `levy_exit` hooks.
- **A real standard library in Levy itself** — `std::arr`, `std::io`,
  `std::str`, `std::thread` and `std::testy`, built as independent projects
  with manifests, local tests and public re-exports.
- **A testing framework with superpowers** — rich diffs, contained trap
  assertions, deterministic property testing with shrinking, snapshots,
  tables, matrices, parallel worker collection, and Tree/Compact/Verbose/Quiet/
  TAP v13/NDJSON/JUnit reports.

## Quick start

Requirements: Rust/Cargo, a C11 compiler (`tcc`, `cc`, `gcc` or `clang`) and
Python 3.9+ for benchmarks and helper tools.

```sh
git clone https://github.com/Darknessking13/levy.git
cd levy

cargo build --release -p levyc
./target/release/levyc check examples/01_hello.levy
./target/release/levyc run examples/01_hello.levy
./target/release/levyc build examples/01_hello.levy -o hello --release
```

Create a new project and run it:

```sh
./target/release/levyc init demo
cd demo
../target/release/levyc check
../target/release/levyc run --contracts=full
../target/release/levyc build --release
```

<img src="docs/assets/divider.svg" alt="" width="100%">

## How it compiles

<p align="center">
  <img src="docs/assets/levy-pipeline.svg" alt="Levy compilation pipeline: source to Rust compiler to C11 to native binary" width="100%">
</p>

```sh
levyc init [directory] [--name NAME] [--lib]
levyc check [file.levy|directory|levy.toml]
levyc build [file.levy|directory|levy.toml] [-o <out>] [--header <file>]
levyc run [file.levy|directory|levy.toml]
levyc test [file.levy|directory|levy.toml] [-p|--package NAME]
levyc --explain E0302
```

Common options: `--root <dir>`, `--release` or `--profile debug|release`, and
`--contracts=off|requires|full`. Debug dumps (after the subcommand and input):
`--emit-tokens`, `--emit-token-spans`, `--emit-ast`, `--emit-ir`, `--emit-c`.
Debug defaults to `full` contracts at `-O0`; release defaults to `requires` at
`-O2`. `--contracts=prove` is rejected in v1 with E0809.

## Projects

`levyc init demo` creates a `levy.toml` and `src/main.levy`; `--lib` creates
`src/lib.levy`. Inside a project or subdirectory, run `levyc check`,
`levyc run` or `levyc build`. Dependencies are local path dependencies with
public re-exports; the compiler resolves manifests and roots from the package
tree. Try the [example project](examples/project/levy.toml) and its local
library:

```sh
./target/release/levyc run examples/project
./target/release/levyc build examples/project --release
./examples/project/build/release/greeting
```

Each package can hold executable tests under `tests/`. `levyc test` discovers
`tests/**/*.levy` recursively, compiles each file against the package's
dependencies and runs it with the package root as its working directory. A
monorepo root `levy.toml` can list packages with `[workspace] members =
["packages/*"]`; `levyc test` at the root runs every member and `-p NAME`
selects one. Failures continue through the remaining tests and the summary
reports the totals.

See [Projects and modules](docs/PROJECTS.md) for profiles, configuration
precedence, library builds, local dependencies, workspaces, `levyc test` and
public re-exports.

<img src="docs/assets/divider.svg" alt="" width="100%">

## Standard library

The [standard library](std/README.md) has five independent library projects.
Each has its own `levy.toml`, `src/lib.levy` and `tests/`; consuming programs
still use `import std::<name>;`.

| Module | What it provides | Local tests |
| --- | --- | --- |
| [`std::arr`](std/arr/src/lib.levy) | `swap`, `find`, `filter`, `map`, `fold`, in-place `sort` with closures | [sort.levy](std/arr/tests/sort.levy) · [testy.levy](std/arr/tests/testy.levy) |
| [`std::io`](std/io/src/lib.levy) | `print`/`println`/`eprintln`, file read/write/append, `read_line`, `IoErr` | [console.levy](std/io/tests/console.levy) · [testy.levy](std/io/tests/testy.levy) |
| [`std::str`](std/str/src/lib.levy) | byte slicing, `trim`, search, split/words, UTF-8 validation, `parse_i64`/`parse_f64` | [text.levy](std/str/tests/text.levy) · [testy.levy](std/str/tests/testy.levy) |
| [`std::thread`](std/thread/src/lib.levy) | `hardware_threads`, `sleep_ms` | [hardware.levy](std/thread/tests/hardware.levy) · [testy.levy](std/thread/tests/testy.levy) |
| [`std::testy`](std/testy/src/lib.levy) | Suites, assertions, diffs, traps, properties, snapshots, tables/matrices and reports | [core](std/testy/tests/core.levy) · [assertions](std/testy/tests/assertions.levy) · [properties](std/testy/tests/properties.levy) · [traps](std/testy/tests/traps.levy) · [formatting](std/testy/tests/formatting.levy) |

Build or test a library project directly:

```sh
./target/release/levyc check std/io
./target/release/levyc build std/io --release
./target/release/levyc run std/str/tests/testy.levy --contracts=full
./target/release/levyc test std/str --contracts=full
```

Set `LEVY_STD_DIR` to override the standard-library directory (for example in
a relocated compiler checkout). See [std/README.md](std/README.md) and the
[full Testy design](std/testy/DESIGN.md).

## Testing with `std::testy`

Test programs are ordinary executable `.levy` files under `tests/`.
`levyc test` compiles and runs each of them:

```levy
import std::testy;
import std::str;

fn main() {
    testy::run_and_exit(testy::plain_config(), |r| {
        testy::test_try(r, "parse a number", |t| {
            let n = testy::require_ok(t, str::parse_i64("42"))?;
            testy::expect_eq(t, n, 42);
            return Ok(());
        });
    });
}
```

`expect_*` records a failure and continues; `require_*?` stops the case and
runs deferred cleanup. `default_config()` uses ANSI Tree output,
`plain_config()` disables color, and `ci_config(title)` selects TAP v13.
Reports also include Compact, Verbose, Quiet, NDJSON (`OutputFormat.Jsonl`),
JUnit XML (`junit_path`) and JSONL logs (`jsonl_path`).

<p align="center">
  <img src="docs/assets/testy-preview.svg" alt="Example std::testy report with nested suites, trap and property badges" width="92%">
</p>

Beyond assertions, `std::testy` supports nested suites, tagged/filtered tests,
fixtures, repeat, skip/todo/xfail, table-driven and 2D matrix tests, contained
`spawn_contained` trap and contract-blame assertions, deterministic property
generators with automatic shrinking, snapshot update mode and worker outcome
collection. Soft and hard assertions cover booleans, structural equality and
ordering, IEEE-754 approximation, strings/bytes with caret/LCS/hex diffs,
slices, optionals, error unions and pool handles.

Run the repository checks:

```sh
cargo test --workspace --locked --offline
cargo test --locked --offline -p levyc --test m20
./tools/run_tests.sh
```

`m20` builds every standard-library project in debug and release and exercises
`std::testy`. `m21` covers workspaces and `levyc test`. The test workflow also
covers GCC and Clang with ASan/UBSan.

<img src="docs/assets/divider.svg" alt="" width="100%">

## Benchmarks

Run the benchmark harness from the repository root:

```sh
python3 tools/bench.py --quick                     # smoke test
python3 tools/bench.py runtime                     # Levy, C and Rust side by side
python3 tools/bench.py runtime --contracts all     # off / requires / full
python3 tools/bench.py compiler                    # check and native build
python3 tools/bench.py --sanitize --contracts all  # GCC + Clang ASan/UBSan
```

<p align="center">
  <img src="docs/assets/benchmarks.svg" alt="Runtime performance snapshot: Levy median ns/unit relative to C" width="100%">
</p>

### Runtime baseline

Median **nanoseconds per unit** for the release default (`requires`), seven
measured samples after one warmup. Recorded at commit `02daaea` on Linux
x86-64, AMD EPYC 7763, GCC 13.3.0 and Rust 1.101.0. Ratios use unrounded
timings; lower is better.

| Workload | Unit | Levy | C | Rust | Levy/C | Levy/Rust |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Arithmetic | step | 9.77 | 4.09 | 4.11 | 2.39 | 2.37 |
| Contracts | step | 9.95 | 4.11 | 4.56 | 2.42 | 2.18 |
| Arrays | update | 4.56 | 4.46 | 4.73 | 1.02 | 0.96 |
| Growth | push + pop | 36.87 | 6.52 | 7.55 | 5.65 | 4.89 |
| Results | lookup | 32.14 | 0.67 | 0.78 | 48.09 | 41.37 |
| Pool | alloc + free | 29.09 | 8.90 | 11.72 | 3.27 | 2.48 |
| Queue | message | 274.81 | 95.16 | 1247.86 | 2.89 | 0.22 |
| Sort | element | 384.39 | 74.49 | 101.82 | 5.16 | 3.78 |
| Format | record | 102.43 | 69.79 | 37.10 | 1.47 | 2.76 |

Queue timing is especially variable (Levy median 13.74 ms, MAD 6.62 ms in the
recorded run); repeat it on your target before drawing thread-performance
conclusions. The workloads include setup and final scans inside the timed
function. See [benchmarks/README.md](benchmarks/README.md) for timing
boundaries, workload definitions, language notes and how to add a case.

<details>
<summary><strong>Compiler baseline and how to compare changes</strong></summary>

### Compiler baseline

`levyc check` and `levyc build` times in milliseconds (`requires`, seven
samples after one warmup; host and compiler as above):

| Compiler workload | Check | Build |
| --- | ---: | ---: |
| Hello | 7.29 | 664.91 |
| Standard library fixture | 1,055.13 | 2,456.23 |
| 256 functions | 837.57 | 2,870.40 |
| 64 const-generic instantiations | 350.40 | 1,606.37 |

For the contract recurrence workload, the annotated version took 28.24 ms
with `off`, 28.93 ms with `requires` and 32.55 ms with `full`; the unannotated
control stayed between 28.18 and 28.54 ms. Collect a local baseline before
comparing changes:

```sh
python3 tools/bench.py --output target/bench/before.json
# after a change
python3 tools/bench.py --baseline target/bench/before.json --output target/bench/after.json
```

Reports include raw samples, median, MAD, min/max, workload fingerprints, toolchain
and host metadata, and `vs base` deltas (negative is faster).

</details>

<img src="docs/assets/divider.svg" alt="" width="100%">

## Releases

The [release workflow](.github/workflows/release.yml) builds `levyc` in release
mode on Linux x86_64, macOS and Windows x86_64 and publishes archives
containing the compiler, `runtime/`, `std/` and `README.md`.

Push a version tag to create or update a release:

```sh
git tag v0.1.0
git push origin v0.1.0
```

Or run the **Release** workflow manually (`workflow_dispatch`) with a `tag`
input and optional prerelease flag.

## Bootstrap lexer

`python3 tools/bootstrap.py` builds the [Levy lexer](bootstrap/lexer.levy)
with GCC and Clang, verifies repeat builds, and compares both scanners with
the Rust lexer. Use `--sanitize` to run with ASan and UBSan. See the
[bootstrap plan](docs/BOOTSTRAP.md) for the protocol and self-hosting criteria.
The compiler itself still runs in Rust.

## Repository layout

<details>
<summary>Show the folder map</summary>

- `spec/` — normative spec and grammar (`LEVY_SPEC.md`, `grammar.ebnf`)
- `runtime/` — C11 runtime headers and `.c` implementations
- `std/` — five Levy standard-library projects and their local tests
- `crates/levy-diag` — spans, sources, diagnostics
- `crates/levy-lexer` — hand-written lexer
- `crates/levy-ast` — index-based AST arena
- `crates/levy-parser` — full-grammar recursive-descent/Pratt parser
- `crates/levy-sema` — module loader, name resolution, type checker
- `crates/levy-ir` — typed lowering IR for the codegen subset
- `crates/levy-analysis` — post-typecheck analyses
- `crates/levy-codegen-c` — portable C11 code generator
- `crates/levyc` — CLI and integration tests
- `tools/` — grammar checker, test and benchmark runners
- `benchmarks/` — runtime workloads, C timing host and benchmark guide
- `tests/` — fixture snapshots (`input.levy` + expected stage output)
- `examples/` — worked programs from the spec and a multi-package project
- `docs/` — roadmap, architecture, decisions, testing and SVG assets
- `skill/levy/` (linked from `.agents/skills/levy`) — coding-agent skill with
  language, project, advanced-feature and complete standard-library APIs

</details>

## Documentation

- [Progress](docs/PROGRESS.md) — milestone status and verification notes
- [Architecture](docs/ARCHITECTURE.md) — compiler pipeline and IR design
- [Projects and modules](docs/PROJECTS.md) — manifests, profiles and libraries
- [Testing](docs/TESTING.md) — fixtures, sanitizer runs and Testy integration
- [Decisions](docs/DECISIONS.md) — recorded language, compiler and stdlib decisions
- [Roadmap](docs/ROADMAP.md) — future work and deferred v1.1 items
- [Benchmarks](benchmarks/README.md) — methodology, baselines and extension guide
- [Standard library](std/README.md) — project layout and Testy usage
- [Testy design](std/testy/DESIGN.md) — complete testing-framework reference
- [Levy coding skill](skill/levy/SKILL.md) — agent quick start and API guide

<img src="docs/assets/divider.svg" alt="" width="100%">
