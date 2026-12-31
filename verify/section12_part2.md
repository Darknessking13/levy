### 12.5 Refinement Types, Value-Indexed Types, and the Decidable Fragment [v-contracts]

#### 12.5.1 Allowed type-level expressions

Refinement predicates (`{ x: T | P }`), fixed-array lengths `[T; N]`, const generic
arguments (`const N`), and `decreases` expressions in types must be drawn from the
following **decidable fragment**:

```ebnf
TExp  = TAtom , { ( "+" | "-" | "*" | "/" | "%" | "<<" | ">>" ) , TAtom } ;
TAtom = INT_LIT | "true" | "false" | "-" , TAtom | "!" , TAtom
      | CONST_IDENT | CONST_GENERIC_NAME | BOUND_VAR | VALUE_PARAM
      | TAtom , "." , "len" | "len" , "(" , TAtom , ")"
      | "sizeof" , "(" , Type , ")"
      | QualIdent , "(" , [ TExp , { "," , TExp } ] , ")"     (* pure/spec fn call *)
      | "(" , TExp , ")" ;
TExp  = ... , { ( "<" | "<=" | ">" | ">=" | "==" | "!="
                | "&&" | "||" ) , ... } ;                   (* boolean layer *)
```

- **Atoms**: integer literals, `true`/`false`, named `const` items (§1.5 GlobalDecl),
  `const` generic parameters, the refinement's bound variable `x`, and value parameters
  that are in scope at the type's declaration point (function parameters for a
  signature type; bound variable only for a refinement predicate).
