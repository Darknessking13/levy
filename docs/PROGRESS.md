# Progress

Last updated at the start of the M6–M18 continuation run.

## Baseline (committed M0–M5)

- Tags/commits: M0 `3e18946`, M1 `8d5baf5`, M2 `b193bbf`, M3–M4 `092ad8c`,
  M5 `a4301b6`.
- Full baseline command:
  `export PATH="$HOME/.cargo/bin:$PATH"; cargo test --workspace`
- Result: 30 tests passed, 0 failed:
  - levy-diag 2, levy-lexer 7, levy-parser 6, parser spec/examples 2,
    levyc snapshots/CLI 13.
- `cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c` and
  `... runtime/levy_contract.c` passed.
- `python3 tools/check_grammar.py`: 126 rules, no left recursion, 25 spec
  blocks parsed, 6 known-informative blocks, 0 unexpected failures.
- Known baseline state: M6+ constructs parse and emit span-bearing E1009
  "not yet implemented" diagnostics; `std::str`/`arr`/`thread` are declaration
  stubs; contract clauses rejected at sema; thread/queue runtime APIs are stubs.

## Author-decision pass (after baseline, before M6)

Implemented:
- Module root via `levy.toml` discovery or `--root`.
- Pointer-width `usize`/`isize` in sema; literal default changed to `i32`.
- `--release` default contract mode changed to `requires` (debug `full`).
- f64 `str` formatting changed to `%.17g`.
- Spec contract-default text updated and logged in `docs/DECISIONS.md`.
- Test fixture updates for author literal-default decision.

Pending:
- `as` checked/wrap lowering, `to[T]`/`wrap[T]`, saturating float-to-int,
  Euclidean float `%`.
- M6–M18 implementation items (tracked below as milestones land).

### Test counts after author-decision pass

- Pending verification after fixture updates.
