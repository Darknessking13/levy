## 12. Function Contracts, Refinement Types, and Verification [v-contracts]

This section is the normative home for the contract/verification feature set. Earlier
sections cross-reference `§12.5` (the decidable fragment and refinement/value-indexed
types) and `§12.6` (contract lowering, exit order, runtime library and blame reporting).

### 12.1 Function Contracts [v-contracts]

A function or method may carry **contract clauses** between its signature and its body:

```ebnf
ContractClause = "requires" , NoStructExpr
               | "ensures" , NoStructExpr
               | "ensures_err" , ErrorContractTarget , "=>" , NoStructExpr ;
ErrorContractTarget = "_" | QualIdent , [ "." , IDENT ] ;
```

- **Multiple clauses** of each kind are allowed. All `requires` clauses combine with
  logical AND; all `ensures` clauses combine with AND; all matching `ensures_err`
  clauses for a given error exit combine with AND. Clause order is source order.
- **`requires P`** — precondition, checked at function entry after argument passing.
- **`ensures P`** — postcondition, checked at the normal exit label (after computing
  `result`, before `defer` blocks and data-stack restores, §12.6).
- **`ensures_err T => P`** — error-exit postcondition, checked on every error exit
  (`Err(...)` return, `?` propagation, or `bail ... to` unwinding past this function)
  whose error value matches target `T`:
  - `_` matches any error exit;
  - `ErrorType` matches any value of that error type;
  - `ErrorType.Variant` matches that specific enum variant.
  If no `ensures_err` target matches an error exit, no error postcondition is checked
  for that exit (but §6.2 rule 3 still requires at least one `ensures_err` whenever a
  function with `ensures` can exit with an error).
- **Special names inside contracts**:
  - `result` (`ensures` only, §11.13/E0805): the function's return value at normal exit.
  - `old(e)` (`ensures` and `ensures_err` only, §11.12/E0802): the value of `e` captured
    at function entry. `old` may not be nested (`old(old(x))` is an error) and `e` may
    not itself contain `result` or `err`.
  - `err` (`ensures_err` only): the error value (same type as the function's error
    union error type / `bail` payload).
  - The function's own parameters, including `self` in methods. In contract clauses a
    parameter `p: &T` used in a value position **denotes its pointee value** (equivalent
    to `*p`); `old(p)` snapshots the pointee value at entry. `*p` is also accepted
    explicitly. This is the only contract-specific deviation from the ordinary
    explicit-dereference rule (§3.9) and is required so contracts can read mutable
    reference parameters at both entry and exit (see conflict C18 in the changelog).
- **Contract expressions are PURE** (`[Compile-Time]`, enforced in every mode):
  - no assignment, compound assignment, `return`, `bail`, `break`, `continue`, `defer`,
    `assert`, or allocation that escapes;
  - no calls except to `pure fn` and `spec fn` declarations (§12.3);
  - no mutation through `&T` parameters or global `var`s (reads are allowed);
  - no `thread`/`spawn`, no FFI calls (unless declared `pure extern fn`), no `?`/`!`
    unwrap that can abort? `?` is represented by `??` inside pure expressions only;
    `x!` force-unwrap is disallowed in contracts because it can abort with a different
    blame category (use `x ?? default`, with a pure default).
- **`old` snapshot semantics**: the compiler snapshots only the subexpressions actually
  referenced inside `old(...)` (for a growable array `a`, `old(a.len)` snapshots only
  the integer length, not the backing store). Snapshots are taken once, left-to-right,
  after all `requires` and parameter refinement checks pass and before the body runs.
  Because contract expressions are pure and `requires` cannot mutate state, snapshotting
  after preconditions is observationally identical to snapshotting at entry.
- **Reference-parameter example**:
  ```levy
  fn drain(buf: &[+]i32) -> i64
      ensures buf.len == 0
      ensures result == old(buf.len)
  { ... }
  ```
- **Contracts are optional**: a function with no contract clauses generates no contract
  checks, no snapshots, and no table entries. Enabling or disabling contract checking
  never alters computed values (contract expressions are pure); it only adds or removes
  abort-on-violation checks (§12.4).
- Contracts are permitted on `fn`, `impl` methods, `extern fn` declarations (only
  `requires`/`ensures`/`ensures_err` on the declaration; checked at call sites for
  `requires`, and for `ensures` only when a Levy body exists), and generic functions.
  They are **not** permitted on `spec fn` (E0806 family) or `thread fn` entry points
  beyond `requires` (a worker cannot report contract failure to a parent except via the
  contained-worker mechanism, §7.1).

### 12.2 Loop Contracts, `decreases`, and `assert` [v-contracts]

`while` and `for` loops accept clauses immediately before the loop body:

```ebnf
LoopContract = "invariant" , NoStructExpr | "decreases" , NoStructExpr ;
```

- Multiple `invariant` clauses are allowed and combine by logical AND.
- Each `invariant` is evaluated (in source order) **before every evaluation of the loop
  condition**: once at loop entry and once at each back-edge.
- A `decreases <expr>` expression must have an integer primitive type and must be pure.
  It is evaluated at loop entry and after each iteration body; its value must be `>= 0`
  and strictly smaller than the previous value, otherwise the runtime aborts with a
  `decreases` blame. `decreases` is used by v2 `prove`; in v1 `full` it is a runtime
  check.
