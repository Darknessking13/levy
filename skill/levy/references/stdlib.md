# Levy v1 standard library

Import modules individually, for example `import std::str;` or
`import std::testy;`. The standard library ships as five independent library
projects under `std/<name>/` (`levy.toml`, `src/lib.levy`, `tests/`):
`std::arr`, `std::io`, `std::str`, `std::thread` and `std::testy`.

- Inspect `std/<name>/src/lib.levy` in a compiler checkout for the exact public
  declarations and `std/<name>/tests/` for runnable usage.
- `LEVY_STD_DIR` overrides the directory containing those projects. Within each
  search directory, `<name>/levy.toml` takes precedence over legacy
  `<name>.levy`.
- Avoid private `__levy_*` runtime hooks in application code.
- Build any project with `levyc build std/<name> --release`, or run all its
  tests with `levyc test std/<name> --contracts=full` (or one file with
  `levyc run std/<name>/tests/<file>.levy --contracts=full`).

Byte text is `[:]const u8` for input and `[+]u8` for owned/mutable results.
Array lengths and indices are `i64`. Absence uses `T?` with `Some`/`null`;
fallible APIs return `T ! E` and compose with `?`.

## `std::str` — byte strings, UTF-8 and parsing

`pub enum ParseErr { Empty, InvalidDigit, Overflow }`

| Function | Signature / behavior |
| --- | --- |
| `len(s)` | `(s: [:]const u8) -> i64`; byte length (`s.len` also works) |
| `eq(a, b)` | `([:]const u8, [:]const u8) -> bool`; bytewise equality |
| `trim(s)` | `([:]const u8) -> [:]const u8`; borrows a sub-slice without ASCII whitespace (`space`, `\t`, `\n`, `\r`, VT, FF) |
| `starts_with(s, p)` / `ends_with(s, suf)` | `([:]const u8, [:]const u8) -> bool` |
| `find(s, pat)` | `([:]const u8, [:]const u8) -> i64?`; first byte offset, `Some(0)` for empty pattern |
| `contains(s, pat)` | `([:]const u8, [:]const u8) -> bool` |
| `split(s, sep)` | `([:]const u8, u8) -> [+][:]const u8`; preserves empty fields; keep `s` alive |
| `words(s)` | `([:]const u8) -> [+][:]const u8`; splits on ASCII whitespace, skipping empty words |
| `is_valid_utf8(s)` | `([:]const u8) -> bool`; strict UTF-8 validation including overlong/surrogate/range checks |
| `parse_i64(s)` | `([:]const u8) -> i64 ! ParseErr`; optional leading `+`/`-`, digits only, no surrounding spaces or underscores, detects overflow |
| `parse_f64(s)` | `([:]const u8) -> f64 ! ParseErr`; runtime-backed float parser with the same error variants |

A literal like `"abc"` is `[:]const u8`; indexing yields a byte. `split` and
`words` return slices that borrow the original input, so keep `s` alive through
the last use. Trim input explicitly before `parse_i64`/`parse_f64` if whitespace
is allowed.

```levy
import std::io;
import std::str;

fn show(line: [:]const u8) {
    guard let Some(i) = str::find(line, "=") else {
        io::eprintln("expected name=value");
        return;
    };
    let name = str::trim(line[..i]);
    match str::parse_i64(str::trim(line[i + 1..])) {
        Ok(n) => io::println(str(name, ": ", n)),
        Err(str::ParseErr.Overflow) => io::eprintln("out of range"),
        Err(_) => io::eprintln("expected an integer"),
    }
}

fn main() {
    show("apples = 12");
    show("pears = bad");
}
```

`str("x=", x)` is the built-in variadic builder returning `[+]u8`;
`format(&out, "x=", x)` appends to an existing `var out: [+]u8`. Arguments are
concatenated directly; there are no `{}` placeholders.

## `std::io` — console and files

