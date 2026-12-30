# Progress

Last updated: after M7 fixed arrays, bounded arrays, slices, bounds checks, and loop-index BCE (M8–M18 pending).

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

Remaining from author decisions:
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
| M8 | Not started | Data stacks/root inference/runtime `[+]` methods not implemented; `[..]T`/`[]T`/`[+]T`/`[+-]T` values are rejected with E1009 M8; queue stubs only. |
| M9 | Not started | Optionals/error unions/`?`/`??`/`!`/defer/bail rejected with E1009 M9. |
| M10 | Not started | Generics/closures/function values rejected with E1009 M10. |
| M11 | Not started | Contracts/refinements parse; sema rejects with E1009 M11; runtime contract helpers exist; modes recorded. |
| M12 | Not started | No fragment evaluator/refinement checks; author decidable-fragment policy recorded. |
| M13 | Not started | Pool/handles type-checked but not lowered; no runtime pool layout. |
| M14 | Not started | Thread/queue runtime safe stubs; no per-thread programs or split senders/receivers. |
| M15 | Not started | FFI declarations parse but no ABI codegen/header output. |
| M16 | Not started | `std::str/arr/thread` are declaration stubs; `io` print family and `str` builtins used. |
| M17 | Not started | Only listed E0205/E0302/E0401/E0809 exact texts verified; multi-label rendering simplified. |
| M18 | Not started | No bootstrap plan/gap list/self-host subset beyond docs. |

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

## Commands run (latest)

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
cargo run -q -p levyc -- run tests/run/arrays/input.levy
cargo run -q -p levyc -- run tests/run/aggregates/input.levy
./target/debug/levyc run tests/run/bounds/input.levy
./target/debug/levyc run tests/run/slice_bounds/input.levy
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_check.o
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_check.o
./target/debug/levyc run examples/01_hello.levy
python3 tools/check_grammar.py
```

M7 test result: 45 tests passed, 0 failed (diag 2, ir 2, lexer 7,
parser 6, parser-spec 2, levyc 26). The arrays fixture compiles and runs under
both `gcc` and `clang` with
`-std=c11 -Wall -Wextra -Werror -fsanitize=address,undefined
-fno-sanitize-recover=all`.
