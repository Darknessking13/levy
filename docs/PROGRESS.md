# Progress

Last updated: after M6 aggregate layouts/match lowering (M7–M18 pending).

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
| M7 | Not started | Arrays/slices/indexing rejected with E1009 M7; no bounds codegen/BCE. |
| M8 | Not started | Data stacks/root inference/runtime `[+]` methods not implemented; queue stubs only. |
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

## Commands run (latest)

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
cargo run -q -p levyc -- run tests/run/aggregates/input.levy
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_check.o
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_check.o
./target/debug/levyc run examples/01_hello.levy
python3 tools/check_grammar.py
```
