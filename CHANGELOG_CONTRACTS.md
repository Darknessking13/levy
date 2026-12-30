# CHANGELOG_CONTRACTS.md

Revision **v1.1 [v-contracts]** — updating the existing Levy v1 specification in place.
Every changed region is tagged `[v-contracts]` in `LEVY_SPEC.md`.

## 1. Files changed

| File | Change |
|---|---|
| `LEVY_SPEC.md` | Edited in place; new §12 (contracts/refinement types), §13 (old §12 renumbered), §11 items 11–20, §0.2 conflicts C9–C18, all cross-referenced sections |
| `grammar.ebnf` | Quantifier placement, const generic args, `never`, CS-5, duplicate-alternative cleanups |
| `levy_contract.h` | Added blame/kind helpers and more snapshot helpers (same API contract) |
| `levy_rt.h` | **Only** added `err_target`/`err_slot` to `levy_ctx`, `string.h`, and `levy_err_bail`; removed `_Thread_local` setjmp API (matches spec C1) |
| `verify/grammar_to_lark.py`, `verify/parse_examples.py`, `verify/levy.lark`, `verify/VERIFICATION.md` | Mechanical verification tools/report |

## 2. Conflicts found and resolutions

| # | Before | Conflict | Resolution chosen (alternatives considered) |
|---|---|---|---|
| C9 | `QuantExpr` was inside `PrimaryExpr` (highest binding power) while §1.4 puts quantifiers at level 15 (lowest). | `a && forall i in ...` could not be parsed consistently; grammar and precedence table disagreed. | Moved quantifiers to `Expr = QuantExpr \| CoalesceExpr`. Alternative: leave in `PrimaryExpr` and change the table (rejected: `forall` body must extend maximally to the right, e.g. `forall i in 0..n : i > 0 && ok`). |
| C10 | `TypeArg = Type` only. | Explicit `f.[i32, 4]()` could not be parsed unambiguously (bare identifier type vs const). | Added `TypeArg = Type \| "const" , NoStructExpr`. Alternative: rely solely on inference (rejected: makes generic `const N` unusable when not inferable); alternative `f.[i32, 4]` with symbol-table feedback (rejected: violates no-lookahead goal). |
| C11 | Keywords `pure`, `spec`, `requires`, `ensures`, `ensures_err`, `invariant`, `decreases`, `assert`, `forall`, `exists` reserved; some old programs may use them as names. | Existing identifiers break. | Reserved globally; `result`/`old`/`err` kept contextual via [CS-5]; `to` remains contextual [CS-4]. Alternatives: make all contextual (more parser states, error-prone) or add `_` prefixes automatically (magic). |
| C12 | §8.1 uses `never` return type, but `never` is not a primitive/keyword and grammar rejects it. | The stdlib signatures could not be parsed. | Added `never` to `PrimType` and keywords (bottom type). Alternative: change stdlib signatures to `()` (loses divergence coercion). |
| C13 | `spec fn` bodies erased from the binary; if the user calls one at runtime with `--contracts=off`, would the error disappear? | Mode-dependent type checking. | Diagnose runtime `spec fn` calls in every mode in the front end before erasure. Alternative: only diagnose in `full` (rejected: mode would change accepted programs). |
| C14 | `assert` is a statement-level check, not a contract clause. | If `assert` were gated by `--contracts=off`, disabling contracts would change behavior. | `assert` is **always** active (all modes); v2 `prove` additionally attempts static discharge. Alternative: fold `assert` into `requires` (would make it pure and removable; rejected because explicit assertions must survive `--contracts=off`). |
| C15 | Quantifiers are allowed in contract clauses but not in the type-level fragment. | Users may want `forall` in `{ x: [i32; N] \| forall ... }`; adding it breaks v2 SMT determinism. | v1 excludes quantifiers from refinement predicates/array bounds → E0804. Kept in contract clauses; open question 9. Alternatives: restrict contract quantifiers too (too limiting) or allow quantifiers in types (rejected for v1). |
| C16 | v1 runtime type-level arithmetic is exact-width; v2 SMT uses mathematical integers. | Potential soundness mismatch at overflow. | Documented explicitly; v2 `prove` must prove no-overflow side-conditions or reject. Alternatives: make v1 use big integers (not C11-cost-free), or make SMT bitvector-based (deferred). Open question 8. |
| C17 | `spec fn` is contract-only and erased; contracts on it would create obligations with no body to blame. | Ambiguous responsibility. | Disallow contract clauses on `spec fn`; only `pure fn`/ordinary `fn` may have contracts. Alternative: allow and blame caller (deferred). |
| C18 | The feature demands reading a `&T` parameter as `p` (exit) and `old(p)` (entry); §3.9 requires explicit `*p` for references. | Contract `p` in value position had reference type, not pointee. | Contract-only rule: reference parameter name in a value position denotes its pointee; `old(p)` snapshots pointee at entry; `*p` remains valid. Alternative: require explicit `*p` everywhere (rejected: contradicts feature wording). |
| C1 (from prior revision) | `levy_rt.h` still used `_Thread_local levy_err_target` + `longjmp`. | Needed `ctx->err_target` / `ctx->err_slot` for `ensures_err`/exit-order lowering and C11 portability. | Added fields `int err_target; void *err_slot;` and `levy_err_bail`; removed setjmp declarations. Queue refcount part of C1/C3 remains open (not contract-related). |
| C7 (from prior revision) | `levy_rt.h` debug check macro. | Already renamed to `LEVY_DBG_CHECK` before this pass; `LEVY_CHECK(id, cond)` is now exclusively `levy_contract.h`. | No further change needed. |

