# Progress

Last updated: M0–M20 integrated. See [standard library projects](../std/README.md),
[projects and modules](PROJECTS.md),
the [bootstrap plan](BOOTSTRAP.md) and
[benchmark harness](../benchmarks/README.md).

## Baseline (committed M0–M5)

- M0 `3e18946`, M1 `8d5baf5`, M2 `b193bbf`, M3–M4 `092ad8c`, M5 `a4301b6`.
- Baseline command: `export PATH="$HOME/.cargo/bin:$PATH"; cargo test --workspace`
- Baseline result: 30 tests passed, 0 failed (diag 2, lexer 7, parser 6,
  parser-spec 2, levyc 13).
- Runtime strict compile passed for `levy_rt.c` and `levy_contract.c`.
- Grammar checker: 126 rules, no left recursion, 25 spec blocks parsed,
  6 known-informative blocks, 0 unexpected failures.

## Author-decision pass (commit after baseline)

Implemented and tested:
- Module root discovery: nearest ancestor `levy.toml`, else entry folder;
  `--root <dir>` override. Test: `module_root_levy_toml_discovery_and_override`.
- `usize`/`isize` pointer width in sema; untyped integer literal default `i32`
  (fallback `u32 -> i64 -> u64`).
- `--release` default contracts `requires`, debug default `full`; test
  `contract_mode_defaults_by_build`. Spec §12.4/§12.7 text edited and logged.
- f64 `str` formatting `%.17g` (f32 remains `%.9g`).
- `as` casts: range-checked/trap in debug, deterministic wrap/truncate in
  release; `as!` always wraps; `to.[T](x)` always checked; `wrap.[T](x)` always
  wraps; float-to-int saturating with NaN -> 0; float `%` Euclidean with
  div-by-zero abort and `-lm` link.
  Tests: `run_casts_fixture`, `run_checked_cast_traps_in_debug`, plus existing
  arithmetic/overflow/release-wrap tests.

Verification after pass:
- `cargo test --workspace`: 34 tests passed, 0 failed
  (diag 2, lexer 7, parser 6, parser-spec 2, levyc 17).
- Generated C still compiles under `-std=c11 -Wall -Wextra -Werror`.

Remaining from author decisions at baseline:
- Composite Rust-debug formatting (`Point { .. }`, `Circle(..)`, tuples,
  arrays) awaits M6/M7 value codegen and M16 `str` builder.
- `Sender`/`Receiver` queue split awaits M14.
- `assert` prove policy awaits v2 verifier; v1 rejects `prove` with E0809.
- Type-level decidable fragment awaits M12.

## Milestone status

| Milestone | Status | Notes |
|---|---|---|
| M0–M5 | Done | Baseline tests pass; casts/root/contract defaults strengthened. |
| M6 | Done | Aggregate type table in `levy-ir`, packed/tuple/fixed-enum layouts, extern natural layout, defaults/`..`, safe byte access, composite debug printing/equality, match bindings/guards, recursive-value rejection. Tests: `run_aggregates_fixture`, `aggregates_sanitized_with_multiple_c_compilers`, `sema_recursive_value_diagnostic`. |
| M7 | Done | `[T; N]`, `[..N]T`, and `[:]T` slices are lowered and code-generated as packed byte-layout aggregates (with `SliceU8` fast path for `[:]u8`), with array literals/repeat, slicing/coercion, indexing read/write, `.len`, `for` iteration, `sizeof`, recursive formatting/equality, runtime `levy_bounds_abort`, and simple range-index BCE. `[..]T`/`[]T`/`[+]T`/`[+-]T` remain honest E1009 M8 diagnostics. Tests: `codegen_arrays_ir_snapshot`, `run_arrays_fixture`, `arrays_sanitized_with_multiple_c_compilers`, `run_bounds_abort_fixture`, `run_slice_bounds_abort_fixture`, `bce_omits_bounds_check_in_generated_c`, plus IR `bce_*` unit tests. |
| M8 | Done | Compiler-assigned per-local data stacks with bump allocation and scope rewinds, 32-byte dynamic-array headers (`[]T`/`[..]T`/`[+]T`/`[+-]T`) over stack storage, runtime mmap reservations + guard-page abort (malloc fallback), grow/pop/append/truncate/reserve/capacity/is_empty/index_of methods, NRVO destination-stack parameter, deep `copy` for non-fixed containers with shallow slice-header copy, root/liveness analysis (R1–R4/R6 best-effort) and E0101/E0104/E0107/E0201/E0503 diagnostics. Tests: `run_dyn_arrays_fixture`, `run_stack_overflow_abort_fixture`, `dyn_arrays_sanitized_with_multiple_c_compilers`, five `diagnostic_m8_*` snapshots, ten `levy-analysis` M8 tests. Variable-mode enums remain E1009 M7. |
| M9 | Done | Optionals/error unions/`?`/`??`/`!`/defer/multi-frame bail, fixtures and abort tests; see M9 notes below. |
| M10 | Done | Whole-program generic/const-generic specialization queue, generic structs/enums, closures into `[F: fn(...)]` HOFs with capture refs, E0601 escapes, monomorphized IR names. Tests: `run_m10_generics_fixture`, `run_m10_const_generics_fixture`, `run_m10_closures_fixture`, `m10_monomorphized_ir_names`, `m10_sanitized_with_multiple_c_compilers`, and M10 diagnostics fixtures. |
| M11 | Done | Contract/refinement/purity checker, loop invariants/decreases, `assert`, `spec fn` inlining/erasure, contract table and `LEVY_CHECK` sites, `old` snapshots, `result`/`err`, `ensures_err`, modes off/requires/full, exact violation output, E0801–E0808/E0810/E0811. Tests: `run_m11_contracts_fixture`, `m11_contract_diagnostics`, `m11_examples_12_7_programs`, `m11_contract_mode_matrix`, `m11_binary_mode_tag_inspection`, `m11_spec_fn_erasure_and_generic_contract_table`, `m11_sanitized_with_multiple_c_compilers`. |
| M12 | Done | Exact-width fragment evaluation, refined aliases and destination checks, value-indexed arrays, const-generic substitution, E0804 diagnostics and contract mode tests. See M12 integration notes below. |
| M13 | Done | `Pool[T]`/`T@` layouts, generational freelist runtime, checked methods/indexing, compile-time interior-ref checks, fixtures/abort/diagnostic tests; see M13 notes below. |
| M14 | Done | Isolated `thread fn` programs, `spawn`/`spawn_contained`/`wait`/`wait_msg`, mutex/condvar queues with refcounted split `Sender[T]`/`Receiver[T]` endpoints, Flat/cyclic checks, flat serialization of non-fixed values, per-worker mutable-global snapshots, contained abort capture, and strict gcc+clang sanitizer coverage. See M14 notes below. |
| M15 | Done | `extern fn`, `extern "lib"` blocks/direct declarations, `= "symbol"` renames, `export fn`/`export "c_sym"`, C-ABI boundary diagnostics, ABI wrapper codegen for primitives/structs/arrays/refs/slices/bools/`c_ptr`, `levy_init`/`levy_exit`, `--header`, and link-library flags. Tests: `run_ffi_libc_fixture`, `ffi_header_snapshot`, `ffi_interop_sanitized_with_multiple_c_compilers`, `m15_boundary_types_diagnostic`, `m15_declaration_errors_diagnostic`. |
| M16 | Done | Real Levy `std::str`, `std::arr`, `std::io`, and `std::thread` implementations loaded by the module loader; dynamic variadic `str`/`format` builders; hidden minimal runtime primitives for IO/parse/thread; §10.1/10.2/10.4/10.5 examples and stdlib fixtures; integrated with M14 thread/queue support. Tests: `run_m16_str_fixture`, `run_m16_arr_fixture`, `run_m16_io_fixture`, `run_m16_io_streams_fixture`, `run_m16_format_variadic_fixture`, `run_m16_stdlib_unit_fixture`, `run_m16_spec_section10_examples`, `m16_sanitized_with_multiple_c_compilers`. |
| M17 | Done | All 20 §11 examples, `levyc --explain`, recovery corpus, seven §12.6.2 runtime checks. |
| M18 | Done | Levy lexer, shared vectors, deterministic stage-0 build, feature gaps, acceptance criteria and §13 v1 dispositions in [BOOTSTRAP.md](BOOTSTRAP.md). |