- **Rule (E0803)**: any loop that declares at least one `invariant` must also declare
  exactly one `decreases` clause. Omitting it is a compile error in every contract mode
  (including `off`), because it is a well-formedness condition on the source.
- `loop { ... }` does not accept loop contracts in v1 (it has no built-in condition);
  attach contracts to a `while true` loop instead.
- **Statement assertion**: `assert <expr>;` is a statement-level runtime check. The
  expression must be pure and of type `bool`. It is **not gated by `--contracts`**
  (§0.2 C14): it is always checked at runtime in v1, and v2 `prove` additionally tries
  to discharge it statically. Failure reports blame `assert` (kind `LEVY_CONTRACT_ASSERT`).

### 12.3 `pure fn` and `spec fn` [v-contracts]

```ebnf
FnDecl = [ "pub" ] , [ FnModifier ] , [ "pure" | "spec" ] , [ "recursive" ] , "fn" ...
MethodDecl = [ "pub" ] , [ "pure" | "spec" ] , [ "recursive" ] , "fn" ...
```

| Modifier | May be called at runtime? | May be called in contracts/types? | Code emitted |
|---|---|---|---|
| ordinary `fn` | yes | **no** | normal |
| `pure fn` | yes | **yes** | normal (or inlined) |
| `spec fn` | **no** (E0806) | **yes** | no standalone symbol; body inlined into contract checks in `full`; fully erased in `off`/`requires`/`prove` |

- **`pure fn`** must be effect-free: no writes through `&T`/`&const T`, no writes to
  global `var`, no `spawn`/`thread`, no `bail ... to`, no calls to non-pure functions,
  no calls to `spec fn` (spec functions are contract-only), and no allocation that
  escapes (local `[+]T` scratch that does not outlive the call or escape into a return
  value/global/reference is permitted). `pure fn` may read `let`/`const` globals.
  A `pure fn` may have contracts; its contracts are checked normally when it is called
  at runtime.
- **`spec fn`** is usable **only** inside `requires`/`ensures`/`ensures_err`/`invariant`/
  `decreases`, refinement predicates, and other `spec fn` bodies. Its body must be a
  block containing only immutable `let`/`const` bindings and a final expression drawn
  from the **type-level decidable fragment** (§12.5): no loops, no recursion, no
  mutation, no allocation, no jumps, no `assert`, no contracts. `spec fn` may be generic.
- **`spec fn` erasure**: a `spec fn` never gets its own emitted C function. When
  contract checks are active (`full`) the compiler inlines its body into each check
  site; when checks are off the body disappears entirely. A runtime call to a `spec fn`
  is diagnosed by the front end in every mode before erasure (C13, E0806).
- Both `pure` and `spec` are reserved keywords ([v-contracts], C11). Existing user
  identifiers with these names must be renamed.

### 12.4 Contract Build Modes (`off`, `requires`, `full`, `prove`) [v-contracts]

The mode is selected **at compile time** by one flag, never at link time:

| Mode | Flag value | What is checked (v1) | Generated C |
|---|---|---|---|
| **off** | `--contracts=off` | No contract checks, no `old` snapshots, no refinement checks; `assert` still checked; all purity/type/fragment diagnostics still enforced in the front end | `LEVY_CHECK` expands to `((void)0)`; table still emitted for introspection |
| **requires** | `--contracts=requires` | Parameter refinements and `requires` clauses only; no `ensures`/`ensures_err`/`invariant`/`decreases`/`assert`? (`assert` is always on), no other refinement boundaries | Only precondition/parameter-refinement check sites emitted |
| **full** (default) | `--contracts=full` | All `requires`, `ensures`, `ensures_err`, loop `invariant`/`decreases`, quantifiers, and all refinement checks; `assert` | All `LEVY_CHECK` sites and snapshots emitted |
| **prove** | `--contracts=prove` | **v2 only** static verification; v1 compiler rejects this flag with E0809 "contract mode `prove` requires the v2 verifier" | No runtime contract checks (v2); in v1 the flag is an error |

- **Binary recording**: the compiler emits, in the generated C11 translation unit (and
  therefore in the object/executable):
  ```c
  #define LEVY_CONTRACT_MODE LEVY_CONTRACT_MODE_FULL   /* 0/1/2/3 */
  const uint32_t levy_contract_mode = LEVY_CONTRACT_MODE_FULL;
  const char levy_contract_mode_tag[] = "levy:contracts=full";
  ```
  `levy_contract_mode` (`off=0`, `requires=1`, `full=2`, `prove=3`) and
  `levy_contract_mode_tag` are defined in [`levy_contract.h`](levy_contract.h); the
  mode can be inspected with `nm`/`strings` or `levy_get_contract_mode()`.
- **The contract table is always emitted** as a static const array of
  `LevyContract { fn, expr, file, line, kind }` for every check site; `LEVY_CHECK(id,
  cond)` indexes it. In `off` all check sites compile out, but the metadata remains
  (useful for auditing); no expression is evaluated.
- Contract expressions are pure (no side effects, no allocation). Therefore turning
  `--contracts` off never changes computed values or program behavior of a program
  whose contracts hold; for a violating program it changes "abort with diagnostic" to
  "continue". The compiler never uses contract evaluation to define runtime values.