`pub enum IoErr { NotFound, PermissionDenied, IoFailure, InvalidUtf8 }`

| Function | Signature / behavior |
| --- | --- |
| `print(s)` | `([:]const u8) -> ()`; stdout without a newline |
| `println(s)` | `([:]const u8) -> ()`; stdout with a trailing newline |
| `eprintln(s)` | `([:]const u8) -> ()`; stderr with a trailing newline |
| `read_file(path)` | `(path: [:]const u8) -> [+]u8 ! IoErr`; owned file contents |
| `write_file(path, data)` | `([:]const u8, [:]const u8) -> () ! IoErr`; write bytes to a file |
| `append_file(path, data)` | `([:]const u8, [:]const u8) -> () ! IoErr`; append bytes to a file |
| `read_line()` | `() -> [+]u8 ! IoErr`; reads a line with the newline stripped; clean EOF returns an empty successful line |

Match `Ok`/`Err(io::IoErr.NotFound)`, `Err(io::IoErr.PermissionDenied)` and a
fallback for the other variants. Because clean EOF is `Ok("")`, a loop that
stops only on `Err` can run forever — read a known count, define an empty-line
terminator, or use `read_file` when preserving blank lines matters. A single
`io::println` call takes one byte slice; compose text first with `str(...)` or
`format(...)`.

## `std::arr` — generic array and slice helpers

All helpers are generic over `T` and accept a frozen slice `[:]const T` unless
noted. Callbacks receive elements by `&const T`.

| Function | Signature / behavior |
| --- | --- |
| `swap(a, b)` | `[T](a: &T, b: &T)`; swap two mutable values |
| `find(xs, pred)` | `[T, F: fn(&const T) -> bool](xs, pred) -> i64?`; first matching index or `null` |
| `filter(xs, pred)` | `[T, F: fn(&const T) -> bool](xs, pred) -> [+]T`; owned new buffer of matching elements |
| `map(xs, f)` | `[T, U, F: fn(&const T) -> U](xs, f) -> [+]U`; owned new buffer of mapped values |
| `fold(xs, init, f)` | `[T, A, F: fn(A, &const T) -> A](xs, init, f) -> A`; left fold |
| `sort(xs, less)` | `[T, F: fn(&const T, &const T) -> bool](xs: [:]T, less)`; in-place heap sort using a strict less-than predicate (not stable) |

```levy
import std::arr;
import std::io;

fn main() {
    var xs: [i64; 4] = [4, -2, 7, 1];
    arr::sort(xs[..], |a, b| *a < *b);
    let positive = arr::filter(xs[..], |x| *x > 0);
    let zero: i64 = 0;
    let sum = arr::fold(positive[..], zero, |acc, x| acc + *x);
    io::println(str(positive, " sum=", sum));
}
```

## `std::thread` — host thread utilities

| Function | Signature / behavior |
| --- | --- |
| `hardware_threads()` | `() -> i64`; usable processor count |
| `sleep_ms(ms)` | `(ms: i64) -> ()`; sleep for milliseconds |