## M6 aggregate architecture (landed)

- `levy-ir` now carries `IrProgram::aggregates` and `IrType::Agg(u32)`:
  - default structs/tuples are packed declaration-order byte layouts
    (`unsigned char _b[N]`, alignment 1);
  - fixed enums use `u8` tag for <=256 variants (`u16` beyond), packed payload
    at `payload_offset`, max payload size;
  - `extern struct` uses C natural alignment/padding and generated
    `_Static_assert`s for size and field offsets.
- Codegen emits named aggregate typedefs and `memcpy`-based field/argument
  helpers (`levy_read_*`/`levy_write_*`, plus `levy_load8`/`levy_store8`);
  all field reads/writes, aggregate copies, and accesses through nested packed
  layouts avoid unaligned direct C accesses. `str` renders Rust-debug style
  composites; `==`/`!=` use generated recursive equality helpers.
- Lowering supports struct/tuple/enum literals, declaration-order field
  defaults and `..` fill (structs and enum struct variants), field and tuple
  assignment/compound assignment, let destructuring (tuple/nested/struct),
  `if let`, `match` with enum/tuple/int/range/string/bool patterns, guarded
  arms, bindings, or-pattern expansion, and `default.[T]()` (type zero value).
- Sema checks struct and enum-variant field defaults, resolves struct literal
  definitions/variants and shorthand pattern fields, allows composite `str`
  formatting, and rejects direct infinite-size recursive value types (IR also
  guards interning). Fixed-mode enums only: variable-mode `Enum..` remains an
  honest E1009 M7 diagnostic.
- Tests:
  - `cargo test --workspace`: 37 passed, 0 failed
    (diag 2, lexer 7, parser 6, parser-spec 2, levyc 20).
  - `aggregates_sanitized_with_multiple_c_compilers` compiles the aggregate
    fixture with both `gcc` and `clang` under
    `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
    -fno-sanitize-recover=all`, runs it, and checks output. It covers
    unaligned `i64`/`u16`/slice access in packed nested structs, extern layout
    offset asserts, fixed enums, tuples, defaults, match guards/bindings, and
    composite `str`.
  - `sema_recursive_value_diagnostic` checks E1001.
- Known M6 limits (honest diagnostics or deferred milestones):
  - variable-mode enums (`Shape..`) -> E1009 M7;
  - arrays/slices (`[..]`, indexing, `.len`) -> E1009 M7;
  - references/roots (`&`) -> M8; optionals/error unions/bail -> M9;
  - composite `str` uses the existing fixed 1024-byte buffer (truncates
    safely; real builder in M16). `default.[T]()` returns the spec type
    default (e.g. `0`), not declared struct field defaults; `..` uses declared
    defaults.
  - `str` rejects unsupported field types with normal sema E1004; several
    types are only printable once their milestone lands.

## M7 array/slice architecture (landed)

- `levy-ir` extends `IrAggKind` with `Array`, `Bounded`, and `Slice`
  layouts and exports `array_like_info`:
  - `[T; N]` is a packed byte array of `N * sizeof(T)` bytes;
  - `[..N]T` is a packed length prefix (`u8`/`u16`/`u32`/`u64`, smallest
    fitting `N`) followed by `N` element slots;
  - `[:]T` / `[:]const T` use a 16-byte `{ data, len }` layout; `[:]u8` uses
    the runtime `levy_slice` fast path.
- Lowering handles array list/repeat literals, fixed/bounded type shapes,
  array/slice indexing (read and write), slices `lo..hi`, `lo..=hi`, `..`,
  `.len`, `sizeof`, `for` iteration (by value for fixed elements; optional
  index binding), and implicit array/bounded/slice-to-slice coercions at
  let/assignment/return/call/struct-field/enum-variant/tuple/equality sites.
- Codegen emits safe unaligned `memcpy` accesses for elements and slice
  descriptors, bounds checks calling `levy_bounds_abort(__FILE__, __LINE__)`,
  Rust-debug formatting (`[1, 2, 3]`) and recursive equality for arrays,
  bounded arrays, and slices. `[:]u8` strings keep byte-slice printing.
- BCE (bounds-check elimination) elides checks for simple non-inclusive range
  loops whose index is the loop variable and whose bound is a constant or a
  fixed/slice `.len` of the same immutable binding (`for i in 0..a.len {
  x += a[i]; }` emits `index_nocheck` and no `levy_bounds_abort` call).
  Other ranges keep checked indexing.
- Sema fixes: fixed-element array/slice `for` bindings are by value in M7;
  `for &x` reports E1009 M8; array repeat counts must be compile-time
  constants; bounded literals check length/repeat count against capacity;
  arrays/slices (including non-`u8` slices) are printable recursively; range
  literal bounds adapt to the opposite bound's integer type (so `0..a.len`
  works).
- Known M7 limits (honest diagnostics or deferred milestones):
  - `[..]T`, `[]T`, `[+]T`, `[+-]T` value shapes and their grow/push/pop
    methods await M8 data stacks/root inference and report E1009 M8;
  - references and mutable slice aliasing/root lifetime analysis are M8;
  - slice literals use a function-block backing temporary (root/escape rules
    must be enforced by M8 analysis);
  - variable-mode enums remain E1009 M7 until their layouts land.
- Test fixture `tests/diagnostics/not_implemented` now targets the still
  unimplemented M8 `[..]i32` shape (the previous M7 array fixture now succeeds).

## M8 growable arrays, data stacks, and roots (landed)

- `levy-analysis` builds a `StackPlan` assigning each non-fixed local its own
  static data-stack id plus one shared temporary stack per function; fixed
  locals use native storage. Generated C saves/restores stack tops at block
  exit (`levy_stack_restore`), and `continue`/`break` paths rewind active
  loop-scope stacks before jumping; functions with non-fixed return values
  take a hidden destination-stack parameter for NRVO (`RET_DST_STACK`).
- Dynamic array headers are 32-byte packed aggregates
  `{ data @0, len @8, cap @16, stack_id @24 }`:
  - `[]T` is frozen at construction (preallocated capacity, no growth);
  - `[..]T` is bounded runtime-capacity mutable-in-place;
  - `[+]T` is grow-only bump allocation (shrink rewinds only when safe);
  - `[+-]T` is grow-shrink (fixed elements only; views cannot be stored in
    containers).
  `[..N]T` bounded fixed-capacity arrays share the same grow/pop methods.
- Methods implemented end-to-end: `push`, `append`, `pop`, `pop_n`,
  `truncate`, `clear`, `reserve`, `capacity`, `is_empty`, `index_of`, plus
  `for`/`for &x` binding rules and slice/bounded/dynamic coercions.
- Runtime `levy_rt.c` now reserves 16 MiB per stack via POSIX
  `mmap` with a `PROT_NONE` guard page where available, falling back to
  `malloc`; stack exhaustion aborts through `levy_stack_overflow_abort` with
  `data stack overflow`. Bounds/pop-empty/capacity aborts are link-safe.
- `levy-analysis` tracks reference/slice root sets across locals, borrows,
  slice/index/field expressions, calls returning views, and composite/container
  storage, plus last-use spans and view-creation origins for shrink checks.
  Balanced local `truncate(mark)` calls (where `mark = arr.len` was captured
  earlier) permit views created before `mark` and still reject later views.
  Storing the grow-shrink array handle `&[+-]T` itself (for example in a
  `WalkCtx`) is allowed, while element references/slices into it remain
  forbidden. Diagnostics implemented:
  - E0101 reference outlives owning root / temporary-view escape (R1/R2);
  - E0104 shrink of `[+]T`/`[+-]T` while a view is live (R3/R4);
  - E0107 storing a view into `[+-]T` inside a struct/tuple/enum/array/pool (R4);
  - E0201 implicit copy of non-fixed lvalues (sema);
  - E0503 non-fixed local live across a recursive call / local ref stored in
    recursive function containers (R6).
