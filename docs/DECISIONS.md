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
   `intptr_t`/`uintptr_t` in C (pointer-width). Untyped integer literals
   default to `i32` with fallback `u32 -> i64 -> u64` per author decision 2
   below (superseding the earlier default). Character literals are untyped
   integer constants per spec.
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
   lower. Examples: arrays/slices/indexing and variable-mode enums (M7),
   generics/closures (M10), optionals/error unions/bail (M9), references/roots
   (M8), concurrency (M14), stdlib `str`/`arr`/`thread` items (M16), contracts
   and assertions (M11). M6 aggregate values/fields/match/struct literals are
   now implemented. No silent miscompilation.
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
    wrap operators (`+%` etc.) wrap in all builds. Narrowing/signedness casts
    are range-checked in debug/`full` and wrap deterministically in release;
    `as!`/`wrap.[T]` always wrap; `to.[T]` always checks. Float-to-int casts
    saturate (NaN -> 0), and float `%` is Euclidean with div-by-zero abort and
    `-lm` linkage.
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
- Float `%` behavior is not explicitly defined in the spec; resolved by author
  decision as Euclidean modulo with `-lm` linkage and div-by-zero abort.


## Author decisions (decided by author)

Recorded from the M6–M18 continuation brief. These supersede earlier M0–M5
defaults where they conflict.

1. **Module root — decided by author.** Module resolution root is the nearest
   folder containing `levy.toml` walking up from the entry file, else the entry
   file's folder; CLI `--root <dir>` overrides. `std/` ships with the compiler.
   Implemented in `levy-sema::loader::load_program_with_root` and `levyc --root`.
2. **Pointer-width integers and literal default — decided by author.**
   `usize`/`isize` have target pointer width (`core::mem::size_of::<usize>()*8`
   in sema; `uintptr_t`/`intptr_t` in C). Untyped integer literals default to
   `i32`; literals outside `i32` fall back to `u32`, then `i64`, then `u64`.
   Test fixtures were updated for the new default (`[i32; 3]`; loop total changed
   to `i32`). This replaces earlier decision 5's `i64` default.
3. **Printing — decided by author.** Rust-debug style for composites:
   `Point { x: 1, y: 2 }`, `Circle(2.5)`, `(1, 2)`, `[1, 2, 3]`; floats use
   `%.17g` (f64) and `%.9g` (f32). Floating formatting updated in codegen;
   composite formatting depends on M6/M7 values (and runtime `str` builder in M16).
4. **Casts and wrapping — decided by author.** `as` casts trap on loss in
   debug/`full` mode and wrap deterministically in release; `as!` always wraps;
   `to.[T](x)` always checks and `wrap.[T](x)` always wraps. Float-to-int
   saturates, NaN becomes 0. Float `%` follows Euclidean integer `%`. The
   grammar type-application form `to.[T](x)` / `wrap.[T](x)` is adopted; bare
   `to[T](x)` is not adopted (it remains index syntax). Implemented for
   primitive numeric/bool casts.
5. **Contract default by build — decided by author.** Debug defaults to
   `--contracts=full`, release defaults to `--contracts=requires`; explicit flag
   wins. Spec §12.4/§12.7 text was edited to say this; this is the lone content
   edit to `spec/LEVY_SPEC.md` from this decision pass.
6. **Queue API — decided by author.** M14 uses split `Sender[T]` / `Receiver[T]`
   endpoints, moved not copied, internally refcounted, closed when all senders
   drop. Implemented in M14 (see M14 implementation notes below) alongside the
   spec's unified `Queue[T]` API.
7. **`assert` in `prove` mode — decided by author.** Try to prove; if proven
   drop runtime check, else keep check and warn. v1 still rejects
   `--contracts=prove` with E0809 per spec §12.4; this policy applies when the
   v2 verifier exists. Marked `NEEDS-AUTHOR-REVIEW` for interaction with E0809.
8. **Decidable type-level fragment — decided by author.** Linear integer
   arithmetic, comparisons, boolean connectives, `len`, `min`/`max`, constants;
   reject nonlinear terms in types with a clear diagnostic. Implemented in M12.
9. **M0–M5 baseline verified before changes:** `cargo test --workspace` passed
   all 30 tests (diag 2, lexer 7, parser 6, parser-spec 2, levyc 13). Logged in
   `docs/PROGRESS.md`.

### NEEDS-AUTHOR-REVIEW

- **`assert` in `prove` mode vs v1 E0809 rejection (still deferred to M11/v2
  verifier).** The brief says prove mode should try to prove assertions, while
  spec §12.4 says v1 must reject `--contracts=prove` with E0809. We keep E0809
  in v1 and document the future policy.
