# Levy Compiler Roadmap

This roadmap is written **before** any compiler code. It orders the work by
dependency and defines a test-backed definition of done for each milestone.
Milestone status for the current session is tracked at the bottom.

The compiler is a Rust workspace emitting portable C11. Every pass is a plain
function from data to data over index-based arenas; the AST/IR contain no
lifetimes and use `NodeId(u32)` handles. The eventual self-hosted rewrite is
kept in mind by avoiding builder patterns, nightly features, proc macros, and
trait-object dispatch.

## Milestone sequence

Each milestone lists: **Goal**, **Spec sections**, **Deliverables**, **Tests
(definition of done)**, **Size** (S/M/L), and **Main risk**.

### M0 — Workspace, tooling, test harness, CLI skeleton
- **Goal:** A buildable nine-crate workspace with diagnostics, snapshot/run
  test discovery, the mechanical grammar checker, and the `levyc` CLI shell.
- **Spec sections:** §0, §9 (overview), §11 (diagnostic rendering format).
- **Deliverables:** `Cargo.toml` workspace; `levy-diag` with `SourceMap`,
  `Span`, `Diagnostic` rendering; `crates/levyc` CLI parsing
  `check`/`build`/`run` and `--emit-tokens|--emit-ast|--emit-ir|--emit-c`,
  `--release`, `--contracts=off|requires|full`; `tools/check_grammar.py`;
  `tools/run_tests.sh`; `docs/ARCHITECTURE.md`, `DECISIONS.md`, `TESTING.md`;
  runtime C sources; spec files moved to `spec/`, headers to `runtime/`.
- **Tests:** `cargo test --workspace` runs; test harness discovers
  `tests/{lexer,parser,sema,codegen,run,diagnostics}`; a CLI test checks
  `--help`, missing file, bad flag, and `--contracts=prove` rejection (E0809);
  runtime headers and runtime `.c` compile with
  `-std=c11 -Wall -Wextra -Werror`; `check_grammar.py` runs and reports known
  §8 listing failures without crashing.
- **Size:** M.
- **Main risk:** test-harness discovery conventions becoming awkward for later
  stages; keep every case a folder with `input.levy` plus one expected file.

### M1 — Lexer with spans and token snapshot tests
- **Goal:** Full lexical grammar with exact spans and recoverable lexical
  errors (never panic).
- **Spec sections:** §1.1–§1.3, §1.5, grammar §6, grammar notes on raw and
  multiline strings.
- **Deliverables:** `levy-lexer` with all keywords/operators, nested block
  comments, decimal/hex/binary/octal integers with underscore rules, floats
  (`.` only starts a fraction when followed by a digit), char/string escapes
  (`\xNN`, `\u{...}`), raw strings `r"..."`/`r#"..."#`, dedented multiline
  strings, BOM/CRLF handling; `--emit-tokens` dump.
- **Tests:** snapshot tests under `tests/lexer/` covering every token class and
  every lexical error (unterminated string/comment, bad escapes, bad radix
  digits, underscore placement, newline in string); unit tests for spans and
  `0..10` vs `0.1`.
- **Size:** M.
- **Main risk:** multiline string indentation stripping and `t.0.1` float
  splitting interaction (token lexeme must preserve raw digits for CS-3).

### M2 — Parser to AST for the full grammar
- **Goal:** Hand-written recursive-descent + Pratt parser accepts every rule
  in `grammar.ebnf` (including contracts, generics, closures, quantifiers)
  and produces a complete index-based AST with useful syntax diagnostics.
- **Spec sections:** §2, §1.4 (precedence), §3 (all type syntax), §12.2–12.3
  (contract syntax), grammar complete, context-sensitive rules CS-1..CS-5.
- **Deliverables:** `levy-ast` arena (`NodeId(u32)`, `Node`, span-carrying
  kinds for items/types/patterns/stmts/exprs/blocks); `levy-parser` with
  `NoStructExpr` mode, assignment-statement boundary, block-ended statements,
  `t.0.1` tuple splitting, contextual `to` after `bail`, contract clauses,
  `--emit-ast` dump; error recovery that reports and synchronizes.