- Sema/codegen support added for `&arr` -> `[:]T` when mutable (and
  `&const arr` -> `[:]const T`), writable `*x` vs `&const` refs, mutable vs
  const slice element assignment, `copy(x)` (deep clone for non-fixed
  containers; shallow fat-pointer header for slices), and
  `index_of(&elem)`.
- Known M8 limits (honest/reported):
  - variable-mode enums (`Enum..`) remain E1009 M7; consequently R5 is only
    enforced as far as fixed-mode enums/disallowed interior-ref patterns are
    checked;
  - balanced `[+-]` shrink exceptions are recognized for local
    `truncate(mark)` calls where `mark = arr.len`; cross-function shrink effect
    summaries and dynamic balanced-length propagation are not inferred;
  - recursive local temporary views (non-local temporaries) are checked
    conservatively;
  - arrays whose element type is itself resizable (`[+][+]T`) are accepted as
    an extension, but the spec's one-resizable-value-per-stack invariant is
    only guaranteed for locals and resizable struct tail fields; growing a
    non-top inner resizable element may relocate its backing buffer.

## Commands run (latest)

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
./target/debug/levyc run tests/run/dyn_arrays/input.levy
./target/debug/levyc run tests/run/stack_overflow/input.levy
./target/debug/levyc check tests/diagnostics/m8_outlives/input.levy
./target/debug/levyc check tests/diagnostics/m8_shrink/input.levy
./target/debug/levyc check tests/diagnostics/m8_store_ref/input.levy
./target/debug/levyc check tests/diagnostics/m8_implicit_copy/input.levy
./target/debug/levyc check tests/diagnostics/m8_recursive_local/input.levy
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_clang.o
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_clang.o
python3 tools/check_grammar.py
```

M8 test result: 63 tests passed, 0 failed (diag 2, ir 2, levy-analysis 10,
lexer 7, parser 6, parser-spec 2, levyc 34). The dyn_arrays fixture compiles
and runs under both `gcc` and `clang` with
`-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
-fno-sanitize-recover=all`. Stack overflow fixture expects
`data stack overflow` abort. `tests/diagnostics/not_implemented` now targets
M9 `??` optional coalescing.

## M9 optionals, error unions, `defer`, and multi-frame `bail` (landed)

- `T?` and `T ! E` compile to packed tagged aggregates (tag byte at offset 0:
  optionals `0 = null`, `1 = Some`; error unions `0 = Err`, `1 = Ok`; payload
  at offset 8). Constructors `Some`/`Ok`/`Err`, `null`, implicit `T -> T?`
  promotion, error-union auto-wrap on `return` when `T != E`, `if let`,
  `while let`, `guard let`, `guard cond`, and exhaustive `match` patterns over
  `Some`/`null`/`Ok`/`Err` (including nested enum error payloads) are
  implemented end-to-end.
- `?` propagates `null` from optionals or `Err(e)` from error unions after
  running active defers and restoring data stacks; the enclosing return type
  is checked by sema (exact error type). `!` unwraps both forms and aborts with
  a formatted runtime diagnostic containing file/line and the error value.
  `??` is right-associative, short-circuiting, and accepts either the inner
  value type or diverging jump expressions (`return`, `bail`, `break`,
  `continue`).
- `defer` bodies are tracked per lexical block/loop/function scope and run in
  LIFO order on normal block exit, early `return`, `?` propagation, `break`/
  `continue`, and `bail` unwinding. Defers run before data-stack restores and
  before the function's bail frame is popped. `break`/`continue` inside loops
  unwind the active loop-scope defers before restoring loop-scope stack marks.
  Defers cannot contain `return`/`break`/`continue`/`bail`/`?` nor call
  functions that may `bail` past them (E0703).
- `bail expr to target` uses `levy_ctx.err_target` plus a linked stack of
  active `levy_bail_frame` records (`target_id`, slot pointer, slot capacity)
  so nested and recursive targets catch the innermost matching active frame.
  Intermediate frames check `ctx->err_target` after every call, run their
  active defers in LIFO order with the in-flight target masked while cleanup
  runs, restore stack marks, pop their frame, and propagate a zero return.
  A runtime safety fallback aborts if no active target frame exists.
- Static validation implemented: E0702 call-graph path check for uncaught
  `bail ... to` targets, and E0703 defer-jump / defer-bailing-callee checks.
  Analysis walkers now visit M9 constructs (`defer`, `guard`, `while let`,
  `if let`, `?`, `!`, `bail`, coalescing) so stack plans and view-root checks
  do not skip them.
- codegen centralizes all function exits in `emit_cleanup_and_return`; a
  marked M11 contract hook sits at the top of that helper so `ensures` /
  `ensures_err` can be emitted before active defers and stack restores while
  `result` and `&T` parameters remain alive.
- M9 fixtures added: `tests/run/m9_optionals_errors` and
  `tests/run/m9_defer_bail` (both also compiled/run under gcc+clang with
  `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
  -fno-sanitize-recover=all`), abort fixtures
  `tests/run/m9_unwrap_err_abort` and `tests/run/m9_unwrap_null_abort`, and
  diagnostics `tests/diagnostics/m9_uncaught_bail`,
  `tests/diagnostics/m9_defer_jump`, `tests/diagnostics/m9_defer_call`.
  `tests/diagnostics/not_implemented` was retargeted from M9 `??` to the
  remaining M10 generic-function fixture.
- Known M9 limits (honest/deferred): closure bail paths and function values
  await M10; contract exit checks (`ensures`/`ensures_err`) await M11 (only
  the deterministic ordering hook exists now); `guard cond;` without `else`
  aborts at runtime like an assertion; `str(...)` does not format whole
  optional/error-union values directly (use pattern matching/`!`); error-union
  `?` assumes matching error type layout, which sema enforces by exact type
  equality.

### M9 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -q --workspace
./target/debug/levyc run tests/run/m9_optionals_errors/input.levy
./target/debug/levyc run tests/run/m9_defer_bail/input.levy
./target/debug/levyc run tests/run/m9_unwrap_err_abort/input.levy
./target/debug/levyc run tests/run/m9_unwrap_null_abort/input.levy
./target/debug/levyc check tests/diagnostics/m9_uncaught_bail/input.levy
./target/debug/levyc check tests/diagnostics/m9_defer_jump/input.levy
./target/debug/levyc check tests/diagnostics/m9_defer_call/input.levy
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_clang.o
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_clang.o
python3 tools/check_grammar.py
```

M9 test result: 71 tests passed, 0 failed (diag 2, ir 2, levy-analysis 10,
lexer 7, parser 6, parser-spec 2, levyc 42). Grammar checker: 31 spec blocks,
25 parsed, 6 known-informative, 0 unexpected failures.


## M10 generics, const generics, and closures (landed)

- Generic functions, structs, enums, and const-generic parameters are
  monomorphized through a sema instantiation queue. Template bodies are
  symbolically checked; concrete call sites infer type and const arguments,
  explicit `.[T, const N]` arguments are supported (including named consts,
  arithmetic expressions, and partial prefix inference), and synthetic concrete
  definitions are emitted with mangled names such as `id_i32_3`,
  `opt_or_i32_6`, and `map_i32_i32_fn_i32_i32_7__fn10`. Generic struct/enum
  layouts, literals, constructors, field access, and patterns substitute
  `GenericArg` metadata end-to-end; nested const-generic type applications such
  as `Arr[T, const N]` preserve symbolic const parameters until specialization.
- Const generics support `fn first[T, const N: usize](a: [T; N])`, inference
  from `[T; N]` arguments, explicit `const` arguments, repeat/array lengths
  using `N`, and E0804 diagnostics for negative const arguments, negative array
  lengths, and non-fragment bounds. `[T; N]` and generic structs/enums work in
  both inferred and explicit forms.
- Compile-time closures and named functions work as arguments to generic
  `[F: fn(...)]` HOFs. Closure helpers are specialized with hidden `&T` capture
  parameters; captured reads/writes, nested closures, direct-called closures,
  zero-argument closures, explicit `return` inside closure block bodies, and
  `bail ... to` from a closure to an active enclosing target all lower and run
  correctly. Call lowering forwards capture references at nested HOF boundaries;
  closures capturing `[+]T` mutate the caller's array through the capture ref.