- **Literal fallback outside `i32`** was approved as deterministic
  `i32 -> u32 -> i64 -> u64`; no longer open.


## Continuation status

- No language-semantics ambiguity beyond those above was resolved in this run;
  implemented changes are recorded in `docs/PROGRESS.md`.
- Test fixture updates due to the author `i32` literal-default decision:
  `tests/diagnostics/not_implemented/expected.diagnostics` (`[i32; 3]`) and
  `tests/run/control_flow/input.levy` (`total: i32`). These are behavior changes
  from a recorded author decision, not test weakening.

## M7 implementation notes (landed)

- Fixed arrays `[T; N]`, bounded arrays `[..N]T`, and slices `[:]T` execute in
  M7 with packed byte layouts, `memcpy` element/descriptor access, runtime
  bounds aborts, slice coercions, formatting/equality, and `sizeof`.
  `[..]T`, `[]T`, `[+]T`, and `[+-]T` remain deferred to M8 (data stacks/root
  analysis) and reject with honest E1009 M8 diagnostics rather than
  miscompiling.
- BCE unit tests cover `for i in 0..a.len { ... a[i] ... }` for fixed arrays
  and immutable slices (`index_nocheck`, no bounds abort in generated C) and
  confirm non-simple bounds such as `0..a.len + 1` retain checked indexing.
- `tests/diagnostics/not_implemented/input.levy` was retargeted from the M7
  array fixture to an M8 `[..]i32` fixture now that arrays/slices are
  implemented; this preserves the diagnostic test without weakening it.

## M8 implementation notes (landed)

- Dynamic arrays use a 32-byte packed header
  `{ data @0, len @8, cap @16, stack_id @24 }` backed by compiler-assigned
  data stacks (one stack per non-fixed local plus one temporary stack per
  function). Growth is bump allocation; scope exit restores saved stack tops.
  `[]T` is frozen at construction, `[..]T` uses runtime capacity, `[+]T` grows
  by bump, and `[+-]T` grows/shrinks. Bounded `[..N]T` arrays share the grow /
  pop method surface but use their fixed inline capacity.
- POSIX builds reserve stack address space with `mmap` and append a
  `PROT_NONE` guard page; other platforms fall back to `malloc`. Exhausting a
  stack or bounded capacity aborts with deterministic runtime diagnostics
  (`data stack overflow`, `array capacity overflow`, `pop from empty array`,
  `out-of-bounds access`).
- NRVO is implemented by passing the caller's destination stack id for
  functions returning non-fixed values. A single returned local on all paths
  is allocated directly on `RET_DST_STACK`; other return paths copy once into
  the destination stack. The marked `if`-branch fixtures verify multi-branch
  builders.
- `copy(x)` performs a deep clone for non-fixed containers (`[+]T`, `[+-]T`,
  `[]T`, nested arrays/structs/tuples/enums) onto the destination stack.
  Per the clarified semantics, `copy(slice)` copies only the fat-pointer
  header and shares backing memory (shallow); element mutations through the
  copied slice are visible through the original and vice versa.
- M8 reference/slice root analysis is intentionally conservative at the
  function-local level: roots propagate through locals, borrows, indexing,
  fields, slices, calls returning views, and container literals; borrowed
  places through `&T`/slices inherit the reference's root chain. R3/R4 shrink
  checks use last-use spans, view-creation origins, views rooted through
  references/fields, and storage diagnostics (E0107). Element assignments are
  not treated as whole-array reassignment shrinks. R6 rejects non-fixed locals
  live across recursive calls and local references stored in
  recursive-function containers.