- **Tests:** parser snapshot tests for each grammar area; a test that extracts
  every ` ```levy ` block from `spec/LEVY_SPEC.md` and parses it (the five §8
  informative API listings are explicit known non-programs); all files in
  `examples/` and `std/` parse without syntax errors; malformed-input tests
  for precedence, non-associative comparisons, suppressed struct literals,
  block-ended statements, and unclosed delimiters.
- **Size:** L.
- **Main risk:** `[` starts both array/slice types and fixed arrays, and
  postfix `.[T]`/`.field`/method chains plus closures are dense; build a token
  cursor with save/restore and test every alternate early.

### M3 — Name resolution and module system
- **Goal:** Resolve every identifier to a definition across a whole-program
  module DAG, enforce visibility and duplicate rules.
- **Spec sections:** §0.4 #4, §4.4, §8 (built-in modules).
- **Deliverables:** `levy-sema::loader` reading one file per module, resolving
  `import` forms (`as`, `::{...}`), `std::*` built-in module stubs, cycle and
  missing-module diagnostics, duplicate declaration/field/variant/generic
  parameter errors, `pub` visibility checks, lexical scopes and shadowing.
- **Tests:** `tests/sema/` cases for imports/aliases/selective imports, private
  access errors, cyclic import errors, duplicate declarations, shadowing;
  resolution dump used by integration tests.
- **Size:** M.
- **Main risk:** whole-program module path resolution is under-specified
  (recorded in DECISIONS.md); keep the loader isolated so the rule can change
  without touching sema/codegen.

### M4 — Type checker: primitives, structs, enums, tuples, functions, `match`
- **Goal:** Type-check the core language with exact-width arithmetic rules,
  literal adaptation, mutability checks, and exhaustiveness/unreachable-arm
  checking. Unsupported future constructs give a span-bearing
  "not yet implemented" diagnostic, never a panic.
- **Spec sections:** §3.1–3.5, §3.8–3.9, §3.12 (shape), §4.1–4.6, §5.4
  (compile-time rows), §11.3, §11.5–11.7.
- **Deliverables:** `Type` representation and interning-free cloning; function
  and item signatures; expression/pattern typing; struct literal field checks
  and defaults; tuple/unit/tuple-index types; enum variant construction and
  pattern binding; exhaustive `match` and unreachable-arm detection; `let`/`var`
  mutability and `&T`/`&const T` checks; integer literal adaptation and
  E0302 mixed-width diagnostic; E0205 mutable-borrow-of-`let`; E0401
  non-exhaustive match; diagnostics for bad `break`/`continue`/`return`.
- **Tests:** `tests/sema/` positive type dumps and `tests/diagnostics/` exact
  messages for E0302, E0205, E0401 plus shape/duplicate/arity/scope errors.
- **Size:** L.
- **Main risk:** literal adaptation and pattern exhaustiveness for nested
  optionals/error unions; implement `Type::IntLit` adaptation explicitly and
  keep exhaustiveness a small structural matrix algorithm.

### M5 — Minimal end-to-end: functions, integers, `if`/`while`, `print`
- **Goal:** Complete pipeline for a small executable subset: parse -> sema ->
  IR -> C11 -> compile -> run.
- **Spec sections:** §4.1, §4.5, §6 (not yet), §9.1, §9.4 (stack entry),
  §10.1, §12.4 (mode recording), §12.6.1–12.6.2 (runtime API shape).
- **Deliverables:** `levy-ir` lowered typed IR with spans; `levy-codegen-c`
  emitting readable C11 with `#line` directives, `levy_` mangling, exact-width
  arithmetic helpers (unsigned-based wrapping, debug overflow checks, Euclidean
  `%`, div-by-zero abort), `if`/`while`/`break`/`continue`/`return`, user
  function calls and recursion, string literals, `str(...)` rendering for
  primitives/strings, `std::io::print`/`println`; runtime `levy_rt.c` and
  `levy_contract.c`; C compiler detection (tcc preferred for debug, else
  cc/gcc/clang); `levyc check|build|run`; `--emit-ir`, `--emit-c`.
- **Tests:** `tests/codegen/` C snapshots; `tests/run/` programs compiled with
  `cc -Wall -Wextra -Werror -std=c11` and executed comparing stdout (hello
  world §10.1, recursion, arithmetic edge cases, Euclidean modulo, overflow
  debug abort, release wrap, while/fib, strings/str, CLI run/build); example
  programs that need M6+ still parse but `check` reports a clear
  "not yet implemented" diagnostic with a span.
- **Size:** L.
- **Main risk:** C undefined behavior traps (signed overflow, integer
  promotion on small unsigned types, evaluation order, `__LINE__` mapping);
  centralize all arithmetic in small generated helpers and test with
  `-Wall -Wextra -Werror` plus UBSan locally where possible.

### M6 — Structs, enums, pattern matching in codegen
- **Goal:** Lower packed structs, fixed-mode enums, tuples, and `match` to C.
- **Spec sections:** §3.3–3.5, §4.6, §9.2, §9.6.
- **Deliverables:** byte-array packed structs with `levy_load*/levy_store*`
  accessors, `extern struct` natural layout, defaults and `..`, fixed-mode enum
  tag+payload, match lowering with pattern guard/binding, `--emit-c` coverage.
- **Tests:** C snapshots + run tests for structs/enums/tuples/nested patterns,
  unaligned packed field access, struct default fill.
- **Size:** L. **Main risk:** layout of variable-size fields and packed
  unaligned field access.

### M7 — Fixed arrays, slices, bounds checks
- **Goal:** `[T; N]`, `[..N]T`, `[..]T`, `[+]T` shapes needed for indexing,
  slices `[:]T`, bounds checks and BCE.
- **Spec sections:** §3.6–3.7, §5.2, §5.4, §9.3.
- **Deliverables:** array literals/repeat, indexing/slicing, slice coercion,
  bounds abort path, loop index BCE for simple ranges.
- **Tests:** run tests for slices/bounds abort, codegen snapshots, BCE unit
  tests (bounds check absent for `for i in 0..len`).
- **Size:** L. **Main risk:** slice lifetime/root rules and variable-element
  sequential arrays.

### M8 — Growable arrays and data stacks
- **Goal:** Compiler-assigned data stacks, bump allocation, scope rewinds,
  root inference and `[+]T`/`[+-]T` shrinking rules.
- **Spec sections:** §3.6, §4.3, §5.1–5.2, §9.3–9.4, §9.9.
- **Deliverables:** `levy-analysis` root sets and stack assignment including
  recursion constraints (R1–R7), runtime stack reservations/guard pages,
  grow/pop/append methods, NRVO, `copy(x)` semantics, E0101/E0104/E0107/E0201/
  E0503 diagnostics.
- **Tests:** analysis unit tests; run tests for builders, nested scopes,
  recursion, borrow rejection diagnostics; stack overflow abort.
- **Size:** L. **Main risk:** root inference and stack assignment with
  recursion; budget time for analysis invariants and diagnostics.

### M9 — Error handling: `!`, `?`, `??`, `defer`, `bail ... to`
- **Goal:** Optionals/error unions, propagation/coalescing/force unwrap,
  LIFO defer, and discriminant-based multi-frame returns.
- **Spec sections:** §3.8, §6, §9.7–9.8, §11.10, §12.6.3.
- **Deliverables:** `ctx->err_target`/`err_slot` lowering, static bail target
  call-graph validation (E0702), defer restriction checks, optional/error
  union layouts, `?`, `!`, `??` lowering, test coverage for defer order on
  normal and bail exits.
- **Tests:** run tests for `?`, `??`, `!`, defer LIFO, nested bail with
  intermediate cleanup, diagnostics for uncaught bail and defer violations.
- **Size:** L. **Main risk:** multi-frame return lowering and interaction with
  contracts exit order.

### M10 — Generics (monomorphization) and closures/function values
- **Goal:** Whole-program monomorphization, const generics, and compile-time
  non-escaping closures.
- **Spec sections:** §0.2 C10, §0.4 #5–6, §3.11, §12.5.2, §9.9, §11.9.
- **Deliverables:** generic instantiation queue, type/const inference, explicit
  `.[T, const N]` args, closure inlining into `[F: fn(...)]` HOFs, escape
  diagnostics (E0601), monomorphized IR names.
- **Tests:** run tests for generic containers/HOFs/closures/const generics
  §12.7.3–12.7.4; diagnostics for escapes/generic errors.
- **Size:** L. **Main risk:** monomorphization blow-up/cycles and closure
  capture root rules.

### M11 — Contracts
- **Goal:** Parse/check/lower contracts and build modes.
- **Spec sections:** §0.2 C8, C13–C18, §4.1, §12.1–12.4, §12.6–12.7,
  §11.11–11.20.
- **Deliverables:** purity checker; contract table emission; `LEVY_CHECK`
  sites; `old` snapshots; `result`/`err` resolution; `ensures_err` matching
  and E0807/E0811; loop invariants/decreases (E0803/E0810); `assert` always
  active; `spec fn` erasure + E0806; `pure fn` mutation E0808/E0801; `old`
  placement E0802; E0805; modes `off`/`requires`/`full`, E0809 for `prove`;
  exact blame/message output; exit-order lowering.
- **Tests:** the seven §12.7 programs (pass/fail outputs), mode-matrix tests,
  exact contract diagnostics, binary mode tag inspection.
- **Size:** L. **Main risk:** exact exit/blame ordering with defers and stack
  restoration; centralized contract emitter with snapshot tests.

### M12 — Refinement types and value-indexed arrays (runtime-checked)
- **Goal:** Type-level decidable fragment evaluator, refinement checks at
  boundaries, array length const evaluation.
- **Spec sections:** §3.12, §4.1 item 8, §12.5, §11.15.
- **Deliverables:** fragment parser/validator, constant evaluator (exact-width
  semantics), refinement checks with blame `refinement`, E0804 diagnostics,
  alias expansion, `[T; N]` evaluation.
- **Tests:** run tests for passing/violating refinements, mode gating; snapshot
  fragment evaluation; E0804 diagnostics.
- **Size:** L. **Main risk:** v1 wrap vs v2 SMT semantic mismatch (open
  question 8); keep evaluator isolated.

### M13 — Pools and handles
- **Goal:** `Pool[T]`, `T@`, generational safety checks, interior-ref rules.
- **Spec sections:** §3.10, §5.3, §9.5.
- **Deliverables:** pool layout/freelist on grow-only stack, handle runtime
  checks, pool methods, `pool[h]` lowering, stale-handle abort messages,
  compile-time interior-ref checks.
- **Tests:** §10.3 program, stale/cross-pool/double-free tests, diagnostics for
  free-while-borrowed.
- **Size:** M. **Main risk:** pool identity/generation edge cases and pool
  `&T` root tracking.

### M14 — Threads and queues
- **Goal:** Isolated `thread fn` programs, `spawn`/`wait`, refcounted typed
  queues, Flat type checking.
- **Spec sections:** §3.1 (Flat), §7, §9.10, §11.10, §12.6 worker contract
  handlers.
- **Deliverables:** per-thread program generation/contexts/globals copy,
  pthread/Windows thread backend, queue runtime with atomics/locks, Flat
  checker, cyclic-queue static check, contained worker abort capture.
- **Tests:** §10.6 program, spawn/wait/queue tests, non-Flat diagnostics,
  contained abort tests.
- **Size:** L. **Main risk:** runtime portability and queue refcount/cleanup
  semantics (open question 1).

### M15 — FFI (`extern`/`export`)
- **Goal:** C ABI structs, `extern fn`/`extern "lib"`, `export fn`,
  `--header` generation.
- **Spec sections:** §0.2 C5, §0.4 #8, §9.11.
- **Deliverables:** declaration parsing through codegen, boundary type
  checking, header emitter, `levy_init`/`levy_exit` wrappers.
- **Tests:** compile+run C interop tests with system libc functions, header
  snapshot tests, boundary-type diagnostics.
- **Size:** M. **Main risk:** ABI details for slices/references/booleans and
  dynamic library flags per platform.

### M16 — Standard library in Levy
- **Goal:** Implement `std::str`, `std::arr`, `std::io`, `std::thread` in Levy
  (with FFI to small runtime primitives) and replace M5 built-in shims.
- **Spec sections:** §8.1–8.5, §10 examples.
- **Deliverables:** `std/*.levy` real implementations, built-in module
  resolution to those files, `str`/`format` renderer in Levy or minimal FFI,
  smoke tests of all §8 signatures.
- **Tests:** run tests for string/array/io helpers and all §10 worked
  examples not requiring later milestones; stdlib unit tests in Levy.
- **Size:** L. **Main risk:** self-hosting ergonomics of stdlib without heap
  or variadics; `str(args...)` needs a compiler-recognized variadic builtin or
  macro-like expansion.

### M17 — Diagnostics polish (all spec diagnostics exact)
- **Goal:** Every diagnostic text, code, span, blame and note/help from §11
  matches exactly; stable rendering; no panics via fuzz-style corpus.
- **Spec sections:** §11 items 1–20, §12.6.2.
- **Deliverables:** diagnostic registry, exact snapshots for all 20 listed
  diagnostics, regression tests for parser/lexer recovery.
- **Tests:** `tests/diagnostics/` complete matrix; golden stderr snapshots.
- **Size:** M. **Main risk:** rendering multi-span annotations/underlines
  matching the spec examples precisely.

### M18 — Self-hosting preparation
- **Goal:** Close language gaps needed to write the compiler in Levy; document
  bootstrap plan.
- **Spec sections:** entire spec, §13.
- **Deliverables:** bootstrap plan doc, feature gap list, self-host test
  criteria (parse/typecheck/emit C for a bootstrap subset), final open-question
  resolutions.
- **Tests:** a Levy-implemented lexer (or evaluator) compiled by `levyc` and
  passing shared test vectors; deterministic build script.
- **Size:** XL.
- **Main risk:** needing features deferred to v2 (e.g., `str` variadics,
  closures as compile-time HOFs only); may require v1.1 additions.

### M19 — Project configuration and module completion
- **Goal:** Build and run multi-package programs from `levy.toml`.
- **Spec sections:** §0.4 (modules, visibility and FFI), §12 (contracts).
- **Deliverables:** [manifest schema](PROJECTS.md), `init`, project-aware
  `check`/`build`/`run`, profiles, local path dependencies, public re-exports,
  dependency-ordered globals and a working [example](../examples/project).
- **Tests:** CLI integration, manifest errors, precedence, library objects,
  privacy, dependency cycles, shared imports and strict GCC/Clang sanitizer runs.
- **Size:** L.
- **Main risk:** Resolving names from another package's scope or initializing
  shared globals before their dependencies.

### M20 — Standard library projects
- **Goal:** Build each §8 standard module as an independent Levy project.
- **Spec sections:** §8.2–§8.5.
- **Deliverables:** Four `kind = "lib"` projects with manifests, sources and
  local tests, plus project-aware `std::` lookup.
- **Tests:** Debug and release builds, local Levy programs, existing M16
  integration tests, override validation and deterministic bootstrap checks.
- **Size:** S.
- **Main risk:** An import inside a standard module resolving against the
  consuming program's root.

## Suggested sequence adjustments

The proposed M0–M18 order is preserved because each milestone unlocks the next
without rework. Two small adjustments are recommended and used in this project:

1. **M2 includes the full grammar parser before sema** (already prescribed by
   the prompt). Unimplemented later-stage constructs are represented in the AST
   and rejected with "not yet implemented" diagnostics in sema/IR, so the
   front-end never has to be re-parsed later.
2. **Runtime `.c` files are delivered in M0/M5**, earlier than the header-only
   milestone list implies, because M5 needs a linkable runtime and every test
   compiles with `-Werror`. Queue/thread runtime functions are implemented in
   their own milestone (M14) but kept link-complete as stubs from M5.

## Known risks

- **Root inference** (M8): inferring reference/slice root sets across
  functions, branches, and temporaries is the hardest static analysis. Keep
  roots as compact sets of owner IDs and test R1–R7 individually.
- **Data-stack assignment with recursion** (M8): assigning stack indices so a
  recursive cycle never holds non-fixed locals across re-entry (R6). Needs a
  cycle-aware constraint solver; fall back to conservative errors.
- **Packed struct performance** (M6): byte-array structs + `memcpy`
  accessors are correct but slow under TinyCC; legalize accessors into local
  loads/stores and let GCC/Clang optimize. `extern struct` must stay natural
  ABI.
- **Multi-frame returns (`bail ... to`)** (M9): static call-graph target
  verification (E0702) with closures and higher-order calls; runtime
  discriminant propagation must run defers and stack restores in exact order.
- **Contract ordering and modes** (M11): postconditions must run before
  defers/stack restores; `old` snapshots after preconditions; `spec fn`
  erasure; `off` mode must not evaluate any contract expression yet still emit
  metadata.
- **C undefined behavior** (all codegen): signed overflow, shifts, integer
  promotion, unaligned access, strict aliasing, evaluation order. Centralize
  arithmetic in small `levy_*` helpers and compile every generated test with
  `-Wall -Wextra -Werror -std=c11` plus sanitizers in CI.
- **TinyCC compatibility** (M5+): avoid GNU extensions in generated C; test
  generated C with both TinyCC (if present) and GCC/Clang.
- **Diagnostic exactness** (M17): spec provides annotated multi-span examples;
  our renderer must support secondary labels/notes to match them exactly.
- **Self-hosting language gaps** (M18): variadic `str`/`format` builtins and
  compile-time-only closures could constrain writing the compiler in Levy.

## Historical design questions

See [author decisions](DECISIONS.md) and [v1 dispositions](BOOTSTRAP.md#13-dispositions-for-v1)
for the choices in the integrated compiler. The list below records the original alternatives.

1. **`Queue[T]` reference counting/API** (before M14): `levy_rt.h` `levy_queue`
   has no atomic refcount despite spec §7.3/§9 note; decide whether to extend
   the header (queue wrapper `levy_queue_rc`) or change the ownership contract.
   (Open question §13.1.)
2. **Module path to file mapping** (before M3): spec says "1 file = 1 module"
   and `import a::b;` but not whether `a::b` maps to `a/b.levy` relative to
   entry directory, project root, or search paths. Current choice recorded in
   DECISIONS.md.
3. **Default `--contracts` mode for release builds** (before M11): spec
   defaults to `full` for all builds; decide if `--release` should default to
   `requires`/`off` (open question §13.14).
4. **Implicit numeric widening** (before M4/M12): spec forbids it; confirm
   whether lossless widening should stay banned (open question §13.3).
5. **`isize`/`usize` C mapping and integer literal default** (before M5):
   mapped to `intptr_t`/`uintptr_t`, default literal `i64` (or `u64` above
   `i64::MAX`). Confirm for 32-bit targets.
6. **Contract `ensures_err` exhaustiveness** (before M11): at least one clause
   vs. covering all closed enum error variants (open question §13.12).
7. **`assert` in `prove` mode** (before M12/v2): compile error or warning with
   runtime fallback (open question §13.13).
8. **Type-level arithmetic semantics** (before M12): v1 wraps, v2 SMT integers
   (open question §13.8).
9. **`old(...)` snapshot granularity** (before M11): scalar/`.len` only vs.
   cheap slice snapshots (open question §13.16).
10. **Variadic builtin `str`/`format`** (before M16/M18): keep as compiler
    builtins, or add a variadic/format mechanism to the language for
    self-hosting; §8.1 listing is not valid grammar-as-written.
11. **Strings in `str` formatting of composite values** (before M6/M16): spec
    says `str` renders structs/enums/tuples/arrays but gives no format; need
    canonical debug format for tests.
12. **Module-level `extern` shorthand** (before M15): grammar has both
    `FnModifier = extern [STRING]` and `ExternBlock`; clarify which is
    canonical for `extern "lib"` linkage.

## Session status

- M0–M20 implemented and tested. See [progress](PROGRESS.md) for commands,
  counts, and remaining limitations. M18 covers the Levy lexer and preparation
  for [subsequent self-hosting stages](BOOTSTRAP.md).