- E0601 rejects escaping closures and function items in bindings, assignments,
  returns, struct fields, arrays, tuples, comparisons, casts, globals, and
  ordinary function arguments; `fn(...)` types outside generic parameter bounds
  are rejected with E0601. Generic call diagnostics cover missing inference,
  wrong generic argument arity, callable signature mismatch, and const errors.
  Re-checked cloned specialization/closure bodies deduplicate identical
  diagnostics.
- M9 `bail ... to` analysis now resolves calls through monomorphized synthetic
  targets and skips generic templates, so bail inside specializations and
  closure helpers validates against the real runtime frames.
- M10 fixtures: `tests/run/m10_generics`, `tests/run/m10_const_generics`,
  `tests/run/m10_closures` (all also compiled and run under both `gcc` and
  `clang` with `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
  -fno-sanitize-recover=all`); diagnostics
  `tests/diagnostics/m10_escape_closure`,
  `tests/diagnostics/m10_escape_contexts`,
  `tests/diagnostics/m10_generic_errors`,
  `tests/diagnostics/m10_const_errors`. `tests/diagnostics/not_implemented`
  was retargeted from the implemented generic-function fixture to M11
  `assert` in a separate commit documented in `docs/DECISIONS.md`.
- Known M10 limits (honest/deferred): generic methods / type-applied
  constructors other than enum constructors and generic functions report E1009
  M10 (e.g. future `Pool.[T].new()` style calls are implemented with M13/M14);
  `std::arr` declarations have no bodies until M16 (M10 HOF fixtures define
  local generic HOFs); function values are intentionally compile-time-only and
  rejected everywhere else; generic function items cannot be stored as runtime
  function pointers (v2). Closures capture by reference under M8 root rules;
  closure helper synthesis is compile-time-only and does not create heap
  closures.

### M10 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -q --workspace
./target/debug/levyc run tests/run/m10_generics/input.levy
./target/debug/levyc run tests/run/m10_const_generics/input.levy
./target/debug/levyc run tests/run/m10_closures/input.levy
./target/debug/levyc check tests/run/m10_generics/input.levy --emit-ir
./target/debug/levyc check tests/diagnostics/m10_escape_closure/input.levy
./target/debug/levyc check tests/diagnostics/m10_escape_contexts/input.levy
./target/debug/levyc check tests/diagnostics/m10_generic_errors/input.levy
./target/debug/levyc check tests/diagnostics/m10_const_errors/input.levy
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_clang.o
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_clang.o
python3 tools/check_grammar.py
```

M10 test result: 80 tests passed, 0 failed (diag 2, ir 2, levy-analysis 10,
lexer 7, parser 6, parser-spec 2, levyc 51). Grammar checker: 31 spec blocks,
25 parsed, 6 known-informative, 0 unexpected failures. M10 run fixtures compile
and run under both gcc and clang with strict C11 + ASan/UBSan.

### M11 preparatory fixture retarget

`tests/diagnostics/not_implemented` was retargeted in a separate commit from
the now-implemented M11 `assert true;` fixture to the still-unimplemented M14
`thread fn` worker declaration, preserving the E1009 regression without
weakening or skipping it.


## M11 contracts, refinements, purity, loop contracts, and build modes (landed)

- Sema resolves refinement aliases (including generic specializations), function
  contract clauses (`requires`/`ensures`/`ensures_err`), loop contracts
  (`invariant`/`decreases`), `assert`, `old(...)`, `result`, and `err`, with
  exact source-span expression text retained for the contract table. The
  decidable-fragment checker validates contract predicates, refinement
  predicates, type-level bounds, and `spec fn` bodies; contract expressions and
  `pure`/`spec` bodies reject impure calls, mutation, unsupported control flow,
  and escaping local allocations/references. Diagnostics E0801–E0808, E0810,
  and E0811 are emitted with spec-style messages/notes/help.
- `spec fn` calls are inlined into contract expressions and their bodies are
  erased from the generated binary (calling a `spec fn` from runtime code is
  E0806). Generic monomorphizations clone their contracts and emit source-level
  function names in the contract table.
- IR lowers checked contract sites with deterministic table ordering (parameter
  refinements, `requires`, loop invariants, decreases pairs, `ensures`, then
  `ensures_err`), deduplicated `old` snapshots taken after entry refinements and
  `requires`, return refinements, error-exit matching for `ensures_err`, and
  loop invariant/decreases metadata for `while`, `while let`, range `for`, and
  foreach loops.
- Codegen emits the `LevyContract` table and `LEVY_CHECK` sites gated by build
  mode (`off` skips contract checks but still records the table; `requires` runs
  entry refinements/`requires`; `full` runs all checks). `assert` remains active
  in every mode. Contract violations print the exact `levy: contract violation
  (mode=...)` header and indented `blame`, `check`, `function`, `expr`, and
  `location` lines, flush stdout, and hard-abort without running `defer` or
  stack restores. Exit checks run before defers/restores; error exits run
  matching `ensures_err`; intermediate bail propagation preserves M9 ordering.
- Runtime `levy_contract.c` implements contract modes/tags, contract table
  helpers/kinds, per-thread (`_Thread_local`) failure handler, and snapshots;
  strict C11 compilation with `-Wall -Wextra -Werror` and ASan/UBSan passes
  under both `gcc` and `clang`.
- M11 fixtures/tests: `tests/run/m11_contracts` (deposit/sum/all_pos/drain/
  inc_pos/range/foreach/div plus ref-param `old` and `while let` contracts);
  diagnostics `tests/diagnostics/m11_e0801` through `m11_e0808`, `m11_e0810`,
  and `m11_e0811`; snapshot tests for all seven §12.7 examples, the
  off/requires/full mode matrix, always-active `assert`, binary mode
  tags/symbols, spec-fn erasure and generic contract-table naming, and strict
  sanitized runs under both C compilers.
- Known M11 limits (honest/deferred): `--contracts=prove` remains rejected with
  E0809 until the v2 verifier; contract/refinement diagnostics are compile-time
  checks in all modes but runtime assumptions are only enforced according to the
  selected mode. M12 validates refinement expressions and checks values at
  runtime. Static proofs are deferred to v2. Closure and generic bail paths remain limited
  to the existing M9/M10 semantics.

### M11 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo build -q -p levyc
cargo test -q --workspace
./target/debug/levyc run examples/12_7_1_bank.levy
./target/debug/levyc run examples/12_7_2_sum.levy
./target/debug/levyc run examples/12_7_3_allpos.levy
./target/debug/levyc run examples/12_7_4_fixed.levy
./target/debug/levyc run examples/12_7_5_div.levy
./target/debug/levyc run examples/12_7_6_bank_fail.levy
./target/debug/levyc run examples/12_7_7_proof_fail.levy
./target/debug/levyc run tests/run/m11_contracts/input.levy
./target/debug/levyc check tests/diagnostics/m11_e0801/input.levy
clang/gcc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all ...
python3 tools/check_grammar.py
```

M11 test result: 87 tests passed, 0 failed (diag 2, ir 2, levy-analysis 10,
lexer 7, parser 6, parser-spec 2, levyc 58). Grammar checker: 31 spec blocks,
25 parsed, 6 known-informative, 0 unexpected failures. All M11 fixtures and
§12.7 examples compile under both gcc and clang with strict C11 + ASan/UBSan.

## M13 pools and generational handles (landed)

- `T@` is a 16-byte packed handle `{ pool_id: u64 @0, index: u32 @8,
  gen: u32 @12 }`. `T@?` uses the same 16 bytes with no tag: `gen == 0`
  denotes `null`, while live generation numbers are odd starting at 1.
  Handle equality is bytewise over the 16-byte token; handles are Flat values
  and can be copied, compared, and stored in structs, arrays, optionals, and
  other pools, including cyclic `Node { next: Node@? }` graphs.
- `Pool[T]` uses a 40-byte packed header `{ base @0, len @8, free_head @16,
  pool_id @24, stack_idx @32 }` backed by the pool's compiler-assigned data
  stack. Slots have `gen` at offset 0 and payload at offset 4 with stride
  `4 + max(sizeof(T), 4)`; freed slots store `next_free` at offset 4 and push
  onto an intrusive freelist. Allocation reuses the freelist first, otherwise
  bumps the grow-only stack. Generations advance `1 -> 2 (free) -> 3 (live)`
  on reuse; freeing at `>= 0xFFFFFFFE` permanently retires the slot to avoid
  ABA wraparound. `clear` advances every live generation and rebuilds the
  freelist while skipping retired slots.