## 3. `LEVY_SPEC.md` section-by-section (before → after)

| Section | Before | After |
|---|---|---|
| §0.2 | C1–C8 | C9–C18 appended |
| §0.4 #5 | const generics `const N: Type` only | adds explicit `f.[i32, const 4]()` syntax |
| §1.2 | no `never`; contextual `result`/`old`/`err` | `never` added; [CS-5] reference; bottom-type note |
| §1.4 | level 15 "valid in ... refinements" | says quantifiers only at expression top level; not in v1 refinements; `forall`/`exists` precedence clarified |
| §2.1 | `Expr` not shown; `RangeExpr` used NoStructExpr | `Expr = QuantExpr \| CoalesceExpr`; `RangeExpr` updated; `TypeArg` const form; `ErrorContractTarget` summary |
| §2.2 | CS-1 – CS-4 | CS-1 – CS-5, new [CS-5] |
| §3.1/§3.2 | no `never` | `never` bottom type added to Fixed/primitives |
| §3.12 | 2 bullets | expanded: aliases, checking sites, const args, out-of-scope list, v1/v2 pointer |
| §4.1 | entry clause ordering vague | exact order: parameter refinements → `requires` → `old` snapshots; exit label; refinement checks; item 8 |
| §5.4 | contract row mentioned modes; no missing-`ensures_err`/missing-`decreases` rows | rows added; `assert` non-gating; `spec fn` runtime call row |
| §6.2 | already referenced §11.17 | cross-reference preserved (item now exists in §11.17) |
| §9.3, §9.6, §9.11 | fragments with `{ ... }`/bare block | made complete parseable examples (mechanical verification fix) |
| §9.12 | contract lowering example | unchanged; cross-referenced from §12.6.5 as the complete C example |
| §11 heading | "Top 10" | "+ 10 Contract Diagnostics" (items 11–20) |
| §11 items | 1–10 only | 11 E0801, 12 E0802, 13 E0805, 14 E0803, 15 E0804, 16 E0806, 17 E0807 (missing `ensures_err`), 18 E0808, 19 E0810, 20 E0811 |
| §12 | (was "Open Questions") | NEW top-level section: 12.1 functions/contracts, 12.2 loop/assert, 12.3 pure/spec, 12.4 build modes, 12.5 decidable fragment + types, 12.6 runtime/blame/exit order, 12.7 seven worked programs |
| §13 | (old §12) Open Questions 1–7 | preserved 1–7; added 8–16 (contracts/refinement) |

## 4. `grammar.ebnf` rule-by-rule (before → after)

