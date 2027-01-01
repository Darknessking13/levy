# Bootstrapping Levy

M18 delivers a working compiler component in Levy: [the lexer](../bootstrap/lexer.levy).
The Rust `levyc` still parses, checks, lowers and emits C for it. The resulting
executable can scan itself. A compiler capable of rebuilding itself remains a
later milestone.

## Build and reproduce

From a clean checkout on Linux with Cargo, Python 3.9+, GCC and Clang:

```sh
python3 tools/bootstrap.py
python3 tools/bootstrap.py --sanitize --out target/bootstrap-san
printf '%s\n' bootstrap/lexer.levy | target/bootstrap/lexer-gcc
target/debug/levyc check bootstrap/lexer.levy --emit-token-spans
```

The default build selects stage 0 with `cargo build --locked --offline -p levyc`.
Pass `--levyc PATH` to test another build. The script fixes the working
directory, standard library path (`LEVY_STD_DIR=std`), locale, time zone,
source date and contract mode (`full`). It uses separate compiler processes
to compare AST, typed IR and generated C byte for byte. Each C compiler builds
its own executable twice from stdin using the same runtime, `-std=c11 -Wall
-Wextra -Werror -pthread -lm`. `--sanitize` adds ASan, UBSan and
`-fno-sanitize-recover=all`. Two builds **with the same toolchain and flags**
must produce identical executables. Different compiler versions, targets or
sanitizer modes can produce different binaries. The script reports the C
SHA-256 and publishes `lexer.{ast,ir,c}`, `lexer-gcc` and `lexer-clang` to
`target/bootstrap/` or `--out` after the checks pass.

### Scanner interface and tests

The executable reads one file name from stdin, followed by LF. Use a UTF-8
source file; the scanner strips an initial BOM and normalizes CRLF and bare CR
to LF. The Rust reference is the lexer-only `levyc check FILE --emit-token-spans`.
Both programs write `kind<TAB>start<TAB>end<LF>` to stdout, including `eof`.
Keywords and punctuation use their spelling. Spans are half-open byte ranges
in the normalized file. The source and range together identify the exact lexeme.
Lexer errors use the same record format with a code on stderr; scanning
continues. Exit status is 0 for success and 1 for lexical errors. The Levy
driver uses 2 for file errors. Neither protocol includes decoded literal values.

`cargo test -p levyc --test m18` runs the sanitizer build and differential
tests. Both executables must agree with Rust on status and both byte streams
for every [shared vector](../bootstrap/vectors.json), their own source and
every `.levy` file below `std/`, `examples/` and `tests/`. The vectors include
fragments, normalization, longest-match operators, nested comments, malformed
numeric and string literals, and recovery after non-ASCII characters. Coverage
must reach all 126 token kinds and L0001–L0017. The Rust lexer and its existing
snapshots remain an independent reference.

## Plan and acceptance criteria

1. **Stage 0 (today).** Pin the Rust workspace, runtime headers and sources,
   standard library and host toolchains. Require passing workspace, grammar and
   bootstrap tests. Keep the Rust compiler available for differential testing.
2. **Front end.** Change `emit` to append fixed-size `(kind, source, start, end)`
   records to a caller-owned arena. Add literal decoding, then a recursive
   descent parser with an explicit depth limit and synchronization. Use integer
   node indices and separate child lists. Require structural agreement with
   stage 0's `--emit-ast` for the subset and matching rejection codes/spans for
   invalid input. Keep source buffers alive for the whole compilation.
3. **Stage 1.** Compile the Levy compiler using stage 0. Start with a single
   module, `fn`/`return`, typed scalar locals, arithmetic, comparisons, `if`,
   loops and calls. Resolve names and types before emitting C. Compare inferred
   types and evaluation order with stage 0; reject mixed widths and immutable
   writes. Require successful strict C11 compilation with both hosts, identical
   stdout, stderr and status on the subset corpus, and clean sanitizer runs.
   A program outside the subset must fail with a source diagnostic before C
   emission. Add imports, packed records, enums, references, slices, growable
   arrays, matching, error unions and the library intrinsics used by the lexer.
   Stage 1 must then parse, check and emit runnable C for the lexer **and its
   transitively imported modules** and pass the same differential suite.