- Runtime helpers implement the exact §5.3 stale-handle checks:
  `gen != 0 && (gen & 1) == 1`, matching nonzero `pool_id`, `index < len`, and
  matching slot generation. Checked indexing and `free` abort with the exact
  31-byte message `stale or mismatched pool handle`; `get`/`get_const` return
  `null`, and `valid`/`try_free` return `false` for stale, null, cross-pool,
  double-freed, or cleared handles.
- Sema/lowering implement `Pool.[T].new()`, `alloc`, `get`, `get_const`,
  `valid`, `free`, `try_free`, and `clear`, including `pool[h]` read/write/
  compound-assignment places and `&const` receiver checks. `Pool[T]` rejects
  non-Fixed `T` after declarations, bodies, and generic instantiations are
  checked (E1004). Analysis records pool free/try_free/clear events and tracks
  `&T` roots produced by `&pool[h]` and `pool.get`/`get_const`, including
  pattern bindings and references through `&Pool` aliases; calls that free
  while such a view is live report E0104. `&Pool[T]` handle references are not
  treated as interior element views.
- M13 fixtures: `tests/run/m13_pools` covers the exact §10.3 program plus
  const lookup, copied/optional/stored handles, generation reuse, cross-pool
  `valid`/`try_free`, `clear`, and function passing through `&Pool[T]` and
  `&const Pool[T]`; abort fixtures `m13_pool_stale`, `m13_pool_cross`,
  `m13_pool_double_free`, `m13_pool_null`, and `m13_pool_clear_abort`; and
  diagnostics `m13_pool_nonfixed`, `m13_pool_free_borrowed`,
  `m13_pool_get_borrowed`, and `m13_pool_try_free_borrowed`. All run/abort
  fixtures are also compiled and run with gcc and clang under
  `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
  -fno-sanitize-recover=all`.

## M14 threads and queues (landed)

- `thread fn` workers are lowered as independent program instances with their
  own `levy_ctx` and statically computed data stacks (plus one dedicated stack
  for unpacked dynamic arguments/global snapshots). `spawn`/`spawn_contained`
  support non-fixed Flat arguments and mutable global snapshots through
  generated contiguous flat size/pack/unpack helpers; each worker gets a private
  copy of all referenced mutable globals (including growable arrays), while
  parent and sibling workers remain isolated. `wait`/`wait_msg` join workers;
  invalid and self waits abort; default workers abort the process on failure,
  while contained workers capture the diagnostic message and abort only that
  worker.
- Queues use a portable C11 mutex/condvar ring buffer with atomic reference
  counts in `levy_queue` (`rc`, `sender_refs`, `receiver_refs`, `elem_size`,
  `limit`, `impl`). Unified `Queue[T]` supports `new`, bounded (clamped to
  bounded capacity with `<= 0` aborts), `put`, `get`, `poll`, `get_timeout`,
  `limit`, `len`, `sender`, `receiver`, `split`, and `close`. Split
  `Sender[T]`/`Receiver[T]` endpoints support `new`/`bounded`, `send`/`recv`,
  `try_get`/`recv_timeout`, `sender`/`receiver`/`split`/`close`, are moved
  rather than copied, retain refcounts across spawn/queue transfers, and close
  the queue when all senders drop. Non-fixed Flat queue payloads are serialized
  into heap entries via generated flat helpers and unpacked onto the receiver's
  data stack.
- Sema enforces Flat (`Send`) on thread arguments, mutable globals accessed by
  workers, and queue element types (references, slices, pools, raw pointers,
  function values rejected); cyclic queue types such as
  `struct M { q: Queue[M] }` are rejected while finite reply handles like
  `Queue[Queue[T]]` are allowed. Endpoint uses after move report E1004. Thread
  workers still reject generics, non-unit returns, and escaping `bail` targets.
- Contract `assert` sites are emitted as `LEVY_CONTRACT_ASSERT` entries in
  every contract mode (including release) with exact formatted failure output;
  contained workers route `assert` and runtime aborts through the thread-local
  violation slot and `wait_msg` buffer. Runtime queue timeouts use a consistent
  realtime deadline clock, and `runtime/levy_rt.c` plus generated C compile
  warning-free under `-std=c11 -Wall -Wextra -Werror` with gcc and clang.
- `examples/06_thread_pool.levy` runs to `grand_total = 1550` (loop id cast to
  `i64` for the existing range default `i32`).
- M14 fixtures added: `tests/run/m14_thread_pool`,
  `tests/run/m14_threads`, `tests/run/m14_queues`, `tests/run/m14_split`,
  `tests/run/m14_contained`, `tests/run/m14_reply_queue`,
  `tests/run/m14_assert_failure`, `tests/run/m14_spawn_abort`; diagnostics
  `tests/diagnostics/m14_non_flat`,
  `tests/diagnostics/m14_cyclic_queue`,
  `tests/diagnostics/m14_moved_endpoint`,
  `tests/diagnostics/m14_non_flat_global`. Tests:
  `run_m14_thread_pool_fixture`, `run_m14_threads_fixture`,
  `run_m14_queues_fixture`, `run_m14_split_fixture`,
  `run_m14_contained_fixture`, `run_m14_reply_queue_fixture`,
  `run_m14_assert_failure_fixture`, `run_m14_spawn_abort_fixture`,
  `m14_asserts_stay_enabled_in_release`, `m14_diagnostics`,
  `m14_sanitized_with_multiple_c_compilers`. The sanitizer test compiles and
  runs all six success fixtures with both gcc and clang using
  `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
  -fno-sanitize-recover=all -pthread -lm`.
- Known M14 limits (honest): unified `Queue` locals remain in the runtime
  queue registry until process exit rather than eager scope release, so
  `.sender()`/`.receiver()`/`.split()` on an already-unified queue relies on
  explicit `.close()` to close early; mutable non-Flat globals are rejected,
  while immutable non-string non-Flat globals are shared by shallow copy rather
  than snapshotted; endpoint payloads never dequeued from `Queue[Sender[T]]` /
  `Queue[Receiver[T]]` retain references until process cleanup.

### M13 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -q --workspace
./target/debug/levyc run tests/run/m13_pools/input.levy
./target/debug/levyc run tests/run/m13_pool_stale/input.levy
./target/debug/levyc run tests/run/m13_pool_cross/input.levy
./target/debug/levyc run tests/run/m13_pool_double_free/input.levy
./target/debug/levyc run tests/run/m13_pool_null/input.levy
./target/debug/levyc run tests/run/m13_pool_clear_abort/input.levy
./target/debug/levyc check tests/diagnostics/m13_pool_nonfixed/input.levy
./target/debug/levyc check tests/diagnostics/m13_pool_free_borrowed/input.levy
./target/debug/levyc check tests/diagnostics/m13_pool_get_borrowed/input.levy
./target/debug/levyc check tests/diagnostics/m13_pool_try_free_borrowed/input.levy
gcc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_m13_gcc.o
clang -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_m13_clang.o
python3 tools/check_grammar.py
```

M13 test result: 91 tests passed, 0 failed on its M10-derived branch (diag 2,
ir 2, levy-analysis 10, lexer 7, parser 6, parser-spec 2, levyc 62), including
11 new M13 tests. Grammar checker: 31 spec blocks, 25 parsed, 6
known-informative, 0 unexpected failures. M13 run and abort fixtures compile and
run under both gcc and clang with strict C11 + ASan/UBSan.

### M14 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -q --workspace
./target/debug/levyc run examples/06_thread_pool.levy
gcc -std=c11 -Wall -Wextra -Werror -O2 -I runtime -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_gcc.o
clang -std=c11 -Wall -Wextra -Werror -O2 -I runtime -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_clang.o
gcc -std=c11 -Wall -Wextra -Werror -O2 -I runtime -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_gcc.o
clang -std=c11 -Wall -Wextra -Werror -O2 -I runtime -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_clang.o
python3 tools/check_grammar.py
```