| Rule | Before | After |
|---|---|---|
| `Expr` | `= CoalesceExpr` | `= QuantExpr \| CoalesceExpr` |
| `NoStructExpr` | `= CoalesceExprNoStruct` | `= QuantExprNoStruct \| CoalesceExprNoStruct` |
| `PrimaryExpr` | included `QuantExpr` | removed `QuantExpr` |
| `PrimaryExprNoStruct` | included `QuantExprNoStruct` | removed |
| `RangeExpr` | `NoStructExpr , ".." , [ "=" ] , NoStructExpr` | `CoalesceExprNoStruct` on both sides (no nested quantifier/struct) |
| `TypeArg` | `= Type` | `= Type \| "const" , NoStructExpr` |
| `CoalesceRhs` | `JumpExpr \| CoalesceExpr` | `CoalesceExpr` (deduplicated) |
| `CoalesceRhsNoStruct` | `JumpExpr \| CoalesceExprNoStruct` | `CoalesceExprNoStruct` |
| `ClosureBody` | `Block \| Expr` | `Expr` (Block is an Expr primary; deduplicated) |
| `PrimType` | no `never` | added `"never"` |
| new `[CS-5]` comment | absent | contextual `result`/`old`/`err` resolution |
| `ContractClause`, `ErrorContractTarget`, `LoopContract` | present in previous input | unchanged; comments clarified (AND combination, target forms) |
| `FnDecl`/`MethodDecl` compact (`[pure\|spec] [recursive]`) | present | unchanged; now matches §12.3 explicitly |
| `QuantExpr` / `QuantExprNoStruct` | present, now top-level only | definitions unchanged, placement changed via `Expr` |

## 5. New diagnostics (exact text in §11 items 11–20)

| # | Code | Diagnostic |
|---:|---|---|
| 11 | E0801 | impure function called in a contract |
| 12 | E0802 | `old(...)` outside a postcondition |
| 13 | E0805 | `result`/`err` outside its clause |
| 14 | E0803 | loop `invariant` without `decreases` |
| 15 | E0804 | refinement predicate outside the decidable fragment |
| 16 | E0806 | `spec fn` called from runtime code |
| 17 | E0807 | function with `ensures` can error-exit without `ensures_err` |
| 18 | E0808 | `pure fn`/`spec fn` mutates |
| 19 | E0810 | `decreases` expression not integer |
| 20 | E0811 | `ensures_err` target mismatch |
| — | E0809 | `--contracts=prove` is v2-only (mode flag; referenced in §12.4) |

## 6. Contract mode and runtime semantics (summary of additions)

- Modes: `off=0`, `requires=1`, `full=2`, `prove=3`; compile-time flag only;
  recorded in the binary via `levy_contract_mode` and `levy_contract_mode_tag`.
- Contract table: `LevyContract { fn, expr, file, line, kind }`; `LEVY_CHECK(id, cond)`
  expands to `((void)0)` in `off` and calls cold `_Noreturn levy_contract_fail(id)`.
- Blame: `requires→caller`, `ensures/ensures_err→callee`, `invariant/decreases→loop`,
  `refinement→refinement`, `assert→assert`; exact message format defined in §12.6.2.
- Exit order: postconditions are evaluated at the exit label **before** `defer` blocks
  and `levy_stack_restore`, for normal return, `?`, and `bail ... to` (exact 5-step
  orders in §12.6.3).
- `old(...)` snapshots only referenced subexpressions (e.g. `old(a.len)`), captured
  after preconditions pass.
- Decidable fragment defined in §12.5.1; v1 runtime semantics and v2 SMT semantics
  stated separately in §12.5.3–§12.5.4; user proofs/tactics/arbitrary type computation
  explicitly out of scope.

## 7. Runtime header changes

- `levy_contract.h`: added `levy_contract_blame`, `levy_contract_kind_name`, snapshot
  helpers `levy_snap_i32`, `levy_snap_u32`, `levy_snap_usize`, `levy_snap_f32`,
  `levy_snap_bool`, `levy_snap_read`. Existing `LEVY_CHECK`, modes, table, handler,
  and `_Noreturn` failure entrypoint remain as specified.
- `levy_rt.h`: added `#include <string.h>`; added `int err_target; void *err_slot;` to
  `levy_ctx`; replaced the `_Thread_local`/setjmp declarations with
  `LEVY_ERR_NONE` and `levy_err_bail(...)` (documented as satisfying prior C1).
  Nothing else in `levy_rt.h` was modified; queue refcount (C3) remains an open item.

## 8. Mechanical verification

See `verify/VERIFICATION.md` for the full report. Summary: grammar loads in Lark
1.3.1; LALR reports 17 reduce/reduce conflicts confined to documented [CS-1]
statement/expression boundaries (no left recursion, no shift/reduce); 26/31 ```levy
blocks parse (5 known §8 signature-listing failures); all 7 new §12.7 programs parse;
headers compile with `gcc -std=c11 -Wall -Wextra`.
