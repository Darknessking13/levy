# Architecture

The compiler is a Rust workspace of nine small crates. Every pass is a plain
function from data to data. ASTs and IR use index-based arenas (`NodeId(u32)`)
and contain no borrowed lifetimes. There are **zero external Rust
dependencies**: the CLI, diagnostics, and test helpers are hand-written. This
keeps builds offline-friendly, fast, and easy to reimplement in a self-hosted
Levy compiler later; the cost is a little boilerplate in argument parsing and
snapshot tests.

## Pipeline

```
explicit source file or levy.toml project
  └─ levy-sema::project ── discovers roots, validates manifests and resolves local dependencies
  └─ levy-sema::loader ── reads modules, lexes+parses each file (one file = one module)
       ├─ levy-lexer ── tokens with byte spans; all literal decoders
       ├─ levy-parser ── full grammar -> levy-ast::Ast (arena)
       └─ levy-sema::check ── defs/locals/types/resolutions -> CheckedProgram
  └─ levy-analysis ── root sets, liveness, recursion and stack planning
  └─ levy-ir::lower ── typed program -> IrProgram (with spans)
  └─ levy-codegen-c::generate ── readable C11 with #line and levy_ prefixes
  └─ levyc ── writes temp C, invokes detected C compiler + runtime .c files
```

- **`levy-diag`** — `SourceId`, byte `Span`, `SourceMap`, normalized line/col
  lookup, and `Diagnostic` with labels/notes/helps rendered in the spec's
  annotated format.
- **`levy-lexer`** — hand-written lexer: nested block comments, raw and
  dedented multiline strings, escaped strings/chars, radix integers with
  underscore rules, floats where `.` only starts a fraction before a digit,
  operators/keywords, and error recovery.
- **`levy-ast`** — deterministic arena with `NodeId` handles for items,
  types, patterns, statements, expressions, and blocks; `dump_ast` supports
  `--emit-ast`.
- **`levy-parser`** — recursive-descent + Pratt parser covering the complete
  `spec/grammar.ebnf`, context-sensitive rules (struct-literal suppression,
  block-ended statements, tuple/float splitting, bail `to`, contract names),
  and error recovery. Valid future constructs still parse into the AST.
- **`levy-sema`** — [project configuration](PROJECTS.md) (`project.rs`),
  loader (`loader.rs`), type/definition model (`types.rs`),
  and checker (`check.rs` + `check_expr.rs`). `BuiltinKind` covers the
  `std::io` print family plus `str`/`abort`/`exit`/option/error constructors.
  Unsupported constructs produce `E1009 not yet implemented (milestone Mx)`.
- **`levy-ir`** — lowers checked functions, aggregates, contracts, calls,
  control flow and builtins. String literals are interned.
- **`levy-analysis`** — checks view lifetimes, invalidation by container changes,
  recursive stack usage and reference storage. Computes data-stack assignments.
- **`levy-codegen-c`** — emits one C11 translation unit. Identifiers get
  `levy_` prefixes (`levy_fn_m<module>_<name>`, `levy_l<id>_<name>`). Source
  spans become `#line` directives. Arithmetic is centralized in generated
  helpers: debug signed overflow checks abort, release wraps via unsigned
  arithmetic and `memcpy`, division by zero aborts in all builds, signed `%`
  is Euclidean, shifts are masked, and small unsigned types avoid C promotion
  traps. Callee/argument temporaries are explicit so C evaluation order never
  changes Levy semantics. `levy_main` is wrapped by a generated C `main` that
  initializes/destroys the runtime context.
- **`runtime/levy_rt.c` / `runtime/levy_contract.c`** — link-complete C11
  runtime. Includes data stacks, error propagation, contract metadata and
  failure handling, thread contexts, queues and byte I/O.
- **`levyc`** — CLI parsing, compiler detection (`tcc` preferred for debug
  builds, else `cc`/`gcc`/`clang`), contract mode recording, temporary build
  and run handling.

## Error policy

User input never panics the compiler: lexer/parser recover and emit
diagnostics; sema/IR/codegen return diagnostics with spans. Internal
`expect`/`unwrap` are limited to invariants established earlier in the same
pipeline (for example, codegen runs only after confirming an entry point).

## Generated C conventions

- One translation unit, includes `levy_rt.h` and `levy_contract.h`.
- Contract mode macro is defined before including headers and recorded in
  `levy_contract_mode` / `levy_contract_mode_tag` (`full` for debug,
  `requires` for release unless overridden).
- String literals are `static const unsigned char levy_str_N[]` exposed as
  `levy_slice` byte slices.
- `str(...)` and `format(...)` build growable byte arrays on data stacks.
- Generated code is tested with `cc -std=c11 -Wall -Wextra -Werror`.


## Bootstrap boundary

`bootstrap/lexer.levy` implements the scanner independently. The stage-0 CLI
exposes `--emit-token-spans` to compare tokens and errors without invoking
the parser. See [BOOTSTRAP.md](BOOTSTRAP.md) for the build, interface and
criteria for replacing subsequent compiler stages.

## Historical worktree plan

The original division of work follows. The integrated implementation paths
and validation records are in [PROGRESS.md](PROGRESS.md).

| Milestone | Primary owner paths | Shared interfaces requiring integrator |
|---|---|---|
| M11 contracts | `crates/levy-sema/src/contracts.rs`, `crates/levy-analysis/src/contracts.rs`, `crates/levy-codegen-c/src/contracts.rs`, `runtime/levy_contract.c` | sema diagnostics hook, IR statement/expression hook, CLI mode plumbing |
| M13 pools | `crates/levy-sema/src/pools.rs`, `crates/levy-analysis/src/pools.rs`, `crates/levy-codegen-c/src/pools.rs`, `runtime/levy_rt.c` pool section | aggregate layout table (M6), IR handles/pool ops, runtime header additions |
| M14 threads/queues | `crates/levy-sema/src/flat.rs`, `crates/levy-codegen-c/src/threads.rs`, `runtime/levy_rt.c` thread/queue section | IR thread/queue ops, CLI link flags, split Sender/Receiver runtime API |
| M15 FFI | `crates/levy-codegen-c/src/ffi.rs`, `crates/levyc/src/header.rs`, `tests/ffi/` | extern/export AST lowering, CLI `--header`, C ABI type layout |
| M16 stdlib | `std/*/src/lib.levy`, `crates/levy-sema/src/loader.rs` | standard module resolution, variadic `str`/`format` lowering |
| M12 refinements | `crates/levy-sema/src/fragment.rs`, `crates/levy-analysis/src/refinement.rs`, `crates/levy-codegen-c/src/refinement.rs` | M11 contract checks, const evaluator |
| M17 diagnostics | `crates/levy-diag`, `tests/diagnostics/*`, diagnostic registry | all milestone diagnostic emitters |
| M18 self-host | `docs/BOOTSTRAP.md`, `std/`, self-host test crate/dir | completed M6–M17 |
| M19 projects | `levy-sema/src/project.rs`, module loader, driver and `examples/project/` | module scopes, global initialization, build profiles |
| M20 standard library projects | `std/*/levy.toml`, `std/*/tests/`, module loader | per-library package roots, shared canonical module cache |

Integrator owns `crates/levy-ir`, `crates/levyc`, shared tests, and merges
worktrees one at a time, running the full suite after every merge.