M14 test result: 91 tests passed, 0 failed on its M10-derived branch (diag 2,
ir 2, levy-analysis 10, lexer 7, parser 6, parser-spec 2, levyc 62). Grammar
checker: 31 spec blocks, 25 parsed, 6 known-informative, 0 unexpected failures.
M14 run fixtures compile and run under both gcc and clang with strict C11 +
ASan/UBSan.


## M15 FFI (`extern`/`export`) and C header generation (landed)

- Parser distinguishes `extern "lib" { ... }` blocks from module-level
  `extern "lib" fn ...` declarations by looking ahead for `{` after the ABI
  string; block members, optional `= "symbol"` bodies, and `export "c_sym"`
  declarations parse through the existing AST.
- Sema records `FnLinkage::{Normal, Extern { library, symbol }, Export { symbol }}`
  in `FnInfo`; extern-block member functions are registered as module
  definitions with the block's library override. Declaration validation rejects
  extern functions with Levy bodies, export functions without bodies, symbol
  bodies on non-extern functions, and generic FFI functions (E1004). Boundary
  checking (also E1004) accepts primitives (`bool`, ints/floats including
  `isize`/`usize`), `c_ptr`, recursively compatible `&T`/`&const T` and
  `[:]T`/`[:]const T`, positive fixed arrays `[T; N]`, and non-generic
  `extern struct`s with recursively compatible fields. Packed structs, enums,
  tuples, optionals, error unions, dynamic/bounded arrays, handles/pools/queues/
  function types, and Unit/Never parameters are rejected; Unit (`void`) is
  accepted only as a return type. `null` is accepted where `c_ptr` is expected
  and lowers as `NULL`.
- IR carries `IrLinkage`, per-function linkage, `IrProgram::has_exports()`, and
  `IrProgram::link_libraries()`. Extern struct layout uses C natural alignment:
  fixed-array fields align to their element alignment, slices occupy 16 bytes
  with 8-byte alignment, and generated C emits actual `T field[N]` / `levy_slice`
  fields plus `_Static_assert` size/offset checks.
- Codegen emits bodyless extern prototypes and direct extern calls with ABI
  conversions: slices flatten to `const T *data, int64_t len` (`data_1`/`len_1`
  for subsequent slices), fixed arrays pass as `const T *` via aligned copies,
  fixed-array returns use deterministic `levy_array_<elem>_<len>` wrapper
  structs (nested arrays compose), extern structs pass/return by value, and
  refs/`c_ptr` use `void *` in generated C. Export wrappers use the explicit
  `export "sym"` name or the Levy name, lazily initialize a global
  `levy_ctx` via `levy_init(0, NULL)` when needed, and call internal Levy
  functions with `&levy_global_ctx`. Generated C always defines
  `levy_init(int argc, char **argv)` and `levy_exit(void)` (idempotent init;
  context destruction on exit); `levy_main` and `main` are emitted only when
  an entry exists, with `main` guarded by `#ifndef LEVY_NO_MAIN` so C hosts can
  link their own driver. Export-only programs compile without `main`.
- `levyc --header <path>` / `--header=<path>` writes a self-contained C11 header
  with a guarded `levy_slice` typedef (when `LEVY_RT_H` is not already
  included), `levy_init`/`levy_exit` prototypes, extern structs with natural
  fields, public packed structs (using IR layout sizes when available), public
  enums (unit enums as C `enum`, payload enums as tag enum + packed struct),
  needed fixed-array wrapper typedefs, and exported prototypes with flattened
  slice/array parameters. Extern function prototypes are intentionally omitted
  from the generated header so hand-written C helpers can declare/define them
  freely. `--header` works with `check`, `build`, and `run`.
- `levyc build`/`run` links libraries named by `extern "lib"` declarations and
  blocks: skips implicit `c`/`libc`, deduplicates flags, always links `-lm`
  once, passes direct paths and `.a`/`.so`/`.dylib`/`.dll` arguments through
  verbatim, and turns other names into `-l<name>`.
- Fixtures and tests:
  - `tests/run/ffi_libc` (`run_ffi_libc_fixture`) calls libc `abs` with both
    the Levy name and `= "abs"` symbol rename, plus `extern "m" { ... }` and
    direct `extern "m" fn` declarations (`hypot`, `fabs`, `fmod`), exercising
    library linking and deduplication.
  - `tests/ffi/interop` (`ffi_header_snapshot`,
    `ffi_interop_sanitized_with_multiple_c_compilers`) exercises extern structs
    (including fixed-array and slice fields), slice and fixed-array parameters/
    returns, bools, `c_ptr`/`null`, refs, all export ABI conversions, header
    output, and a C host driver. The generated C is compiled under both `gcc`
    and `clang` with
    `-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
    -fno-sanitize-recover=all -DLEVY_NO_MAIN`, run, and compared to
    `expected.stdout`.
  - Diagnostics `tests/diagnostics/m15_boundary_types`
    (`m15_boundary_types_diagnostic`) and
    `tests/diagnostics/m15_declaration_errors`
    (`m15_declaration_errors_diagnostic`).
- Known M15 limits (honest/deferred): function-pointer callbacks remain
  unavailable in v1 (M10 function values are compile-time-only); enum values
  are rejected across FFI; mutable `[:]T` export parameters are declared
  `const T *` in generated C wrappers (headers retain mutable pointers for
  mutable slices; the C ABI is pointer-compatible and the wrapper casts
  internally); generated C uses `void *` for refs and `c_ptr` while headers use
  typed pointers for refs; external libraries have no search-path option beyond
  direct paths and `-l<name>`; public packed structs and payload enums in the
  header are represented as packed byte blobs rather than exposed field-level C
  definitions; the generated header has only an `extern "C"` guard for C++.

