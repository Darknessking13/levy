# Levy (v1 compiler — milestones M0–M5)

A first implementation of the Levy programming language compiler in Rust,
emitting portable C11. It implements the complete v1 lexical and syntactic
front end (M1–M2), name resolution and type checking for the core language
(M3–M4), and an end-to-end executable subset through C11 generation (M5).

**Scope:** M0–M5 only. Constructs from M6+ (structs/enums in codegen, arrays,
slices, `match` lowering, generics, closures, contracts, concurrency) parse
into the AST and are rejected with span-bearing
`not yet implemented (milestone Mx)` diagnostics where they reach sema/IR.

## Build and run

Requirements: Rust toolchain (`cargo`), a C11 compiler (`tcc`, `cc`, `gcc`,
or `clang`), and Python 3 + Lark (optional, only for `tools/check_grammar.py`).

```sh
cargo build --release -p levyc
./target/release/levyc check examples/01_hello.levy
./target/release/levyc run examples/01_hello.levy
./target/release/levyc build examples/01_hello.levy -o hello --release
```

CLI:

```
levyc check <file.levy>
levyc build <file.levy> -o <out> [--release] [--contracts=off|requires|full]
levyc run <file.levy>
```

Debug dumps (place after the subcommand and input): `--emit-tokens`,
`--emit-ast`, `--emit-ir`, `--emit-c`. `--contracts=prove` is rejected in v1
with E0809 (`contract mode \`prove\` requires the v2 verifier`).

## Layout

- `spec/` — normative spec and grammar (`LEVY_SPEC.md`, `grammar.ebnf`)
- `runtime/` — C11 runtime headers and `.c` implementations
- `crates/levy-diag` — spans, sources, diagnostics
- `crates/levy-lexer` — hand-written lexer
- `crates/levy-ast` — index-based AST arena
- `crates/levy-parser` — full-grammar recursive-descent/Pratt parser
- `crates/levy-sema` — module loader, name resolution, type checker
- `crates/levy-ir` — typed lowering IR for the codegen subset
- `crates/levy-analysis` — post-typecheck analyses (M0–M5 pass-through)
- `crates/levy-codegen-c` — portable C11 code generator
- `crates/levyc` — CLI and integration tests
- `tools/` — grammar checker and test runner
- `tests/` — fixture snapshots (`input.levy` + expected stage output)
- `examples/` — worked programs extracted from the spec
- `docs/` — roadmap, architecture, decisions, testing

See `docs/ARCHITECTURE.md`, `docs/DECISIONS.md`, `docs/TESTING.md`, and
`docs/ROADMAP.md` for details and known limitations.
