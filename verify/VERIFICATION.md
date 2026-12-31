# Mechanical verification report (v-contracts revision)

Environment: Python 3, Lark 1.3.1 (`python3 -c "import lark"` succeeded).

## 1. Grammar conversion

- `verify/grammar_to_lark.py` converts `grammar.ebnf` (ISO EBNF, nested `(* *)` comments removed)
  into `verify/levy.lark` (126 grammar rules).
- **Earley**: loads and parses OK. No left-recursion error was reported.
- **LALR**: 17 reduce/reduce conflicts, in two documented groups (no shift/reduce conflicts):
  1. `assign_or_expr_stmt : block_ended_expr` vs `control_expr : block_ended_expr`
     (the [CS-1] block-ended statement rule; the deterministic recursive-descent
     parser resolves this by the first-token dispatch rule).
  2. `defer_stmt : DEFER block` vs `block_ended_expr : block`
     (same statement/expression boundary; `defer { ... }` always wins).
- Adding the quantifier relocation (`Expr = QuantExpr | CoalesceExpr`) removed the
  earlier PrimaryExpr duplicate conflicts; removing the duplicated `JumpExpr`/`Block`
  alternatives from `CoalesceRhs`/`ClosureBody` removed the rest of the accidental
  conflicts. The remaining two groups are the explicitly specified context-sensitive
  points, not accidental ambiguity.
- No left recursion was introduced by the new rules.

## 2. Parsing every ```levy code block in LEVY_SPEC.md

`verify/parse_examples.py` extracts all 31 ```levy fenced blocks and parses each with
Lark's Earley parser (`ambiguity="resolve"`).

- **26 / 31 pass** (including all 6 original §10 worked examples and all 7 new §12.7
  contract programs).
- **5 known failures**, all in §8, and all are *informative API signature listings*
  rather than complete Levy programs:
  - §8.1 line 667: uses variadic pseudo-params `args...`, `assert <cond: bool>;`, and
    `default.[T]()` without bodies.
  - §8.2 line 681, §8.3 line 699, §8.4 line 730, §8.5 line 743: declaration lists
    without bodies/semicolons and with comments on the same line.
  They were left as prose listings (changing them to valid declarations would require
  adding variadic parameters to the language, which is out of scope for this revision).

Earlier fragment examples (§9.3 bare block, §9.6 enum+match, §9.11 `{ ... }`) were made
complete so they parse; see CHANGELOG_CONTRACTS.md.

## 3. New contract examples parsed (all pass)

| Section | Program | Contract features exercised |
|---|---|---|
| 12.7.1 | `bank.levy` (pass) | refinement alias, `pure fn`, `requires`, `ensures` |
| 12.7.2 | `sum.levy` | `invariant`, `decreases`, `old(...)`, `assert` |
| 12.7.3 | `allpos.levy` | `forall`, `pure fn` runtime, `spec fn` in contract |
| 12.7.4 | `fixed.levy` | `[T; N]`, `const N`, explicit `const 3` generic arg |
| 12.7.5 | `div.levy` | `ensures_err`, `err`, `T ! E` |
| 12.7.6 | `bank.levy` (fail) | failing `requires`, exact blame message |
| 12.7.7 | `proof.levy` (fail) | failing `ensures`, exact blame message |

## 4. C header compile check

`verify/header_compile_test.c` includes both `levy_rt.h` and `levy_contract.h` with
`LEVY_CONTRACT_MODE_FULL` and compiled cleanly:

```
gcc -std=c11 -Wall -Wextra -I. -c verify/header_compile_test.c -o /tmp/levy_test.o
exit=0
```