### M15 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -q --workspace
python3 tools/check_grammar.py
./target/debug/levyc run tests/run/ffi_libc/input.levy
./target/debug/levyc check tests/ffi/interop/input.levy --emit-c --header /tmp/opencode/m15-verify/out.h > /tmp/opencode/m15-verify/gen.c
gcc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -DLEVY_NO_MAIN -I runtime -I /tmp/opencode/m15-verify /tmp/opencode/m15-verify/gen.c tests/ffi/interop/helper.c tests/ffi/interop/driver.c runtime/levy_rt.c runtime/levy_contract.c -lm -o /tmp/opencode/m15-verify/interop-gcc
clang -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -DLEVY_NO_MAIN -I runtime -I /tmp/opencode/m15-verify /tmp/opencode/m15-verify/gen.c tests/ffi/interop/helper.c tests/ffi/interop/driver.c runtime/levy_rt.c runtime/levy_contract.c -lm -o /tmp/opencode/m15-verify/interop-clang
./target/debug/levyc check tests/run/ffi_libc/input.levy --emit-c > /tmp/opencode/m15-verify/libc.c
gcc -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -I runtime /tmp/opencode/m15-verify/libc.c runtime/levy_rt.c runtime/levy_contract.c -lm -o /tmp/opencode/m15-verify/libc-gcc
clang -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined -fno-sanitize-recover=all -I runtime /tmp/opencode/m15-verify/libc.c runtime/levy_rt.c runtime/levy_contract.c -lm -o /tmp/opencode/m15-verify/libc-clang
./target/debug/levyc check tests/diagnostics/m15_boundary_types/input.levy
./target/debug/levyc check tests/diagnostics/m15_declaration_errors/input.levy
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_clang.o
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_clang.o
```

M15 test result: 85 tests passed, 0 failed (diag 2, ir 2, levy-analysis
10, lexer 7, parser 6, parser-spec 2, levyc 56). Grammar checker: 126 rules,
31 spec blocks, 25 parsed, 6 known-informative, 0 unexpected failures. Both
`gcc` and `clang` sanitizer builds/runs passed for the FFI interop fixture and
the `ffi_libc` fixture; runtime sources compiled strictly cleanly with both.


## M16 standard library in Levy (landed)

- `Loader::ensure_std` now resolves `std::{io,str,arr,thread}` to real
  `std/<name>.levy` files (via `LEVY_STD_DIR`, the compiler source tree, paths
  relative to the executable, cwd, and root ancestors) and checks them like
  ordinary modules instead of injecting builtin stubs. `std/io.levy`,
  `std/str.levy`, `std/arr.levy`, and `std/thread.levy` now contain real Levi
  implementations.
- `std::str` implements the §8.2 surface: `len`, `eq`, `trim`, `starts_with`,
  `ends_with`, `find`, `contains`, `split`, `words`, `is_valid_utf8`,
  `parse_i64` (overflow-safe pure Levy arithmetic, including `i64::MIN`),
  `parse_f64` (strict decimal parser backed by a minimal runtime primitive),
  and `ParseErr { Empty, InvalidDigit, Overflow }`.
- `std::arr` implements the §8.3 generic helpers with M10 generics and
  closures: `swap`, `find`, `filter`, `map`, `fold`, and in-place iterative
  heapsort `sort`. Generic unification now also infers through array/slice
  coercions (including `&[+]T` -> `[:]T`) so spec examples can pass arrays
  directly to generic helpers.
- `std::io` implements the §8.4 surface over minimal hidden runtime
  primitives: `IoErr { NotFound, PermissionDenied, IoFailure, InvalidUtf8 }`,
  ordinary Levy wrappers for `print`/`println`/`eprintln`, and
  `read_file`/`write_file`/`append_file`/`read_line` mapping status codes to
  `Ok`/`Err(IoErr.*)`. `std::thread` exposes `hardware_threads` and
  `sleep_ms` through minimal runtime primitives; M14 provides spawn and queue operations.
- `str(args...)` now returns a growable `[+]u8` builder and `format(out,
  args...)` appends directly into an existing `&[+]u8` destination. The
  formatter uses a dynamic builder (`levy_builder` + `levy_dyn_append_bytes`)
  with growable `[+]u8` headers, so output is no longer limited to the old
  fixed 1024-byte buffer; fixed-buffer use remains for unwrap-failure
  diagnostics. `str`/`format` render primitives, strings, chars, structs,
  enums, tuples, arrays, and nested values, and dynamic `[+]u8` buffers render
  as raw bytes while fixed/bounded arrays retain their existing `[...]` debug
  list formatting.
- Tests added: `tests/run/m16_str`, `tests/run/m16_arr`, `tests/run/m16_io`,
  `tests/run/m16_io_streams`, `tests/run/m16_format` (including >1024-byte
  dynamic output and mixed variadic args), `tests/run/m16_stdlib` (Levy
  stdlib unit-style checks and thread sleep/CPU probes), and
  `tests/run/m16_sec10_{1,2,4,5}` copying the feasible §10 examples. Snapshot
  harness tests in `crates/levyc/tests/snapshots.rs` include
  `run_m16_str_fixture`, `run_m16_arr_fixture`, `run_m16_io_fixture`,
  `run_m16_io_streams_fixture`, `run_m16_format_variadic_fixture`,
  `run_m16_stdlib_unit_fixture`, `run_m16_spec_section10_examples`, and
  `m16_sanitized_with_multiple_c_compilers` (gcc + clang strict C11 with
  ASan/UBSan on string, array, format, stdlib, and §10.4 fixtures).
- `tests/codegen/hello/expected.ir` was retargeted in a separate documented
  commit to reflect real `std::io` module lowering; the `codegen_ir_snapshot`
  test still runs the built binary and asserts `hello, Levy!`.
- Known M16 limits: `std::io` uses stdio/errno without a distinct EOF
  error (EOF `read_line` yields an empty successful buffer). `str`/`format`
  lack `pure` attributes; `std::str`/`arr` query functions are ordinary functions in v1.

### M16 commands run

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test -q --workspace
./target/debug/levyc run tests/run/m16_str/input.levy
./target/debug/levyc run tests/run/m16_arr/input.levy
./target/debug/levyc run tests/run/m16_io/input.levy
printf 'first line\n second \n\n' | ./target/debug/levyc run tests/run/m16_io_streams/input.levy
./target/debug/levyc run tests/run/m16_format/input.levy
./target/debug/levyc run tests/run/m16_stdlib/input.levy
./target/debug/levyc run tests/run/m16_sec10_1/input.levy
./target/debug/levyc run tests/run/m16_sec10_2/input.levy
./target/debug/levyc run tests/run/m16_sec10_4/input.levy
./target/debug/levyc run tests/run/m16_sec10_5/input.levy
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_clang.o
gcc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_gcc.o
clang -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_clang.o
python3 tools/check_grammar.py
```

M16 test result: 88 tests passed, 0 failed (diag 2, ir 2, levy-analysis 10,
lexer 7, parser 6, parser-spec 2, levyc 59). Grammar checker: 31 spec blocks,
25 parsed, 6 known-informative, 0 unexpected failures. M16 fixtures compile and
run under both gcc and clang with strict C11 + ASan/UBSan.

## M12 — Refinement types and value-indexed arrays (integrated with M13–M16)

Implemented fragment validation, exact-width constant evaluation, alias and
const-generic substitution, and runtime destination checks. Added evaluation
and E0804 snapshots, a 15-case boundary matrix in all three modes, and a
generated-C fixture covering wrapping arithmetic and single evaluation of an
indexed compound assignment. Existing fixtures are unchanged.

Global initializer checks run once in `levy_init`, before the value enters
the main context. The integration tests exercise global mutations in a
contained worker, verify that the parent retains its own copy, and call
`levy_init` twice from C to check that the initializer runs once. Type-level
`sizeof` accounts for the tagless `T@?` layout and fixed thread/queue handles.

- The M12 branch passed 94 tests before integration.
- `cargo build -q --workspace` and `cargo build -q --release -p levyc` passed.
  `target/release/levyc run tests/run/m12_refinements/input.levy --release
  --contracts=<mode>` matched the fixture in `off`, `requires` and `full`.
- Integrated `cargo test -q --workspace`: 131 passed, 0 failed, 0 ignored
  (analysis 10, diag 2, IR 2, lexer 7, parser 6, parser-spec 2, sema 2,
  levyc 100 including 7 M12 tests).
- `cargo test -q -p levyc --test m12 sanitized_refinements`: both tests passed.
  All 18 builds and runs matched expected stdout: GCC and Clang, each in
  `off`, `requires` and `full`, for the M12 fixture, the worker program, and
  the C host. For each mode the fixture test saves `levyc check
  tests/run/m12_refinements/input.levy --emit-c --contracts=<mode>` output
  as `program.c` and runs this command:

  ```sh
  "$CC" -std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined \
    -fno-sanitize-recover=all -I runtime program.c runtime/levy_rt.c \
    runtime/levy_contract.c -pthread -lm -o program
  ./program
  ```

- The C host test also uses `--header out.h` and `-DLEVY_NO_MAIN host.c`.
  Both runtime files compiled separately under GCC and Clang with the same
  strict C11 and sanitizer flags and `-pthread -c`.
- `python3 tools/check_grammar.py`: 126 rules; 25 of 31 spec blocks parsed,
  6 known informative, 0 unexpected failures. Documented LALR conflicts remain.

Limits: type-level helper calls require non-generic, non-recursive `pure` or
`spec` bodies in the fragment; evaluation has a depth guard of 96. `sizeof`
requires a concrete fixed layout. Proof mode remains reserved for v2 (E0809).

## Benchmark harness (M0–M16)

`python3 tools/bench.py` measures `levyc check` through C generation, `levyc
build` through native linking, and exported Levy functions timed inside a C
host. Four compiler workloads and nine runtime workloads use the release
compiler from the integrated M0–M16 tree (`19d0da7`). No compiler, runtime,
standard library or fixture changes were needed. The timing host requires
POSIX `clock_gettime`.

- `python3 -B tools/test_bench.py`: 8 passed.
- `python3 tools/bench.py --quick --contracts all`: 51 measurements passed.
- `python3 tools/bench.py --sanitize --contracts all`: 13 programs × 3 modes
  × GCC and Clang = 78 strict C11 ASan/UBSan builds and runs passed.