- **Operators**: exact-width integer arithmetic (`+ - * / % << >>`), unary `-`, boolean
  `!`, comparisons, `&&`, `||`, and parentheses. Arithmetic follows §4.5 exactly
  (two's-complement wrapping in the type-level evaluator; no overflow UB). `/` and `%`
  require a denominator that is either a non-zero literal or a constant expression
  provably non-zero at compile time (otherwise the predicate is outside the fragment,
  E0804).
- **`length-of`**: `a.len` and `len(a)` (on arrays/slices) are available. `sizeof(T)` is
  also a compile-time constant. No other field access, no indexing `a[i]`, no slices,
  no casts, no struct literals, no `old`/`result`/`err`.
- **Calls**: only calls to `pure fn`/`spec fn` declarations whose own bodies are in
  this fragment and are **non-recursive** (directly or mutually). The compiler inlines
  them; recursion in type-level calls is rejected (E0804).
- **Quantifiers** (`forall`/`exists`) are *not* part of the type-level fragment in v1
  (they are part of the general contract language, §12.1). Using one in a refinement
  predicate or array bound is E0804 ("outside the decidable fragment"). Whether to add
  quantifiers to the type fragment in v2 is open question 9 in §13.
- Refinement predicate `P` must have type `bool` and may reference the bound name `x`;
  `type Pos = { x: i32 | x > 0 };` is a named alias for `{ x: i32 | x > 0 }`. Aliases
  are fully expanded at monomorphization; they have no runtime representation.

#### 12.5.2 Value-indexed types

- `[T; N]` requires `N` to be a **compile-time constant** in the fragment above and to
  evaluate to a non-negative integer fitting `usize`.
- `fn f[T, const N: usize](a: [T; N])` introduces compile-time integer parameter `N`,
  substituted at monomorphization. `N` may be inferred from a `[T; N]` argument or
  supplied explicitly as `f.[T, const 4](a)` (§0.2 C10). `N` is immutable and usable in
  any type-level fragment expression and in contracts (e.g. `requires N > 0`).
- **Non-fragment bounds are rejected statically**: `[T; x]` where `x` is a runtime
  `var`, a `[T; n + y]` involving runtime values, or a negative/zero where an array
  requires a positive length, are all E0804 ("array length is not a compile-time
  constant from the decidable fragment") or E0809 for a negative length.
- The type-level evaluator is a small total expression evaluator (no loops, no
  mutation, no user recursion, no quantifiers, no field access beyond `.len`/`sizeof`).
  This is deliberately **not** a proof language; user-written proofs, tactics, and
  arbitrary computation in types are **explicitly out of scope** in both v1 and v2.

#### 12.5.3 v1 semantics (runtime checks)

- **Accepted programs**: after front-end checking (purity, typing, fragment membership,
  loop/`ensures_err` well-formedness — all in every mode), a program is accepted if it
  type-checks. Refinement predicates are **not** statically proven in v1.
- **Rejected programs (compile time)**: any predicate outside the fragment; any type
  error in a predicate; any `spec`/`pure` violation; a refinement whose predicate is
  not `bool`; an array bound that is not a compile-time non-negative integer; any
  `ensures_err`/`decreases` rule violation. These are rejected in **all** modes.
- **Runtime behavior**: in `full` mode, refinement predicates are checked at the sites
  listed in §3.12 (parameter entry, binding/assignment destination, return boundary,
  struct field). Failure aborts with blame `refinement` via
  `levy_contract_fail(id)` and the message format in §12.6. In `requires` mode only
  parameter entry refinements are checked; in `off` none are checked.
- **Acceptance statement**: v1 `full` accepts every well-formed program; a program that
  violates a refinement/contract at runtime is still "accepted" at compile time and
  fails **dynamically**. v1 has no static proof mode (`--contracts=prove` is rejected,
  §12.4).

#### 12.5.4 v2 semantics (SMT discharge)

- **`prove` mode**: each obligation is negated and sent to an SMT solver after
  translating `TExp` into SMT-LIB integer/boolean arithmetic. A program is **accepted**
  iff (a) it passes front-end well-formedness and (b) the solver returns `unsat` for
  every negated obligation (including loop invariant induction obligations and
  termination measures). It is **rejected** if any obligation is `sat` (a concrete
  counterexample is printed) or `unknown`/timeout (rejected with E0809). No runtime
  contract checks are emitted for proven obligations.
- **`full`/`requires`/`off` in v2** keep v1 runtime semantics; `prove` is the only mode
  that changes acceptance.
- **Fragment limits**: solver reasoning is limited to the fragment in §12.5.1; calls to
  `pure fn` outside the fragment are treated as opaque/uninterpreted and cannot be
  proven (the obligation is rejected rather than guessed). Quantifiers are translated
  only when they range over a bounded constant interval; symbolic bounds are rejected in
  v2 `prove` until a future quantifier instantiation strategy is added (open question
  §13.9).
- **Out of scope for v2**: user proofs, tactics, induction beyond loop invariant
  induction, type-level recursion, real-number/floating-point reasoning, string
  reasoning, pointer/permission reasoning, and concurrency.

### 12.6 Contract Runtime Library, Blame Reporting, and Exit Order [v-contracts]

The runtime API is declared in [`levy_contract.h`](levy_contract.h) (implementation in
`levy_contract.c`, linked with `levy_rt.h`; no other runtime change is required).

#### 12.6.1 API summary

| Item | Meaning |
|---|---|
| `typedef enum { LEVY_CONTRACT_REQUIRES, ... } LevyContractKind` | Kinds `REQUIRES`, `ENSURES`, `ENSURES_ERR`, `INVARIANT`, `DECREASES`, `REFINEMENT`, `ASSERT` |
| `typedef struct { const char *fn; const char *expr; const char *file; uint32_t line; LevyContractKind kind; } LevyContract;` | Compiler-generated table entry |
| `extern const LevyContract levy_contracts[]; extern const size_t levy_contracts_len;` | Table emitted by the compiler for every check site |
| `LEVY_CHECK(id, cond)` | Cold-check macro; compiles to `((void)0)` in `off`; otherwise calls `levy_contract_fail(id)` when `!cond` |
| `void levy_contract_fail(uint32_t id)` | `_Noreturn`, cold: resolves `levy_contracts[id]`, blames by kind, calls the active handler |
| `void levy_set_violation_handler(fn, void *user_data)` | Installs a per-thread handler; `NULL` restores default (stderr message + abort) |
| `levy_violation_handler_fn levy_get_violation_handler(void **user_data)` | Reads the calling thread's handler |
| `extern const uint32_t levy_contract_mode; extern const char levy_contract_mode_tag[];` | Binary-recorded mode (`off=0`, `requires=1`, `full=2`, `prove=3`) and tag |
| `levy_snap_{i64,u64,f64,bool,len,bytes,...}` | Snapshot helpers used only for `old(...)` referenced subexpressions |

`LEVY_CHECK(id, cond)` **must not evaluate `cond`** when the mode is `off` (the macro is
`((void)0)`), and must not introduce side effects. The failure function is `_Noreturn` so
the compiler can place checks on the cold path without affecting hot-path scheduling.

#### 12.6.2 Blame rules and failure message format

The blame string is derived solely from `LevyContractKind`:

| Check kind | Blame | Whose obligation failed |
|---|---|---|
| `REQUIRES` | `caller` | The caller supplied arguments that violate the precondition |
| `ENSURES` | `callee` | The function itself failed its postcondition |
| `ENSURES_ERR` | `callee` | The function itself failed its error-exit postcondition |
| `INVARIANT` | `loop` (reported in the enclosing function) | The loop's invariant did not hold |
| `DECREASES` | `loop` | The loop's measure did not decrease / went negative |
| `REFINEMENT` | `refinement` | A value did not satisfy its refined type at the boundary |
| `ASSERT` | `assert` | The explicit `assert` statement failed |

The exact default failure output (one line for the header, one line per field, LF line
endings) is:

```text
levy: contract violation (mode=full)
  blame: caller
  check: requires
  function: deposit
  expr: amount > 0
  location: bank.levy:4
```

`mode` is the mode tag value `off|requires|full|prove` (in practice `requires` or
`full` at runtime), `check` is the lowercase kind, `function` is the enclosing Levy
function name, `expr` is the stored source text, and `location` is `file:line` (1-based).
The default handler writes this to `stderr` and calls `abort()`. A contained worker
captures it and terminates only that worker (§7.1). Custom handlers receive
`(const LevyContract *c, const char *blame, void *user_data)` and may log/collect and
then abort or exit; they must not return to the failing site.

#### 12.6.3 Exact exit order (normal return, `?`, and `bail ... to`)

Postconditions **must** be evaluated at the function's exit label while `result` and
mutable `&T`/`&const T` parameters are still alive, **before** any data-stack mark is
restored and before any `defer` block runs:

1. **Normal return** (`return e;`, falling off the tail expression, `Ok(e)`):
   1. materialise the return value `result`;
   2. evaluate `ensures` clauses in source order (and parameter refinements? parameter
      refinements were checked at entry; the return value is checked against a refined
      return type here) with `LEVY_CHECK`;
   3. run active `defer` blocks in LIFO order;
   4. restore data-stack watermarks (`levy_stack_restore`) for every stack assigned to
      this frame;
   5. return the value to the caller.
2. **Error return from `return Err(e)` or `?` propagation**:
   1. materialise the error value into the result union;
   2. evaluate every matching `ensures_err` clause in source order (with `err` bound);
   3. run active `defer` blocks in LIFO order;
   4. restore data-stack watermarks;
   5. return the `T ! E` (or `T?`) error result to the caller.
3. **`bail expr to target` unwinding**:
   1. in the **bailing frame**, write `expr` to `ctx->err_slot` and set
      `ctx->err_target = TARGET_ID`;
   2. evaluate the bailing function's matching `ensures_err` clauses (if it has any;
      it must have at least one if it also has `ensures`, §6.2 rule 3);
   3. run the bailing frame's active `defer` blocks in LIFO order, then restore its
      stacks, then return to its caller;
   4. in each **intermediate frame** (observing `ctx->err_target != 0`): skip `ensures`,
      evaluate its matching `ensures_err` clauses (if present), run its `defer`s LIFO,
      restore its stacks, and propagate;
   5. in the **target frame** (observing `ctx->err_target == TARGET_ID`): clear
      `ctx->err_target`, read the caught value into `result` (or the error binding),
      evaluate the target's normal `ensures` if the caught value is used as a normal
      return and its `ensures_err` otherwise, then run its `defer`s LIFO and restore
      its stacks, and continue after the catching call.

If a contract check fails, the failure is a hard runtime abort (`levy_contract_fail` is
`_Noreturn`): **no `defer` runs and no stack restore is performed** for that abort (the
process/worker ends). This is intentional: contracts are observations, not recoverable
errors.

#### 12.6.4 `old(...)` snapshots

The compiler walks each `ensures`/`ensures_err` clause, collects the subexpressions
inside `old(...)`, and emits one snapshot local per distinct referenced expression after
the `requires` checks pass. Examples:

- `old(a.len)` → one `int64_t __old_a_len = levy_snap_len(a.len);` (no array copy).
- `old(*p)` / `old(p)` where `p: &T` → one local copy of the pointee value
  (`T __old_p; levy_snap_bytes(&__old_p, p, sizeof(T));`).
- `old(x + y)` → one snapshot per distinct referenced subexpression (or the whole
  expression if it is cheap and pure).

Snapshot locals are declared in the function's frame and are **not** placed on a data
stack, so they survive until after the postcondition check; the compiler must keep them
alive until step 1.2/2.2 above completes.

#### 12.6.5 Complete generated-C example

See **§9.12** for the complete compiler output for `push_scaled` (it combines
`requires`, parameter refinement, `old(...)`, loop `invariant` + `decreases`, `ensures`,
`ensures_err`, `defer`, and stack restoration in the exact order above). The generated
C there includes the contract table and the `LEVY_CONTRACT_MODE` declaration.