4. **Stages 2 and 3.** Extend coverage until stage 1 accepts all compiler
   sources. Build stage 2 with stage 1, then stage 3 with stage 2 in clean
   directories. Pin path mappings, flags and runtime revisions. Require byte
   equality of stage 2 and 3 C and same-toolchain binaries, matching diagnostics
   and passing runtime/FFI tests before calling the compiler self-hosted.
   Archive the seed, source revision, tool versions and hashes for reproduction.

## Feature gaps and v1 choices

| Need | Current approach and remaining work |
|---|---|
| Input and output | `std::io` handles files. The scanner reads a path via stdin because `argv` lacks a Levy API. Newlines in paths and invalid UTF-8 input are outside the test protocol. Add argument access and explicit file errors for the compiler driver. |
| Symbols and scopes | Implement interning, a map and a sorted traversal over integer IDs. Use insertion order for diagnostics and generated names. No general map is shipped in `std`. |
| Storage | Use `[+]T` arenas owned by the driver, offsets into input buffers, and short-lived views. Pass scratch buffers into recursive functions. Measure peak usage on the compiler before selecting stack reserves. |
| Dispatch and formatting | Use direct calls and enum tags with `match`. Keep generic callable parameters compile-time only. `str`/`format` are compiler intrinsics; the subset emitter needs byte append and integer formatting before general variadics. |
| Host integration | Retain the C runtime and a small host build script. Add path discovery, process execution, and target layout configuration before replacing that driver. Current pointer-width inference assumes a native build. |
| Correctness | Extend differential tests to decoded literals, malformed modules, ownership checks, overflow, ABI layout, contracts and cleanup. The scanner currently streams records and does not construct a parser token arena. |

## §13 dispositions for v1

These record the shipped v1 rules and the bootstrap scope. [Author decisions](DECISIONS.md#author-decisions-decided-by-author)
take precedence. Future verifier choices below describe boundaries for this
work; they do not establish a new v2 specification.

| §13 | Disposition |
|---|---|
| 1 | Propagate `bail` explicitly through the context and run cleanup. Use refcounted queue handles including moved `Sender`/`Receiver` endpoints. |
| 2 | Use prefix array/slice syntax, `[T]` generics, `T@` handles and `bail ... to`. Historical header comments do not define grammar. |
| 3 | Require explicit numeric conversions between typed widths and signs. Contextual literal typing remains available. |
| 4 | Keep 16-byte `{pool_id, index, generation}` handles with cross-pool checks. |
| 5 | Strings are byte slices. Use `std::str::is_valid_utf8` for validation where needed. A code-point iterator is outside the v1 core. |
| 6 | Keep runtime function pointers out of v1. A C adapter can own callback registration and call exported Levy functions. |
| 7 | Keep explicit `bail Err(e) to target`; no implicit error wrapping. |
| 8 | Use exact-width wrapping in the v1 type fragment. Any future proof over mathematical integers needs overflow obligations or a width-preserving translation. |
| 9 | Keep type predicates and array lengths quantifier-free. Quantifiers belong in contracts. |
| 10 | Keep `.len` and `sizeof` in the type fragment; no general field projection or indexing there. |
| 11 | Evaluate active contracts at runtime. No verifier assumptions about `pure fn` contracts in v1. |
| 12 | A possible error exit with `ensures` needs at least one `ensures_err`; `_` suffices. Exhaustive variant coverage is optional. |
| 13 | `assert` runs in all v1 modes. `--contracts=prove` returns E0809. The author's future verifier policy removes proven assertions and warns while retaining unproven checks. |
| 14 | Debug defaults to `full`, release to `requires`; an explicit mode wins. |
| 15 | Use the existing linear fragment with `min`/`max` and checked user helpers. No additional trusted predicate library. |
| 16 | Plan for entry snapshots of scalar values, pointees and lengths. No reliance on a deep copy or historical slice contents from `old`. |
