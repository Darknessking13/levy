#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_rt.c -o /tmp/opencode/levy_rt_check.o
cc -std=c11 -Wall -Wextra -Werror -c runtime/levy_contract.c -o /tmp/opencode/levy_contract_check.o
cargo test --workspace
out=$(./target/debug/levyc run examples/01_hello.levy)
test "$out" = "hello, Levy v1!"
echo "hello example: $out"
if python3 -c 'import lark' >/dev/null 2>&1; then
  python3 tools/check_grammar.py
else
  echo "SKIP check_grammar.py (python3 lark not installed)"
fi
echo "ALL TESTS PASSED"