- `cargo test -q --workspace`: 131 passed, 0 failed, 0 ignored.
- `python3 tools/bench.py --contracts all --output benchmarks/baselines/m0-m16.json`:
  recorded [357 timed samples](../benchmarks/baselines/m0-m16.json) after one
  warmup per case and mode at harness revision `67c49bb`. Verified all 51
  workload hashes and recomputed the summaries from the raw samples.

### C and Rust runtime comparisons

`python3 tools/bench.py runtime` now compares all nine workloads side by
side. The implementations use the original C timer and expected checksums.
`--languages levy` preserves the earlier scope. The `contracts` workload
matches the selected checks in each language; other C and Rust measurements
are shared between Levy modes. No compiler or standard library changes.

- `python3 tools/bench.py runtime --contracts all --output benchmarks/baselines/m0-m16-runtime.json`:
  [343 samples](../benchmarks/baselines/m0-m16-runtime.json) at `02daaea`.
  Verified the 49 fingerprints and summaries and all 54 time ratios.
- `python3 tools/bench.py runtime --sanitize --contracts all`: 76 strict
  GCC/Clang ASan/UBSan builds and runs passed for generated and handwritten
  C. All 11 Rust variants passed with overflow checks and debug assertions.
- `python3 -B tools/test_bench.py`: 11 passed. `cargo test -q --workspace`:
  131 passed, 0 failed, 0 ignored.

## M17 — Diagnostics

- `tests/diagnostics/section11.txt` maps the registry to 20 complete stderr
  snapshots. Each runs in two compiler processes; headlines, notes and help
  are checked against §11. `levyc --explain CODE` covers these 20 codes.
- Primary/secondary annotations, contextual lines, cross-file excerpts,
  source ordering, normalized UTF-8 coordinates and deterministic shortest
  failing `bail` paths. See `DECISIONS.md` for the fixture commit and the
  coordinate convention where the examples disagree with the source.
- Lexer/parser recovery: 2,048 seeded mutations, malformed escapes, BOM/CRLF,
  multiple errors and seven deep nesting cases. The parser reports E0001 at
  64 nested recursive productions. This is bounded corpus testing, not a
  guarantee for arbitrary input or a limit on the total size of the AST.
- `cargo test -q -p levyc --test m17`: 4 passed, including exact runtime
  stderr for all seven contract kinds on GCC and Clang (14 strict C11
  ASan/UBSan builds and runs). `python3 tools/check_grammar.py`: 25 parsed,
  6 known informative, 0 unexpected failures. No new compiler stubs.
- `cargo test -q --workspace`: 136 passed, 0 failed, 0 ignored.
  `python3 -B tools/test_bench.py`: 11 passed.

## M18 — Self-hosting preparation

- `bootstrap/lexer.levy` scans its own source, including UTF-8, escapes,
  multiline and raw strings, keywords, numeric literals and nested comments.
  `levyc check FILE --emit-token-spans` exposes the Rust reference without
  requiring a syntactically valid program. Both scanners read the same files.
- `python3 tools/bootstrap.py` and `python3 tools/bootstrap.py --sanitize
  --out target/bootstrap-san`: identical AST, IR and C across independent
  emissions, byte-identical repeat binaries per compiler and mode. GCC and
  Clang each matched Rust on all 129 inputs (16 vectors and 113 files),
  27,134 tokens, 126 kinds and L0001–L0017. Generated C SHA-256:
  `45a9f68db3a0dbdaea13eda57300d267151a723a6c2f6a2e32bf495658b178fa`.
- `cargo test -q --workspace`: 137 passed, 0 failed, 0 ignored, including
  `bootstrap_lexer_matches_rust_under_sanitizers`. `python3 -B tools/test_bench.py`:
  11 passed. `python3 tools/check_grammar.py`: 25 parsed, 6 informative,
  0 unexpected failures.
- No new compiler stubs or dependencies. The scanner streams token ranges
  and diagnostic codes. Literal decoding, parser, type checker, IR and C
  generation still use Rust. The driver reads a file name from stdin; see
  [BOOTSTRAP.md](BOOTSTRAP.md) for the remaining driver and language gaps.

## M19 — Project configuration and module completion

- Added `levyc init` and project-aware `check`, `build` and `run`. The
  [project guide](PROJECTS.md) covers the validated `levy.toml` subset,
  package metadata, binary and library entry points, output paths, profiles,
  contract settings, root selection and local path dependencies. Verified
  the guide's two generated packages print `42` in debug and release.
- `pub import` supports module bindings, aliases, selective imports and
  transitive re-exports. Qualified lookup follows visible paths. The checker
  enforces private fields and constructor restrictions. Shared modules retain
  one identity; globals initialize once, dependencies before consumers.
- `cargo test -q --workspace --locked --offline`: 146 passed, 0 failed,
  0 ignored. `cargo build --release --offline --locked -p levyc` succeeded.
- `cargo test -p levyc --test m19`: 9 passed. The suite exercises project
  discovery and overrides, malformed manifests, privacy, duplicate bindings,
  cycles, import diamonds, ordered globals, C interop and the example project.
  GCC and Clang use `-std=c11 -Wall -Wextra -Werror` with ASan/UBSan and
  `-fno-sanitize-recover=all`. Also checked identical AST, IR and C for
  `examples/project` from the root and `src/`, in both profiles, and ran
  each profile's generated C under both sanitizers with both compilers.
- `python3 tools/bootstrap.py` and `python3 tools/bootstrap.py --sanitize
  --out target/bootstrap-san`: 132 inputs, 27,210 tokens, all 126 kinds
  and 17 lexer diagnostics matched Rust. Repeat binaries matched per compiler
  and mode; generated C retained the M18 hash.
- `python3 tools/check_grammar.py`: 25 parsed, 6 known informative, 0
  unexpected failures. `python3 -B tools/test_bench.py`: 11 passed.
  `python3 tools/bench.py --quick --contracts all`: all 73 checks, builds
  and runtime variants completed (one sample each, smoke test only).
- No new compiler stubs or external Rust dependencies. Local dependencies
  compile from source. A library build emits an object for C interop;
  registry resolution, general TOML support and separate Levy compilation
  remain outside this milestone. Existing `impl` block support is unchanged
  (the semantic checker still reports E1009).

## M20 — Standard library projects

- Moved `arr`, `io`, `str` and `thread` into independent `std/<name>/`
  library projects. Each has a `levy.toml`, `src/lib.levy` and a runnable
  Levy test under `tests/`. All implementation lines apart from comments
  match M19. Existing `std::` imports and flat `LEVY_STD_DIR` overrides work.
- `cargo test -q --workspace --locked --offline`: 149 passed, 0 failed,
  0 ignored. The original fixtures and `verify/` are unchanged.
- `cargo build --release --locked --offline -p levyc` succeeded. Built each
  library with `levyc build std/<name>` and `levyc build std/<name> --release`.
  `cargo test -p levyc --test m20`: 3 passed. Parser discovery now recurses
  through `examples/` and `std/` and checks for empty source sets.
- Compared generated C for all 10 `tests/run/m16*` programs with the M19
  flat sources and the new projects. Only `#line` directives differed.
  A relocated copy of `std/` passed `m16_stdlib` in all three contract modes.
- Compiled the four libraries and ran their local tests in both profiles
  with GCC and Clang, `-std=c11 -Wall -Wextra -Werror`, `-O0` or `-O2`,
  `-fsanitize=address,undefined -fno-sanitize-recover=all`. All 16 object
  builds and 16 test runs passed. Tests used `--contracts=full` in both
  profiles to exercise every assertion.
- `python3 tools/bootstrap.py --levyc target/debug/levyc` with and without
  `--sanitize --out target/bootstrap-san`: GCC and Clang matched Rust on
  136 inputs, 27,490 tokens, 126 token kinds and 17 diagnostic codes. C now
  references the new library source paths. Repeat builds were identical;
  generated C SHA-256 `4a2cc7a702bfdaa8ae8ccf974cc7a24f13611478330ea5f5f5b898664088feb5`.
- `python3 tools/check_grammar.py`: 25 parsed, 6 known informative, 0
  unexpected failures. `python3 -B tools/test_bench.py`: 11 passed.
- No new compiler stubs or external dependencies. Standard library imports
  continue to compile from source. Generic functions specialize in consumers;
  `str(...)` and `format(...)` remain compiler builtins.
