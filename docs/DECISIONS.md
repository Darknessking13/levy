# Decisions and deviations

This file records ambiguities resolved during M0–M5 and every deviation from
the normative files (`spec/`, `runtime/*.h`). The original spec/header files
were moved into `spec/` and `runtime/` **without content edits**. New runtime
implementation files `runtime/levy_rt.c` and `runtime/levy_contract.c` were
added to satisfy the headers and link M5 programs.

## Build/tooling

1. **Zero external Rust crates.** Hand-written CLI argument parsing and
   diagnostics/test helpers avoid network dependency and proc-macro/trait
   complexity, matching the self-hosting-oriented style constraints. Documented
   in `ARCHITECTURE.md`.
2. **Test harness** is a Rust integration test (`crates/levyc/tests/snapshots.rs`)
   driven by fixture folders `tests/{lexer,parser,sema,codegen,run,diagnostics}/<case>/`
   with `input.levy` and expected stage files. `tools/run_tests.sh` adds
   grammar and runtime header/source strict-compile checks. `tools/check_grammar.py`
   is adapted from the pre-existing `verify/grammar_to_lark.py` /
   `verify/parse_examples.py` scripts; `verify/` is left untouched as reference.
3. **Grammar verification** uses Lark's LALR loader to surface the same two
   documented CS-1/`defer` reduce/reduce conflict groups; the Rust parser
   resolves them deterministically. Known informative §8 API listings and the
   §9.5 non-program top-level-statement snippet are reported honestly as
   known-informative, not counted as successful parses.

## Language/module semantics

4. **Module path mapping (ambiguous in spec).** `import a::b;` resolves
   relative to the entry file's directory as `a/b.levy`; single-segment
   `import util;` resolves to `util.levy`. `std::{io,str,arr,thread}` are
   built-in modules. Cycle/missing/duplicate/visibility diagnostics are emitted
   with spans. This keeps resolution isolated in `levy-sema::loader`.
5. **`isize`/`usize` mapping and literal defaults.** `isize`/`usize` map to
   `intptr_t`/`uintptr_t` in C (assumed 64-bit on test targets). Untyped integer
   literals default to `i64`, or `u64` when above `i64::MAX` and within
   `u64::MAX`. Character literals are untyped integer constants per spec.
6. **Block-ended statement boundary (CS-1).** If a block-ended expression is
   followed by `;`, it is a statement; if followed by `}` it acts as the block
   tail; otherwise it is treated as a statement and parsing continues. Trimmed
   duplicate parser branches and unreachable warnings are handled by first-token
   dispatch.
7. **Contract clauses parse fully but are rejected in M5.** Function/loop
   contract clauses and `pure`/`spec` modifiers are accepted by the parser and
   diagnosed by sema with span-bearing E1009 not-yet-implemented (M11) errors.
   `--contracts=off|requires|full` are accepted and recorded in the generated
   binary; default is `full` per spec §12.4, even though contract execution
   itself awaits M11. `--contracts=prove` is rejected with exact E0809 text.
8. **Unsupported later-milestone constructs** parse into the AST and are
   rejected with `E1009 not yet implemented (milestone Mx): <what>` at sema or
   lower. Examples: arrays/slices/indexing (M7), structs/enums/match codegen
   (M6), generics/closures (M10), optionals/error unions/bail (M9), concurrency
   (M14), stdlib `str`/`arr`/`thread` items (M16). No silent miscompilation.
9. **`std::io` print family** is built into sema/codegen as `io::print`,
   `io::println`, `io::eprintln` (and global `str`/`abort`/`exit`). Other
   `std::*` modules exist as empty builtin modules with declaration stubs in
   `std/`; uses report E1009 M16.
10. **`str(...)` M5 implementation** renders primitives/strings into a fixed
    1024-byte local buffer (truncated if exceeded) in generated C, including
    UTF-8 character rendering. The real growable builder/format algorithm is
    deferred to M16; tests avoid overflow. Composite-value rendering format is
    still an open human decision.
11. **Diagnostics rendering.** Exact messages/notes/helps and primary spans
    match the spec's listed diagnostics (E0205, E0302, E0401, E0809). The
    simplified renderer prints one primary label and source line; multi-label
    sideways layouts (e.g., separate operand underlines) may differ visually
    while retaining exact text and source location.
12. **Arithmetic semantics.** Debug builds check signed `+`, `-`, `*`, unary
    `-`, `MIN / -1` and abort with `signed integer overflow`; release wraps
    through unsigned arithmetic/`memcpy`. Unsigned arithmetic wraps in all
    builds. `/` truncates toward zero and aborts on zero in all builds. `%` is
    Euclidean and handles `MIN % -1` without UB. Shifts mask the count. Explicit
    wrap operators (`+%` etc.) wrap in all builds. **Known gap:** narrowing /
    signedness-change casts do not yet perform debug range checks (plain C
    casts are used); float remainder is rejected as not-yet-implemented instead
    of silently miscompiled.
13. **Generated C `main`.** The header comment on `levy_main` says a C `main`
    wrapper is generated; codegen emits `int main(...)` that initializes and
    destroys `levy_ctx` and calls `levy_main`. This avoids requiring the
    runtime archive to own process entry.
14. **Contract mode header interaction.** `levy_contract.h` defaults
    `LEVY_CONTRACT_MODE` to `full`; generated C defines it before including the
    header using the chosen CLI mode, avoiding macro-redefinition warnings
    under `-Werror`. Contract metadata table has one placeholder entry and
    `levy_contracts_len = 0` until real contract sites exist.
15. **Runtime `.c` sources.**
    - `levy_rt.c`: context/stack initialize/destroy, bump/commit helpers,
      abort/bounds formatting, and queue/thread APIs as link-complete safe
      stubs (queue FIFO ops work; thread spawn/wait return failure until M14).
    - `levy_contract.c`: violation handler storage/getter and default formatted
      violation abort path using the header's blame/kind helpers.
    - No header edits were required.

## Examples extracted from spec

16. Fourteen worked programs from spec §10 and §12.7 were extracted to
    `examples/`. Those requiring M6+ features parse cleanly and `levyc check`
    reports honest not-yet-implemented diagnostics with spans.
17. `examples/01_hello.levy` is the primary M5 end-to-end program and runs to
    `hello, Levy v1!`.

## Spec problems / ambiguities found

- The five §8 API listings use variadic pseudo-parameters (`args...`), generic
  declarations without bodies/semicolons, and inline comments, so they are not
  valid `Program`s under `grammar.ebnf`; the parser test and grammar checker
  treat them as known informative listings.
- The §9.5 snippet contains top-level statements (`let ...; pool[...]...;`)
  which are not allowed by the `Program` grammar (top level accepts
  declarations only).
- `runtime/levy_rt.h`'s `levy_stack_alloc` advances by `align_up(size, 1)` and
  its comment says alignment is handled by caller layout; the queue/thread
  structs and ownership semantics (atomic refcount mentioned in spec) are
  underspecified for M14. `levy_queue` has no refcount field.
- Header `levy_rt.h` says the generated C `main` wrapper is generated, while
  the M5 roadmap mentioned runtime support; we followed the header.
- Some spec diagnostics use multi-label renderings that require a richer
  renderer than the M0 simplified one; exact text is preserved but layout is
  approximate.
- `isize`/`usize` width/ABI on 32-bit targets is unspecified; assumed 64-bit
  for generated C helpers (`INTPTR_MIN/MAX`, `UINTPTR_MAX`).
- Float `%` behavior is not explicitly defined; currently diagnosed as
  not-yet-implemented rather than guessed.
