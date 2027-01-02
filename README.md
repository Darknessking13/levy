# Levy (v1 compiler — milestones M0–M20)

A Rust implementation of the Levy compiler targeting C11. The integrated
compiler supports arrays and slices, generics, closures, contracts, refinements,
pools, threads, queues, C interop and the Levy standard library. See
[progress](docs/PROGRESS.md) for coverage and known limitations.

## Build and run

Requirements: Rust toolchain (`cargo`), a C11 compiler (`tcc`, `cc`, `gcc`,
or `clang`). Benchmarks use Python 3.9+ and a POSIX C toolchain. The optional
grammar checker also uses Lark.

```sh
cargo build --release -p levyc
./target/release/levyc check examples/01_hello.levy
./target/release/levyc run examples/01_hello.levy
./target/release/levyc build examples/01_hello.levy -o hello --release
```

## Projects

Try the [example project](examples/project/levy.toml) and its local library:

```sh
./target/release/levyc run examples/project
./target/release/levyc build examples/project --release
./examples/project/build/release/greeting
```

`levyc init demo` creates a `levy.toml` and `src/main.levy`. Inside `demo`
or its subdirectories, run `levyc check`, `levyc run` or `levyc build`.
See [Projects and modules](docs/PROJECTS.md) for profiles, configuration
precedence, library builds, local dependencies and public re-exports.

The [standard library](std/README.md) contains five independent projects:
`std/arr`, `std/io`, `std/str`, `std/thread` and `std/testy`. For example, run
`./target/release/levyc build std/io --release` to build the I/O library.
Programs continue to use `import std::io;`.

## CLI

```
levyc init [directory] [--name NAME] [--lib]
levyc check [file.levy|directory|levy.toml]
levyc build [file.levy|directory|levy.toml] [-o <out>] [--header <file>]
levyc run [file.levy|directory|levy.toml]
levyc --explain E0302
```

Common compiler options: `--root <dir>`, `--release` or `--profile debug|release`,
and `--contracts=off|requires|full`.
Debug dumps (place after the subcommand and input): `--emit-tokens`, `--emit-token-spans`,
`--emit-ast`, `--emit-ir`, `--emit-c`. `--contracts=prove` is rejected in v1
with E0809 (`contract mode \`prove\` requires the v2 verifier`).

## Bootstrap lexer

`python3 tools/bootstrap.py` builds the [Levy lexer](bootstrap/lexer.levy)
with GCC and Clang, verifies repeat builds, and compares both scanners with
the Rust lexer. Use `--sanitize` to run with ASan and UBSan. See the
[bootstrap plan](docs/BOOTSTRAP.md) for the protocol and self-hosting criteria.
The compiler itself still runs in Rust.

## Benchmarks

Run `python3 tools/bench.py runtime` to compare Levy, C and Rust side by side.
Add `--contracts all` to compare contract modes, or `--languages levy` to
measure Levy alone. `python3 tools/bench.py` also measures the Levy compiler.
See the [benchmark guide](benchmarks/README.md) for workloads, timing boundaries,
sanitizer checks and JSON baseline comparisons.

## Layout

- `spec/` — normative spec and grammar (`LEVY_SPEC.md`, `grammar.ebnf`)
- `runtime/` — C11 runtime headers and `.c` implementations
- `std/` — Levy standard library projects and their local tests
- `crates/levy-diag` — spans, sources, diagnostics
- `crates/levy-lexer` — hand-written lexer
- `crates/levy-ast` — index-based AST arena
- `crates/levy-parser` — full-grammar recursive-descent/Pratt parser
- `crates/levy-sema` — module loader, name resolution, type checker
- `crates/levy-ir` — typed lowering IR for the codegen subset
- `crates/levy-analysis` — post-typecheck analyses
- `crates/levy-codegen-c` — portable C11 code generator
- `crates/levyc` — CLI and integration tests
- `tools/` — grammar checker, tests and benchmark runner
- `benchmarks/` — runtime workloads, C timing host and benchmark guide
- `tests/` — fixture snapshots (`input.levy` + expected stage output)
- `examples/` — worked programs from the spec and a multi-package project
- `docs/` — roadmap, architecture, decisions, testing

See `docs/ARCHITECTURE.md`, `docs/DECISIONS.md`, `docs/TESTING.md`, and
`docs/ROADMAP.md` for details and known limitations.