- R4 permits storing the `&[+-]T` array-handle reference itself (needed by the
  spec's `WalkCtx { scratch: &[+-]i64 }` pattern) while still rejecting element
  references and slices into `[+-]T`; handle references do not count as live
  element views for E0104. Local balanced `truncate(mark)` calls where
  `mark = arr.len` was captured earlier allow views created before `mark`
  (their elements lie below the restored length) and reject views created
  after `mark`.
- Block and loop scope stack restores are emitted on `break`/`continue` paths
  as well as normal block exit, so loop-local dynamic arrays are reclaimed
  every iteration. Range loops with `continue` route through a loop-continue
  label before the increment/end check; a harmless `if (0) goto label;` keeps
  generated C warning-free under `-Wall -Wextra -Werror`.
- Variable-mode enums (`Enum..`) remain honest E1009 M7 diagnostics; full
  variable-mode layouts and R5 interior-ref support are deferred rather than
  miscompiled. Cross-function `[+-]` shrink effect summaries are not inferred
  beyond local direct/through-reference shrink checks and local balanced
  `truncate(mark)` calls. Nesting a resizable array directly inside another
  resizable array (`[+][+]T`) is accepted as an extension, but only locals and
  resizable struct tail fields are guaranteed the one-resizable-value-per-stack
  top invariant; growing a non-top inner resizable element may relocate its
  backing buffer.
- The diagnostic fixture `tests/diagnostics/not_implemented` was retargeted
  from the now-implemented M8 `[..]i32` shape to the still-unimplemented M9
  `??` optional-coalescing expression. This preserves the test without
  weakening it. M8 fixtures added for all five mandated diagnostics
  (E0101/E0104/E0107/E0201/E0503), growable-array behavior, stack overflow
  abort, and gcc+clang ASan/UBSan compilation of the dynamic-array fixture.

## M9 implementation notes (landed)

- Optional/error-union representation: packed byte aggregates with a one-byte
  tag at offset 0 and payload at offset 8 (`Optional`: 0 = null, 1 = Some;
  `ErrorUnion`: 0 = Err, 1 = Ok). All loads/stores use `memcpy` helpers, so
  unaligned payloads are safe under C11. Equality and formatting helpers cover
  both kinds (`null`/`Some(...)`/`Ok(...)`/`Err(...)`).
- `bail ... to` uses both `ctx->err_target`/`ctx->err_slot` and a linked stack
  of active `levy_bail_frame` records so recursive/nested targets resolve to
  the innermost active frame. While cleanup defers execute during propagation,
  `ctx->err_target` is temporarily masked and restored afterward so ordinary
  functions called from a defer cannot mistake the outer unwind for their own
  failure. A runtime abort helper handles a missing frame defensively if static
  E0702 checking is bypassed.
- `guard cond` without `else` has no divergence block in the grammar; it aborts
  at runtime when the condition is false (assertion-like). `guard cond else`
  and `guard let ... else` run the else block on failure, after which execution
  continues with the statically bound locals.
- Defer restriction E0703 also rejects `?` propagation inside a `defer` body in
  addition to the spec's `return`/`break`/`continue`/`bail` and bailing-callee
  rules, because `?` performs an early function return.
- `tests/diagnostics/not_implemented` was retargeted from the now-implemented
  M9 `??` coalescing operator to a generic function (`fn id[T](x: T) -> T`),
  which is the next remaining milestone (M10 generic parameters). This keeps
  the diagnostic test active without weakening it.


## M11 preparatory test fixture retarget (landed)

- `tests/diagnostics/not_implemented/input.levy` and its expected diagnostic
  were retargeted in a separate preparatory commit from the now-implemented
  M11 `assert true;` fixture to `thread fn worker() {}`, a genuinely
  unimplemented later feature (M14 workers) that emits `E1009: not yet
  implemented (milestone M14): \`thread fn\` workers`. This preserves the
  diagnostic regression without weakening or skipping it. (M11 also needs the
  basic refinement alias form from §12.7.1, so M12 refinement types are no
  longer a suitable not-implemented fixture target.)

## M10 implementation notes and test fixture retarget (landed)

- `tests/diagnostics/not_implemented/input.levy` and its expected diagnostic
  were retargeted in a separate preparatory commit from the now-implemented
  M10 generic-function fixture to `assert true;`, which is an M11 feature and
  currently emits `E1009: not yet implemented (milestone M11): assert
  statements`. This preserves the diagnostic regression without weakening or
  skipping it.
- Monomorphization is a sema-level instantiation queue: generic templates are
  symbolically type-checked with their parameter scopes, concrete call sites
  infer type/const arguments (or accept explicit `.[T, const N]`), and cloned
  AST bodies are re-checked into synthetic concrete `Def` entries appended
  after `source_def_count`. Specialized names are mangled with concrete
  arguments and a disambiguating definition id; `levy-analysis` and `levy-ir`
  skip generic templates and process the synthetic concrete definitions.
- Generic structs/enums remain nominal with `GenericArg` metadata and
  field/variant substitution at every use site (layout interning, literals,
  patterns, constructors, methods/fields). Symbolic const expressions such as
  `const N` inside a generic template type application are preserved until
  substitution; negative explicit const arguments and out-of-fragment array
  bounds report E0804. Const inference/unification handles type and const
  parameters together, including expected-result inference for generic calls.
- Higher-order generic functions with `[F: fn(...)]` parameters remove
  callable parameters from runtime signatures. Named function arguments are
  substituted as direct calls; closure arguments synthesize concrete helper
  functions whose extra hidden parameters are `&T` capture references to the
  caller's locals. Captures propagate through nested closures; captured path
  references in helpers are rewritten to hidden-ref dereferences. Call lowering
  injects capture addresses at the outer HOF call and forwards hidden refs at
  nested callable calls. Closure block bodies with explicit `return` behave
  like function bodies, and closure `bail ... to` targets inside specialized
  generic bodies remap to the concrete specialized definition so M9's
  call-graph check and runtime frames agree.
- In v1, function types appear only on generic parameter bounds; storing or
  using a `fn(...)` value elsewhere and assigning/storing/returning/comparing/
  passing closures or function items outside callable generic arguments reports
  E0601 with the spec-style explanation. Diagnostics produced while re-checking
  cloned specialized/closure bodies are deduplicated by code/message/span/data.


## M11 implementation notes (landed)

- Contract failure format is fixed and deterministic: `levy: contract violation
  (mode=off|requires|full|prove)` followed by two-space-indented `blame`,
  `check`, `function`, `expr`, and `location` lines. Blame is kind-derived
  (`caller` for requires/parameter refinement, `callee` for ensures/ensures_err/
  return refinement, `loop` for loop invariants/decreases, `refinement` for
  local/assignment refinement checks, `assert` for `assert`). Mode numbers are
  off=0, requires=1, full=2, prove=3. Contract table file names are basenames
  (§9.12); generated `#line` keeps the full input path.
- Contract-table expression text preserves exact source text for clauses,
  predicates, and loop contracts (including parentheses), while parameter
  refinement predicates rename bound variables to destination names. Contract
  table order is parameter refinements, requires, loop invariants in source
  order, decreases pair (`measure >= 0`, `measure < old_measure`), ensures,
  ensures_err; loop table/lowering always emits invariants before the
  decreases pair.
- `old(...)` snapshots are emitted after all entry refinements/requires and
  before body execution, deduplicated by source text, and reject nested `old`,
  `result`/`err` arguments, or placement outside postconditions (E0802).
  `old(p)` and `old(*p)` are both supported for reference parameters.
- `result`/`err` resolution and `ensures_err` matching follow the return and
  error payload types. Non-ErrorUnion contracts may still use `ensures_err`
  with the return type as the fallback payload type; `Optional` maps `err_ty` to
  `Some(Unit)` so `ensures_err _` is allowed. E0807 distinguishes normal calls
  with error-union results from possible bail/unwind propagation; callees
  returning `Err` wrapped in match/coalesce do not produce false positives.
- `assert` is emitted ungated in all modes, including `off`; front-end contract
  purity/fragment/placement diagnostics still run in all modes. In `off` mode
  no `old` snapshot is evaluated and contract check sites are skipped, though
  the contract metadata table is still emitted.
- Exit-order lowering checks return refinements and `ensures` on normal exits
  and matching `ensures_err` on error exits before defers/stack restores; a
  contract failure aborts hard without running defers/restores. Error vs normal
  exit is determined by the ErrorUnion/Optional tag (Ok/Some=1, error/null=0),
  including caught bail targets and intermediate bail propagation.
- `spec fn` bodies are validated against the decidable fragment, inlined into
  contract expressions (with local remapping restored on every early-return
  path), and erased from generated C. Runtime calls report E0806. Recursive
  spec functions report E0804; when also used in a refinement, both the direct
  recursive call and the refinement call site are diagnosed.
- Pure-function escape analysis treats parameters as caller-owned (so forwarding
  or slicing a dynamic parameter is allowed) but rejects returning references or
  addresses of locals and escaping local allocations; fragment checking rejects
  string/char literals in contract/spec code.
- Inclusive `for i in 0..=n` lowering stops after the final iteration without
  re-checking invariants/decreases on a non-existent back-edge. `while let`
  loops participate in the same loop-contract lowering as `while`/`for`.
- `--contracts=prove` is rejected with E0809 until the v2 verifier; unknown
  mode names exit with status 2 and the documented message.

## M13 implementation notes (landed)

- Handle/pool memory layouts are packed byte aggregates (matching the M6
  packed-layout architecture): `T@` is 16 bytes `{ u64 pool_id @0, u32 index
  @8, u32 gen @12 }`; `T@?` is the same 16 bytes with no separate tag and
  treats `gen == 0` as `null` (live generations are odd starting at 1).
  `Pool[T]` is a 40-byte header `{ base @0, len @8, free_head @16, pool_id
  @24, stack_idx @32 }`; slots store `gen` at offset 0 and the element at
  offset 4, with stride `4 + max(sizeof(T), 4)` so the intrusive freelist
  `next_free` at offset 4 always fits. Element/header accesses go through the
  existing `memcpy` load/store helpers.
- Pool backing storage uses the pool local's compiler-assigned data stack and
  never calls `malloc`. Allocation pops the intrusive freelist before bumping
  the grow-only stack. If a pool shares a stack with other allocations and
  cannot bump contiguously, the runtime allocates a new block and copies old
  slots; ordinary per-local pools keep contiguous growth so existing `&T`
  views remain valid across `alloc` (free/clear still require no live views
  via the compile-time E0104 check). Generations start at 1 (odd live), free
  increments to even, alloc increments to odd; a free reaching
  `>= 0xFFFFFFFE` retires the slot instead of queueing it. `clear` increments
  every live generation and rebuilds the freelist, skipping retired slots.
  The global monotonic `pool_id` allocator is currently single-threaded; M14
  will need to make it atomic when shared contexts exist.
- The §9.5 abort diagnostic uses the exact message
  `stale or mismatched pool handle` (31 bytes) through the common
  `levy_runtime_abort` formatter, so it prints
  `levy runtime error at <file>:<line>: stale or mismatched pool handle`.
  Existing abort fixtures assert generated-C `#line` positions; M13 abort
  fixtures follow that convention.
- Compile-time interior-ref checking extends the M8 root/liveness analysis:
  `&pool[h]` and `pool.get`/`get_const` results are recorded as views rooted
  at the owning pool local (including through `&Pool[T]` aliases and pattern
  bindings), and `free`/`try_free`/`clear` report E0104 if such a view is used
  later. A reference to the pool handle itself (`&Pool[T]`, analogous to
  `&[+-]T`) is not counted as an interior element view.
- To match §10.3's `str(t.name, " hp=", t.hp)` output (`Goblin hp=15`),
  formatting a bounded `[..N]u8` array now renders its live prefix as a byte
  string rather than a numeric list (fixed `[u8; N]` arrays retain list
  formatting as covered by the M7 array fixture). Generic Pool methods,
  `T@?` pattern/equality/formatting/`!`/`??`/`?`, and handle storage in
  structs/arrays/pools were added on the existing aggregate paths; global
  variable codegen remains the pre-existing deferred feature.

## M14 implementation notes (landed)

- Split endpoints and unified queues share one runtime control block
  `levy_queue { _Atomic size_t rc, sender_refs, receiver_refs; size_t
  elem_size; size_t limit; void *impl; }` backed by a mutex/condvar ring
  buffer on POSIX and SRW/condition-variable sync on Windows. Queue capacity
  convention: `-1` means unbounded, `0` or values below `-1` abort, positive
  values bound the queue; spec `Queue.[T].new()` maps to unbounded and
  `.bounded(cap)`/`.limit(cap)` reject `<= 0`. `get_timeout`/`recv_timeout`
  use the same realtime clock as the POSIX timed condition wait. Queue helpers
  retain/release references by handle kind (`0` unified, `1` sender, `2`
  receiver); the runtime registry frees remaining queues at process exit.
- Endpoint ownership is moved, not copied. Sema tracks moved locals and emits
  E1004 on later uses or explicit `copy`; IR lowers move sites with a `Move`
  wrapper that evaluates the source into a temporary and nulls the local so
  conditional moves and scope exits cannot double-release. Thread worker
  parameters are owned by the runtime handle table until worker exit; moving a
  thread-fn endpoint parameter into a helper/queue/spawn retains an extra
  reference first so the callee transfer and runtime cleanup each release
  exactly one reference. Contained worker aborts run `levy_ctx_destroy` and
  release retained worker handles before `wait`/`wait_msg` observes failure.
- Non-fixed Flat values (growable/bounded/frozen arrays and aggregates containing
  them) are serialized with generated `levy_flat_size_N` / `levy_flat_pack_N` /
  `levy_flat_unpack_N` helpers into contiguous queue entries, thread argument
  blobs, and worker mutable-global snapshots; unpacking allocates array storage
  on the receiver/worker data stack. Mutable globals transitively referenced by
  a `thread fn` are computed from the call graph, must be Flat, and are
  snapshotted synchronously at spawn onto a dedicated worker stack; scalar
  fields are shallow-copied per context and dynamic fields unpacked privately.
- Cyclic queue validation rejects a queue payload that can reach the same queue
  type again (e.g. `struct M { q: Queue[M] }`), while allowing finite nested
  handles such as `Queue[Queue[Reply]]`. Queue element Flatness is checked for
  declarations, globals, locals, and thread arguments.
- Assertions are emitted into the contract metadata table as
  `LEVY_CONTRACT_ASSERT` entries and remain checked in every contract mode
  (including release). Contract failure messages are assembled into a buffer
  first so contained workers capture the full diagnostic via
  `levy_try_contained_abort`; non-contained workers emit it and abort the
  process. The violation handler slot is `_Thread_local`.
- `tests/diagnostics/not_implemented` was retargeted in separate commit
  `f136644` from M11 `assert true;` to an M15 `extern fn foo() {}` declaration,
  preserving the diagnostic regression without weakening or skipping it.
- `examples/06_thread_pool.levy` was adapted with `let jid: i64 = id as i64;`
  inside the `for id in 1..=4` loop because untyped integer literals and range
  bindings default to `i32` per author decision 2; expected output remains
  `grand_total = 1550`.
- Integration reconciliation with M11: M11's unified contract table and exact
  §12.6 failure format supersede M14's earlier standalone assert scan/table and
  `mode=levy:contracts=...` placeholder. The M14 assert/contained/spawn-abort
  expected outputs were updated to the M11 exact format (`(mode=...)`,
  predicate-only `expr`, basename `location`), and the release-assert test now
  checks `(mode=requires)`. `not_implemented` remains retargeted to M15
  `extern fn` until M15 lands.


## M15 implementation notes (landed)

- FFI linkage is sema metadata (`FnLinkage` on `FnInfo`) and IR metadata
  (`IrLinkage` on `IrFunction`). `extern "lib" { ... }` block members are
  registered as module definitions with a node-to-linkage override so their
  library is preserved even though members are not top-level AST items; they
  are treated as public for module lookup. Bodyless extern functions are
  lowered as declarations (no body) so calls and prototypes survive IR.
- No dedicated FFI diagnostic code is introduced: the spec does not assign one.
  All FFI declaration and C-ABI boundary failures use E1004 with explicit
  messages (`... has type ..., which is not allowed across an FFI boundary:
  ...`). Accepted boundary types are primitives, `c_ptr`, recursively
  compatible refs/slices, positive fixed arrays, and non-generic `extern
  struct`s with recursively compatible fields. Unit/Never are rejected as
  parameters and allowed only as Unit return (`void`).
- `null` is treated as a valid literal for `c_ptr` when the expected type is
  `c_ptr`, lowering to a zero `void *` (`NULL`), in addition to its existing
  optional-type behavior.
- C ABI mapping: `bool` -> C `bool`, integers -> `int8_t`/.../`intptr_t`/
  `uintptr_t`, floats -> `float`/`double`, `c_ptr` and refs -> `void *` in
  generated C (headers emit typed pointers for refs), slices -> `levy_slice`
  by value and flattened `const T *data, int64_t len` parameters (subsequent
  slices use `_1` suffixes), fixed arrays -> `const T *` parameters and
  deterministic `levy_array_<elem_ident>_<len>` wrapper structs for by-value
  returns/fields, extern structs -> by-value C structs with C natural
  alignment. Extern struct C fields are actual C arrays/slices so layout
  matches headers; IR computes array alignment from the element and gives
  slices 16-byte size / 8-byte alignment.
- Export wrappers are named by the explicit `export "c_sym"` or the Levy
  function name and always call internal Levy functions with the global
  `levy_global_ctx`. `levy_init(argc, argv)` initializes that context once;
  wrappers lazily call `levy_init(0, NULL)` when a C host does not; `levy_exit`
  destroys it. Programs with exports but no `main` generate `levy_init`/
  `levy_exit` plus wrappers without `levy_main`/`main`; programs with `main`
  guard the generated `main` with `#ifndef LEVY_NO_MAIN`.
- `--header` emits public/extern types and exported prototypes only. Extern
  function prototypes are omitted from the header to avoid conflicting with
  C helper prototypes/definitions. `levy_slice` is guarded against duplicate
  definition when the runtime header is included first. Public packed structs
  and payload enums are emitted as packed byte blobs matching Lévy's packed
  layout (using IR layout sizes for instantiated types); unit enums are emitted
  as C enums.
- Link flags from `extern "lib"` are deduplicated by library name in IR and by
  flag in the CLI. `c`/`libc` are skipped as implicit; paths and
  `.a`/`.so`/`.dylib`/`.dll` pass directly; other names become `-l<name>`;
  `-lm` is always linked exactly once.
- Deliberate v1 limits: FFI does not support function-pointer callbacks or
  enum crossing; mutable slice export wrappers use `const T *` in generated C
  for simplicity (ABI-compatible with mutable pointer headers); no custom
  library search path flag was added beyond direct paths and `-l`; header
  generation is C-oriented (with an `extern "C"` guard for C++ inclusion).
- Integration reconciliation with M11/M14: the generated preamble keeps M11's
  unified contract table plus M15's `levy_init`/`levy_exit` declarations, and
  `levy_init` initializes the M14 per-context globals before setting the ready
  flag; `levy_exit` destroys the context (freeing globals). The CLI link line
  combines M14's `-pthread` with M15's deduplicated library flags and single
  `-lm`. `IrFunction` carries both `is_thread` and `linkage`; codegen's FFI type
  identifier covers the M14 queue/thread variants exhaustively.

## Post-M15 fixture retarget (separate commit)

M15 implements `extern`/`export`, so the M14 preparatory retarget of
`tests/diagnostics/not_implemented` (which expected E1009 for `extern fn`) no
longer exercised an unimplemented feature. A separate follow-up commit retargets
the diagnostic snapshot to an unsupported M6 `impl` block (`impl Foo { ... }`)
with the same E1009 shape, preserving the regression without weakening or
skipping it.


## M16 standard library implementation notes (landed)

- Standard modules are resolved to shipped Levy sources rather than builtin
  stubs. `Loader::ensure_std` searches `LEVY_STD_DIR`, the compiler source tree
  (`CARGO_MANIFEST_DIR/../../std`), executable-relative locations, cwd, and
  root ancestors for `std/<name>.levy`, then loads it as module path `["std",
  name]`. `std::{io,str,arr,thread}` therefore type-check, analyze, lower, and
  compile like user modules.
- Minimal compiler-recognized hidden builtins (`__levy_io_print`,
  `__levy_io_println`, `__levy_io_eprintln`, `__levy_io_read_file`,
  `__levy_io_write_file`, `__levy_io_append_file`, `__levy_io_read_line`,
  `__levy_str_parse_f64`, `__levy_thread_hardware_threads`,
  `__levy_thread_sleep_ms`) back the real Levy std wrappers where no M0–M10
  language primitive exists. Public `format(out: &[+]u8, args...) -> ()` is
  compiler-recognized alongside variadic `str`. Hidden status codes are
  translated to `Ok`/`Err(IoErr.*)` and `Ok`/`Err(ParseErr.*)` in
  `std/io.levy` and `std/str.levy`; `std::thread` uses CPU-count and
  `nanosleep` primitives only.
- `str` now has semantic return type `[+]u8` (grow-only byte buffer) and
  `format` appends into an existing `&[+]u8`. Codegen uses a shared
  `levy_builder` that targets either a growable dynamic header or a fixed
  character buffer; its append helpers route dynamic output through
  `levy_dyn_append_bytes` in one reserve per append, removing the old
  1024-byte truncation for `str`/`format` while retaining fixed-buffer
  formatting for unwrap-failure diagnostics. `IR Builtin` carries the
  destination stack id for `str` without changing IR dump text.
- Byte-array formatting decision: growable `[+]u8` values (string builders and
  `std::io` read results) render as raw bytes in `str`/`format`, matching
  string semantics; fixed `[u8; N]` and bounded arrays retain the existing
  `[65, 66, 67]` debug-list output verified by the existing arrays fixture.
  Existing suite behavior is preserved.
- Generic call unification now understands array/array-seq-to-slice coercion
  and `&array`-to-slice coercion (and `unify_generic_param` mirrors
  `can_coerce`), allowing §10.4 `arr::fold(cases, ...)` and `arr::sort(&dyn,
  ...)` to infer `T` consistently.
- The exact IR snapshot `tests/codegen/hello/expected.ir` is retargeted in a
  separate documented commit because real `std::io` lowering replaces the old
  builtin stub shape; the test still emits IR, builds the hello binary, runs
  it, and asserts `hello, Levy!` without weakening.
- Known limits: M14 thread spawning/queues and M15 FFI remain unavailable, so
  `std::thread` provides only `hardware_threads`/`sleep_ms`; `std::io`
  `read_line` treats clean EOF as an empty successful line because `IoErr` has
  no EOF variant; `pure` annotations on query helpers await M11.

## M16 integration reconciliation (with M11/M13/M14/M15)

- M16's real `std::io`/`std::str`/`std::arr`/`std::thread` wrappers replace the
  earlier builtin-stub paths; duplicate legacy builtin variants for
  `hardware_threads`/`sleep_ms` were removed in favor of the hidden
  `__levy_thread_*` intrinsics used by `std/thread.levy`.
- Codegen reconciled M16's dynamic `levy_builder` formatting with the
  M13/M14/M15 aggregate kinds (`Optional` niche layout, `Handle`, `Pool`,
  `Queue`/`Sender`/`Receiver`, `Thread`) and kept both the fixed-buffer append
  helpers and the new builder helpers.
- `runtime/levy_rt.c` keeps the M14/M15 pthread/Windows/setjmp preamble plus
  M16's std primitives and dynamic byte append. Sanitizer fixture commands link
  with `-pthread -lm`.

## M12 — Refinements and value-indexed arrays

- Reuse the expression parser. Sema validates the narrower §12.5 fragment in
  every contract mode. Following author decision 8, allow `min`/`max` and
  linear multiplication; reject nonlinear products and variable shifts.
  Division and remainder require a compile-time nonzero divisor.
- Keep exact-width integer operations in `levy-sema/src/fragment.rs`. Retain
  symbolic bounds until substitution, then check that lengths fit `usize`.
  Fixed arrays admit zero elements. A local runtime name shadows an outer
  constant even when that makes the bound invalid.
- Refined aliases share the base layout. Check nested predicates from the
  base outward. Save the stored value for assignment checks so an index with
  side effects runs once. Check global values during `levy_init`, so both C
  hosts and Levy executables evaluate each initializer exactly once.
- §3.12 supersedes the M11 blame convention: every active refinement failure
  reports `refinement`. Check parameters in declaration order before `requires`;
  `full` also checks bindings, assignments, fields and returns. `off` disables
  runtime refinement checks. Wrapping arithmetic in generated predicates leaves ordinary
  debug assertions and contracts under their existing overflow policy.

## M17 — Diagnostic snapshot retarget (separate commit)

Keep every existing input, error code, headline and byte-for-byte assertion.
Update the 14 affected stderr files: M8/M9 and `tests/sema` gain the §11
annotations and concrete suggestions, M10 uses primary carets, M11 includes
intervening source lines, and M12 fragment errors are ordered by source.

The printed examples sometimes disagree with their own excerpts (e.g. §11.1
`buf[..]` begins at column 16, §11.4 `words` at 18, §11.8 `walk` at 9;
§11.12 underlines eight positions for six characters). Use the actual file,
one-based Unicode scalar coordinates and half-open token spans. Number every
source line and align gutters to the widest line number. Preserve the spec's
wording, labels, notes and help. CLI toolchain errors move to E0901–E0904
so they cannot masquerade as contract diagnostics.

## M18 — Bootstrap boundary

Use the lexer as the first Levy component. Compare token kinds, normalized
byte ranges, diagnostic codes and status directly with the Rust lexer.
Keep `--emit-tokens` and its snapshots unchanged. `--emit-token-spans` ends
after lexing so the two implementations can also process isolated fragments.
The [bootstrap plan](BOOTSTRAP.md) records the v1 disposition of all 16 §13
questions, including the separation between E0809 today and the future
verifier policy. No v1.1 extension was required for the scanner.

## M19 — Projects and modules

- Keep the author's root and contract defaults. Extend `levy.toml` with the
  [project schema](PROJECTS.md), parsed in `levy-sema` using the Rust standard
  library. Accept empty root markers and validate every declared dependency.
  Configuration errors use E0905, executable/library misuse E0906 and the
  v1 verifier restriction E0809.
- Use the primary package's profile for the whole program. CLI overrides
  take precedence over profile settings and then `[build]`. Explicit source
  builds retain the working-directory output convention; project output is
  rooted at the manifest. `run` uses a temporary executable.
- Resolve each local dependency from its declaring package. Cache canonical
  files and use DFS postorder for import binding, global type inference and
  initialization. This preserves definition IDs and handles shared modules.
- `pub import` forwards existing bindings. A file path wins over an exported
  module path, and every additional segment must be public. Keep `export fn`
  for the C ABI. Libraries are source dependencies; their standalone build
  produces a relocatable object for C interop.

## M20 — Standard library projects

- Move the four M16 implementations into [library projects](../std/README.md)
  under `std/<name>/`. Keep the public module names and function signatures.
  Each package uses the M19 manifest format and resolves its own local imports
  and dependencies. The consumer still selects the compilation profile.
- Keep the M16 search order. Within each candidate directory prefer a project
  manifest, then accept a legacy flat source file. Diagnose an invalid selected
  project instead of looking elsewhere. Share the canonical file cache and
  import cycle checks between the application and all standard projects.
- Preserve relative entry paths for `LEVY_STD_DIR=std` so the bootstrap C
  contains reproducible `#line` paths. Extend parser test discovery recursively
  to cover every relocated source and local test. No fixtures were retargeted.
