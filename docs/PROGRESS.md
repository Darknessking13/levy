# Progress

Last updated: after author-decision pass / M5 hardening (M6–M18 incomplete).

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
| M6 | Partial/not landed | Parser/sema cover structs/enums/tuples/match typing and diagnostics, but IR still maps only scalar types and rejects aggregate values/fields/match/struct literals with E1009 M6. No packed layout/codegen yet. |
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

## Blocking issue for M6+

`levy-ir::IrType` and codegen locals are scalar-only (`Copy`, scalar C
types). M6 requires replacing this with an aggregate type table (structs with
packed byte-array layout, enums with tags/payloads, tuples) and dynamic C type
naming, plus pattern-binding lowering for `match` (currently sema match
bindings are not materialized as locals for lowering). M7–M10 build directly on
that representation, and M11–M16 build on M6–M10. This architectural rewrite
was not completed in this run; no later milestone was claimed.

## Commands run (latest)

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_check.o
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_check.o
./target/debug/levyc run examples/01_hello.levy
python3 tools/check_grammar.py
```