For workers, queue messaging and shared endpoints (`Queue[T]`,
`Sender[T]`/`Receiver[T]`, `spawn`, `spawn_contained`), use the language's
concurrency primitives; see [advanced.md](advanced.md#workers-and-queues).

## `std::testy` — pure-Levy testing framework

`import std::testy;` turns an ordinary executable `.levy` file into a test
program. The public facade is `std/testy/src/lib.levy`; the complete framework
specification and rendered report mockups are in `std/testy/DESIGN.md`.

### Configuration and entry points

```levy
pub enum ColorMode { Always, Never, HighContrast }

pub enum OutputFormat {
    Tree, Compact, Verbose, Tap, Jsonl, Quiet,
}

pub struct Config {
    pub title: [:]const u8 = "testy",
    pub color: ColorMode = ColorMode.Always,
    pub format: OutputFormat = OutputFormat.Tree,
    pub max_width: i64 = 80,                // clamped to 60..140
    pub filter: [:]const u8 = "",           // substring match on "suite::test"
    pub exclude: [:]const u8 = "",          // substring exclusion
    pub tag_filter: [:]const u8 = "",       // exact tag match when non-empty
    pub fail_fast: bool = false,
    pub max_failures: i64 = 0,              // 0 = unlimited
    pub show_notes_on_pass: bool = false,
    pub update_snapshots: bool = false,
    pub junit_path: [:]const u8 = "",       // optional JUnit XML file
    pub jsonl_path: [:]const u8 = "",       // optional NDJSON log file
    pub default_seed: u64 = 0x9E37_79B9_7F4A_7C15,
}

pub fn default_config() -> Config             // ANSI Tree output
pub fn plain_config() -> Config               // ColorMode.Never, Tree
pub fn ci_config(title: [:]const u8) -> Config // ASCII TAP v13
```

Entry points:

```levy
pub fn run[F: fn(&Runner)](cfg: Config, body: F) -> Summary
pub fn run_default[F: fn(&Runner)](body: F) -> Summary
pub fn run_and_exit[F: fn(&Runner)](cfg: Config, body: F) -> never
pub fn summary_ok(s: &const Summary) -> bool
pub fn exit_for_summary(s: &const Summary) -> never
```

`run_and_exit` exits `1` when `Summary.failed > 0` or `xpassed > 0`, otherwise
`0`. `Summary` exposes `total`, `passed`, `failed`, `skipped`, `todos`,
`xfailed`, `xpassed`, `snap_updated`, `assertions`, `suites_run`.
`ColorMode.Never` emits pure ASCII; `ColorMode.HighContrast` selects a brighter
palette. `OutputFormat.Jsonl` writes NDJSON to stdout; `junit_path` and
`jsonl_path` additionally write files on completion. Snapshot and report paths
are relative to the process working directory. `--contracts=full` is useful
when tests exercise contracts or traps.

### Suites, cases, lifecycle and filtering

```levy
pub fn suite[F: fn(&Runner)](r: &Runner, name: [:]const u8, body: F)
pub fn test[F: fn(&Case)](r: &Runner, name: [:]const u8, body: F)
pub fn test_try[F: fn(&Case) -> () ! TestFail](r: &Runner, name: [:]const u8, body: F)
pub fn test_tagged[F: fn(&Case)](r: &Runner, tag: [:]const u8, name: [:]const u8, body: F)
pub fn step[F: fn(&Case)](t: &Case, name: [:]const u8, body: F)
pub fn step_try[F: fn(&Case) -> () ! TestFail](t: &Case, name: [:]const u8, body: F) -> () ! TestFail
pub fn skip(r: &Runner, name: [:]const u8, reason: [:]const u8)
pub fn todo(r: &Runner, name: [:]const u8, reason: [:]const u8)
pub fn xfail[F: fn(&Case)](r: &Runner, name: [:]const u8, reason: [:]const u8, body: F)
pub fn with_fixture[Ctx, S: fn() -> Ctx, T: fn(&Ctx), B: fn(&Runner, &const Ctx)](
    r: &Runner, setup: S, teardown: T, body: B,
)
pub fn repeat[F: fn(&Case, i64)](r: &Runner, name: [:]const u8, times: i64, body: F)
```

- Use `test` for soft assertions; use `test_try` when the body calls
  `require_*?` or returns `() ! TestFail`. Use `return Ok(());`.
- `step`/`step_try` attach indented breadcrumbs to failure and verbose reports.
- `skip`/`todo` register lifecycle entries; `xfail` expects failure (unexpected
  pass is reported as `[XPASS]` and fails the run); `skip_now(t, reason)?` skips
  an active case when no failure has been recorded yet.
- `with_fixture` keeps `fixture` in a `var` local, passes `&const Ctx` to the
  body and `&Ctx` to teardown, and runs teardown via `defer`.
- `repeat` runs the body `times` times, stopping at the first failure and
  logging the iteration.
- `Config.filter` matches a substring of the full `suite::test` path;
  `exclude` removes matches; `tag_filter` selects tests declared through
  `test_tagged`.
- Diagnostics: `note(t, msg)`, `log_kv(t, key, val)`, `has_failed(t)`, and
  `skip_now(t, reason)` are re-exported from the arena layer. `skip_now` returns
  `() ! TestFail`; propagate it with `?`.

### Assertions: soft `expect_*` vs hard `require_*`

- **Soft** `expect_*` returns `bool` (or the condition result), records a failure
  with rich diagnostics, and lets the case continue. Use `fail(t, msg)` to fail
  unconditionally.
- **Hard** `require_*` returns `() ! TestFail` (or unwrapped `T ! TestFail`) and
  records the same diagnostic before returning `Err(TestFail.Failed)`. Use `?`
  inside `test_try` or `step_try` so the case stops and `defer` cleanup runs.
- `require_some` and `require_ok`/`require_err` unwrap optionals/error unions
  after checking them; the other `require_*` mirrors check a condition.

| Family | Soft assertions (`-> bool`) | Hard mirrors (`-> () ! TestFail`) |
| --- | --- | --- |
| Boolean/control | `expect(t, cond, msg)`, `expect_true`, `expect_false`, `fail` | `require`, `require_true`, `require_false`, `fail_now` |
| Generic equality | `expect_eq[T](t, actual, expected)`, `expect_eq_msg[T](..., msg)`, `expect_eq_ref[T](t, &const actual, &const expected)`, `expect_ne[T]` | `require_eq`, `require_eq_msg`, `require_eq_ref`, `require_ne` |
| Ordering | `expect_lt`, `expect_le`, `expect_gt`, `expect_ge`, `expect_in_range` (closed `lo <= v <= hi`) | `require_lt`, `require_le`, `require_gt`, `require_ge`, `require_in_range` |
| Floats | `expect_approx_f64(t, actual, expected, abs_eps)`, `expect_approx_f32`, `expect_rel_approx_f64(t, actual, expected, rel_eps)`, `expect_nan_f64`, `expect_finite_f64` | `require_approx_f64`, `require_approx_f32`, `require_rel_approx_f64`, `require_nan_f64`, `require_finite_f64` |
| Strings | `expect_str_eq`, `expect_str_ne`, `expect_str_contains`, `expect_str_not_contains`, `expect_str_starts_with`, `expect_str_ends_with`, `expect_valid_utf8`, `expect_bytes_eq` | `require_str_*`, `require_valid_utf8`, `require_bytes_eq` |
| Slices | `expect_len[T](t, xs, want)`, `expect_empty[T]`, `expect_slice_eq[T]`, `expect_all[T, F](t, xs, pred, desc)`, `expect_any[T, F](t, xs, pred, desc)` | `require_len`, `require_empty`, `require_slice_eq`, `require_all`, `require_any` |
| Optionals | `expect_some[T]`, `expect_none[T]`, `expect_some_eq[T]`, `require_some[T](t, opt) -> T ! TestFail` | `require_none`, `require_some_eq`, `require_some` (unwraps) |
| Error unions | `expect_ok[T, E]`, `expect_err`, `expect_ok_eq`, `expect_err_eq`, `require_ok[T, E](t, res) -> T ! TestFail`, `require_err[T, E](t, res) -> E ! TestFail` | `require_ok_eq`, `require_err_eq`, `require_ok`/`require_err` (unwrap) |
| Pools | `expect_valid_handle[T](t, &const pool, h)`, `expect_stale_handle[T]` | `require_valid_handle`, `require_stale_handle` |

Approximation assertions reject `NaN`, infinities and negative tolerances.
String/bytes failures render caret, multiline LCS, slice-context or hex-dump
diffs; `expect_slice_eq` reports length differences, first differing index,
mismatch count and a context window. Generic equality uses Levy's structural
`==`/`!=` and `str(...)` debug formatting.

```levy
import std::testy;
import std::str;

fn main() {
    testy::run_and_exit(testy::plain_config(), |r| {
        testy::test_try(r, "parse a number", |t| {
            let n = testy::require_ok(t, str::parse_i64("42"))?;
            testy::expect_eq(t, n, 42);
            return Ok(());
        });
    });
}
```

### Tables and matrices

```levy
pub fn table[Row, L: fn(&const Row) -> [+]u8, B: fn(&Case, &const Row)](
    r: &Runner, suite_name: [:]const u8, rows: [:]const Row, label: L, body: B,
)
pub fn table_indexed[Row, B: fn(&Case, &const Row)](
    r: &Runner, suite_name: [:]const u8, rows: [:]const Row, body: B,
)
pub fn matrix[A, B, LA: fn(&const A) -> [+]u8, LB: fn(&const B) -> [+]u8,
              F: fn(&Case, &const A, &const B)](
    r: &Runner, suite_name: [:]const u8, rows: [:]const A, cols: [:]const B,
    row_label: LA, col_label: LB, body: F,
)
```

`table` runs one isolated case per row with a custom label;
`table_indexed` labels rows `#0`, `#1`, ...; `matrix` runs the Cartesian
product rows × cols and renders an ASCII grid with `.` pass, `X` fail and `-`
skip cells plus a passed-count legend.

### Contained abort and contract/trap testing

```levy
pub enum ContractBlame {
    Any, Requires, Ensures, EnsuresErr, Refinement, Invariant, Decreases,
    Assert, Bounds, Overflow, Unwrap, PoolStale,
}

pub fn expect_abort(t: &Case, handle: Thread, expected_substr: [:]const u8) -> bool
pub fn expect_no_abort(t: &Case, handle: Thread) -> bool
pub fn expect_trap(t: &Case, handle: Thread, blame: ContractBlame) -> bool
pub fn expect_trap_containing(t: &Case, handle: Thread, blame: ContractBlame,
                              expected_substr: [:]const u8) -> bool
// plus require_abort, require_no_abort, require_trap, require_trap_containing
```

Start a worker with `spawn_contained worker()` and pass the returned `Thread`.
The assertion joins it and checks whether it aborted, its exact §12.6 blame
kind, and/or a substring of its diagnostic. This tests real in-process traps
under ASan/UBSan without spawning a subprocess. An `expect_trap` with
`ContractBlame.Any` and `""` matches any abort.

```levy
fn checked_div(a: i64, b: i64) -> i64 requires b != 0 { return a / b; }
thread fn trap_div_zero() { let _ = checked_div(10, 0); }

testy::test(r, "rejects zero divisor", |t| {
    testy::expect_trap(t, spawn_contained trap_div_zero(), testy::ContractBlame.Requires);
});
```

### Property-based testing and shrinking

```levy
pub struct Rng { state: u64 }
pub struct PropConfig {
    pub trials: i64 = 100,
    pub seed: u64 = 0,          // 0 inherits Runner.cfg.default_seed
    pub max_shrinks: i64 = 128,
}

pub fn rng_new(seed: u64) -> Rng
pub fn rng_u64(rng: &Rng) -> u64
pub fn rng_bool(rng: &Rng) -> bool
pub fn rng_i64_range(rng: &Rng, lo: i64, hi: i64) -> i64       // inclusive
pub fn rng_u8_range(rng: &Rng, lo: u8, hi: u8) -> u8
pub fn rng_f64_unit(rng: &Rng) -> f64                          // [0, 1)
pub fn rng_ascii_str(rng: &Rng, max_len: i64) -> [+]u8
pub fn rng_bytes(rng: &Rng, max_len: i64) -> [+]u8
pub fn rng_i64_array(rng: &Rng, max_len: i64, lo: i64, hi: i64) -> [+]i64

pub fn prop[F: fn(&Case, &Rng)](r: &Runner, name: [:]const u8,
                                cfg: PropConfig, body: F)
pub fn for_all_i64[F: fn(&Case, i64)](r: &Runner, name: [:]const u8,
    lo: i64, hi: i64, cfg: PropConfig, body: F)
pub fn for_all_i64_pair[F: fn(&Case, i64, i64)](...)
pub fn for_all_bytes[F: fn(&Case, [:]const u8)](r, name, max_len, cfg, body)
pub fn for_all_i64_slice[F: fn(&Case, [:]const i64)](r, name, max_len, lo, hi, cfg, body)
```

The PRNG is deterministic (SplitMix64 seeding with xorshift64* output).
`for_all_*` probes boundary/edge values first, then random samples; on the
first failure it shrinks integers toward zero (binary search) and slices by
delta debugging (drop chunks/prefixes/suffixes, then shrink elements), bounded
by `cfg.max_shrinks`. Failures report the original and minimal input, shrink
steps, trial number and a `PropConfig { seed: 0x..., trials: ..., .. }` replay
hint. Property bodies can be re-run during shrinking, so keep them
deterministic and side-effect-free. Pass an explicit non-zero seed to reproduce
a run; `seed: 0` inherits `Config.default_seed`.

### Snapshots

```levy
pub fn expect_snapshot(t: &Case, path: [:]const u8, actual: [:]const u8) -> bool
pub fn require_snapshot(t: &Case, path: [:]const u8, actual: [:]const u8) -> () ! TestFail
```

In normal mode a missing golden file fails with a hint to set
`Config.update_snapshots = true`; a mismatch renders a unified line diff.
In update mode the golden file is written and the case is marked
`TestStatus.SnapUpdated` (`[SNAP]`). Paths resolve from the process working
directory. Only enable update mode intentionally.

### Parallel worker outcomes

```levy
pub struct WorkerOutcome {
    pub suite: [..64]u8, pub name: [..96]u8, pub passed: bool,
    pub checks: i64, pub detail: [..256]u8,
}
pub fn worker_pass(suite: [:]const u8, name: [:]const u8, checks: i64) -> WorkerOutcome
pub fn worker_fail(suite: [:]const u8, name: [:]const u8, checks: i64,
                   detail: [:]const u8) -> WorkerOutcome
pub fn collect_worker_results(r: &Runner, q: Queue[WorkerOutcome], count: i64)
```

Workers are ordinary `thread fn` jobs returning flat `WorkerOutcome` values
over a `Queue[WorkerOutcome]`. The main thread drains exactly `count` results;
all terminal output stays serialized on the main thread.

### Styling, ASCII and record types

The facade also exports building blocks for custom reporters:
`Style`, `visible_len`, `strip_ansi`, `pad_right`, `write_styled`; box/bar
helpers `write_box_top`, `write_box_row`, `write_bar`; and record types
`Runner`, `Case`, `Summary`, `TestStatus`, `TestFail`, `FailKind`, `Span`,
`TestRecord`, `FailureRecord`, `NoteRecord`, `SuiteFrame`. `note`, `log_kv`,
`has_failed` and `skip_now` come from the arena layer. ANSI-aware width helpers
ignore SGR escapes when aligning boxes and bars.

### Testy quick checklist

1. Use `testy::run_and_exit(testy::plain_config(), |r| { ... });` in
   executable test files under `tests/`.
2. Use `test_try` for bodies that call `require_*?`; finish them with
   `return Ok(());`.
3. Use `plain_config()` for golden monochrome output and `ci_config(title)`
   for TAP v13.
4. Import the public API as `import std::testy;`; do not import `src::...`
   internals.
5. Run all package tests with `levyc test --contracts=full` (or one file with
   `levyc run tests/your_test.levy --contracts=full`); use `--release` when
   checking release-mode contract behavior. Tests run with the package root as
   the working directory.
