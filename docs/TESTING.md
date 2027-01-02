# Testing

The workspace tests run locally with Cargo, Python 3.9+, GCC and Clang with
ASan and UBSan. They require no network access.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
```

## What is covered

- **Unit tests** in `levy-diag` (source normalization, diagnostic rendering)
  and `levy-lexer` (token classes, spans, literals, errors), plus parser unit
  tests (precedence, context-sensitive rules, recovery).
- **Spec parse test** (`crates/levy-parser/tests/spec_blocks.rs`): extracts
  every ` ```levy ` block from `spec/LEVY_SPEC.md`, explicitly classifies the
  five informative §8 listings and the §9.5 non-program snippet, parses the
  rest, and parses every file in `examples/` and `std/`.
- **Snapshot/end-to-end fixtures** under `tests/<stage>/<case>/`:
  `input.levy` plus one or more expected files:
  - `expected.tokens` (`--emit-tokens`)
  - `expected.ast` (`--emit-ast`)
  - `expected.ir` (`--emit-ir`)
  - `expected.diagnostics` (exact rendered diagnostics)
  - `expected.stdout` / `expected.stderr` (`levyc run`)
  Covered cases: lexer literals/comments, parser hello AST, mixed-width
  arithmetic E0302, immutable borrow E0205, non-exhaustive match E0401,
  generated-IR snapshot, hello build/run, control flow (`for`/`while`/`loop`,
  break/continue, recursion), Euclidean modulo/arithmetic, debug overflow
  abort, release overflow wrap, strict C compile (`-std=c11 -Wall -Wextra
  -Werror`) and `#line`/`levy_` checks, CLI help/bad-flag/missing-file/E0809.
- **Diagnostics:** `cargo test -p levyc --test m17` runs the §11 snapshot
  matrix, recovery corpus and all seven §12.6.2 failure cases. The latter
  require both GCC and Clang with AddressSanitizer and UndefinedBehaviorSanitizer.
- **Runtime strict compile:** `tools/run_tests.sh` compiles `levy_rt.c` and
  `levy_contract.c` with `-std=c11 -Wall -Wextra -Werror`.
- **Projects:** `cargo test -p levyc --test m19` creates temporary packages,
  checks configuration, output paths, library builds, public imports,
  visibility, cycles and initialization order, and runs the shipped example.
  Generated C and the library host run under GCC and Clang ASan/UBSan.
- **Workspaces and `levyc test`:** `cargo test -p levyc --test m21` creates
  monorepo fixtures, checks `[workspace]` member globs and diagnostics,
  recursive `tests/**/*.levy` discovery, package and file selection, per-package
  working directories and dependencies, failure continuation, summaries and
  profile/contract flag forwarding.
- **Standard library projects:** `cargo test -p levyc --test m20` checks and
  builds all five [libraries](../std/README.md), runs their local programs,
  verifies the design examples, failure control, reports, snapshots,
  properties and shrinking, and checks manifest selection, isolated imports,
  dependencies, cycles and compatibility with flat `LEVY_STD_DIR` overrides.

## Bootstrap

`cargo test -p levyc --test m18` invokes the sanitizer version of
`python3 tools/bootstrap.py` with Cargo's test compiler. See the
[bootstrap guide](BOOTSTRAP.md) for how to reproduce the artifact and token
comparisons independently.

## Benchmark harness

Run `python3 -B tools/test_bench.py` for harness unit tests and
`python3 tools/bench.py --quick --contracts all` for end-to-end smoke tests.
The runtime suite checks the same expected results in Levy, C and Rust.
`python3 tools/bench.py runtime --sanitize --contracts all` checks generated
and handwritten C under GCC and Clang ASan/UBSan and enables Rust overflow
checks and debug assertions. See the [benchmark guide](../benchmarks/README.md).

## Grammar checker

```sh
python3 tools/check_grammar.py
```

It converts `spec/grammar.ebnf` to `tools/levy.lark` (126 rules), reports the
documented LALR reduce/reduce conflict groups (CS-1 block-ended statements and
`defer` vs block), checks left recursion, and parses every spec ` ```levy `
block with Lark Earley. Known informative §8 listings and the §9.5 snippet are
reported as `KNOWN-INFORMATIVE`; unexpected failures cause a non-zero exit.

## Full test script

```sh
./tools/run_tests.sh
```

Runs workspace tests, strict runtime compilation, grammar checking, and a
hello-world `levyc run` smoke check.
