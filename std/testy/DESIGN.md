# `std::testy` — Pure-Levy Testing Framework Design Document

- **Module**: `std::testy`
- **Package path**: `std/testy/` (`kind = "lib"`, `entry = "src/lib.levy"`)
- **Implementation language**: 100% pure Levy (zero mandatory C runtime primitives)
- **Status**: Design specification (pre-implementation)

---

## 1. Overview & Design Goals

`std::testy` is the standard-library testing framework for Levy. Today, Levy
tests (including `std/{arr,io,str,thread}/tests/*.levy`) rely on bare `assert`
statements that abort on the very first failure with no suite structure, no
value diffs, no summary counts, and no way to test expected failures, contracts,
or randomized inputs.

`std::testy` replaces ad-hoc `assert` scripts with a full-featured, ergonomic,
zero-heap testing framework written entirely in pure Levy.

### 1.1 Core Principles

1. **100% Pure Levy**: Built solely on `std::io`, `std::str`, `std::arr`,
   `std::thread`, and built-in intrinsics (`str`, `format`, `exit`,
   `spawn_contained`, `Queue`). No C shim files or extra runtime hooks are
   required for v1.0.
2. **Levy-Native Architecture**: Designed from the ground up around Levy v1's
   exact semantics and memory model:
   - Compile-time closures (`[F: fn(...)]`) with direct-style scoped execution
     (no escaping closures or dynamic `Vec<Box<dyn Fn>>` registries).
   - Free-function module API (matching `std::str`, `std::arr`, `std::io`, and
     `std::thread` — no `impl` blocks or user methods required).
   - Data-stack arenas (`[+]T`, `[+]u8`) owned by the top-level runner frame and
     passed downward via Fixed context structs (`Runner`, `Case`), giving $O(1)$
     scope reclamation with zero heap fragmentation and zero GC.
   - Strict exact-width numerics, explicit `copy(...)` discipline, and `defer`
     cleanup guarantees.
3. **High-Signal Diagnostics**: Soft assertions (`expect_*`) collect *every*
   failure inside a test case; hard assertions (`require_*`) short-circuit the
   current test cleanly via `?` (`T ! TestFail`) while still running all `defer`
   cleanups and continuing the rest of the suite.
4. **First-Class Levy Superpowers**: Native testing utilities for Levy's
   signature features — `T?`, `T ! E`, `Pool[T]` generational handles,
   `spawn_contained` abort/trap capture, and §12 contract violation blame checks.
5. **Structured Output with ANSI Colors & Crisp ASCII**: Human-first terminal
   reports built strictly from 7-bit ASCII box-drawing, tree connectors, ratio
   bars, badges, and diffs, layered with semantic ANSI SGR color themes — plus
   machine-readable TAP v13, NDJSON, and JUnit XML exporters.

### 1.2 Non-Goals (v1.0)

- Compile-time reflection or `#[test]` attribute macros (Levy v1 has no proc
  macros; explicit scoped registration keeps test execution 100% transparent,
  debuggable, and zero-magic).
- Mocking frameworks with dynamic vtables (Levy has no trait objects; pass
  generic callable hooks `[F: fn(...)]` or plain stub structs instead).
- Networked/IDE RPC test protocols (covered via NDJSON / TAP / JUnit output).

---

## 2. Package Layout & Module Architecture

`std/testy` follows the standard library package layout defined in
`std/README.md` and `docs/PROJECTS.md`.

```text
std/testy/
|-- DESIGN.md                 # This design specification
|-- levy.toml                 # Package manifest (kind = "lib")
|-- src/
|   |-- lib.levy              # Public facade & `pub import` re-exports
|   |-- config.levy           # Config, ColorMode, OutputFormat, Verbosity, Theme
|   |-- arena.levy            # Span, TestRecord, FailureRecord, Runner, Case, Summary
|   |-- ansi.levy             # ANSI SGR builder, visible-width counter, padding
|   |-- ascii.levy            # ASCII boxes, trees, bars, badges, tables
|   |-- diff.levy             # String caret diff, multiline LCS diff, slice & hex diff
|   |-- assert.levy           # Soft (expect_*) & hard (require_*) assertions
|   |-- trap.levy             # Contained abort & contract-violation helpers
|   |-- prop.levy             # Deterministic PRNG, generators, shrinking, property runner
|   |-- snapshot.levy         # Golden file comparison & snapshot update mode
|   |-- report.levy           # Tree, Compact, Verbose, TAP v13, NDJSON, JUnit XML
|   `-- runner.levy           # Scoped execution: run, suite, test, table, matrix, fixtures
`-- tests/
    |-- core.levy             # Self-hosting suite: runner, filtering, suites, lifecycle
    |-- assertions.levy       # All expect_* / require_* & diff rendering tests
    |-- traps.levy            # spawn_contained abort & contract blame tests
    |-- properties.levy       # PRNG determinism, generators & shrinker tests
    `-- formatting.levy       # ANSI stripping, visible-width alignment & ASCII snapshots
```

### 2.1 Manifest (`std/testy/levy.toml`)

```toml
[package]
name = "testy"
version = "0.1.0"
kind = "lib"
entry = "src/lib.levy"
```

### 2.2 Facade Re-Exports (`std/testy/src/lib.levy`)

Consumers only ever need a single import:

```levy
import std::testy;
```

Internally, `src/lib.levy` re-exports the curated public API from each
submodule via `pub import src::<mod>::{...};` (matching the pattern established
in `examples/project/messages/src/lib.levy`). Submodules remain cleanly layered
with an acyclic import DAG:

```text
config ----+
           +---> ansi ---> ascii ---> diff ---+
arena -----+                                  +---> assert ---+
           +----------------------------------+               |
                                              +---> trap -----+---> runner ---> lib
                                              +---> prop -----+
                                              +---> snapshot -+
                                              +---> report ---+
```

---

## 3. Core Execution Model & Pure-Levy Memory Architecture

### 3.1 Why Direct-Style Scoped Execution Fits Levy v1

In Levy v1 (§3.11), function types `fn(A) -> R` may appear **only** as bounds
on generic parameters (`[F: fn(...)]`). Closures are monomorphized at compile
time and cannot be stored in structs, arrays, or locals.

Rather than fighting this rule, `std::testy` turns it into an architectural
strength: **direct-style scoped execution**.

```levy
import std::testy;

fn main() {
    testy::run_and_exit(testy::default_config(), |r| {
        testy::suite(r, "arithmetic", |r| {
            testy::test(r, "euclidean modulo is non-negative", |t| {
                testy::expect_eq(t, -7 % 3, 2);
                testy::expect_eq(t, 7 % -3, 1);
            });
        });
    });
}
```

Benefits of direct-style scoped execution in Levy:

- **Zero indirect calls**: Every `suite` and `test` closure is specialized
  directly in C11.
- **Lexical fixtures & `defer`**: Setup/teardown lives naturally in enclosing
  scopes and unwinds deterministically in LIFO order.
- **Capture-friendly**: Closures may borrow local test fixtures (`&const data`,
  `&mut_state`) without lifetime annotations or heap boxing.
- **Immediate streaming**: Test results can stream to stdout as each case
  completes while full failure details are buffered in data-stack arenas for the
  end-of-run failure dossier and summary table.

### 3.2 Data-Stack Arena Architecture (Obeying §3.3 & E0107)

Levy structs may contain **at most one** resizable field (`[+]T` / `[+-]T`), and
it must be the final field (§3.3). Furthermore, references into grow-shrink
`[+-]T` arrays cannot be stored in structs (E0107), whereas references into
**grow-only `[+]T`** arrays and fixed `[..N]T` buffers *can* be stored in
downward-passed context structs (as demonstrated in `examples/05_tree_walk.levy`
with `WalkCtx`).

`std::testy` adopts this exact **`WalkCtx` arena pattern**:

1. `testy::run` allocates all grow-only arenas as local variables on its own
   data stacks:
   - `text: [+]u8` — flat byte arena holding all suite names, test names,
     failure messages, expected/actual renderings, diffs, and diagnostic notes.
   - `records: [+]TestRecord` — fixed-size record per executed test case.
   - `failures: [+]FailureRecord` — fixed-size record per failed assertion.
   - `notes: [+]NoteRecord` — fixed-size record per user diagnostic note.
   - `suites: [..32]SuiteFrame` — bounded inline stack of active nested suites.
   - `line_buf: [+]u8` — reusable line scratch buffer for atomic `io::print`
     writes.
2. `Runner` is a **Fixed-size** context struct holding `&` mutable references to
   those arenas plus `Config` and live counters.
3. Because every string in `TestRecord`, `FailureRecord`, and `NoteRecord` is a
   16-byte `Span { start: i64, len: i64 }` into `text: &[+]u8`, all records are
   **Fixed-size**, randomly indexable (`records[i]`), zero-copy sliceable
   (`(*r.text)[span.start..span.start + span.len]`), and reclaimed in a single
   stack-watermark restore when `testy::run` returns.

```levy
pub struct Span {
    pub start: i64,
    pub len: i64,
}

pub enum TestStatus {
    Pass,
    Fail,
    Skip,
    Todo,
    XFail,      // Expected failure that failed as anticipated (counted green/ok)
    XPass,      // Expected failure that unexpectedly passed (fails the run)
    SnapUpdated,
}

pub enum FailKind {
    Assert,
    Eq,
    Ne,
    Order,
    Approx,
    StringDiff,
    BytesDiff,
    SliceDiff,
    Optional,
    Result,
    Handle,
    Trap,
    Contract,
    Property,
    Snapshot,
    Custom,
}

pub struct TestRecord {
    pub id: i64,
    pub depth: i64,
    pub status: TestStatus,
    pub suite_path: Span,       // e.g. "parser::expr"
    pub name: Span,             // test case display name
    pub reason: Span,           // skip/todo/xfail reason (len == 0 if none)
    pub tag: Span,              // optional tag filter label
    pub checks_run: i64,
    pub checks_failed: i64,
    pub fail_start: i64,        // slice range in failures[]
    pub fail_count: i64,
    pub note_start: i64,        // slice range in notes[]
    pub note_count: i64,
}

pub struct FailureRecord {
    pub kind: FailKind,
    pub label: Span,            // short assertion title, e.g. "expect_eq"
    pub message: Span,          // user message or primary diagnostic
    pub expected: Span,         // formatted expected value (optional)
    pub actual: Span,           // formatted actual value (optional)
    pub diff: Span,             // pre-rendered or raw diff payload (optional)
    pub hint: Span,             // actionable hint / replay seed (optional)
}

pub struct NoteRecord {
    pub key: Span,              // empty for plain note, non-empty for key=val
    pub val: Span,
}

pub struct SuiteFrame {
    pub name: Span,
    pub passed: i64,
    pub failed: i64,
    pub skipped: i64,
    pub todos: i64,
    pub xfailed: i64,
    pub xpassed: i64,
}

pub struct Runner {
    pub cfg: Config,
    records: &[+]TestRecord,
    failures: &[+]FailureRecord,
    notes: &[+]NoteRecord,
    text: &[+]u8,
    suites: &[..32]SuiteFrame,
    suite_depth: i64,
    total_checks: i64,
    halted: bool,               // set when fail_fast or max_failures triggers
}

pub struct Case {
    runner: &Runner,
    pub depth: i64,
    checks_run: i64,
    checks_failed: i64,
    fail_start: i64,
    note_start: i64,
    step_depth: i64,
    aborted: bool,
}

pub struct Summary {
    pub total: i64,
    pub passed: i64,
    pub failed: i64,
    pub skipped: i64,
    pub todos: i64,
    pub xfailed: i64,
    pub xpassed: i64,
    pub snap_updated: i64,
    pub assertions: i64,
    pub suites_run: i64,
}
```

> **Invariant**: Arena `text` is strictly append-only (`[+]u8`) during a run;
> it is never shrunk or cleared until `testy::run` returns. Every `Span` stored
> in `records`, `failures`, `notes`, and `suites` therefore satisfies
> `0 <= span.start && span.start + span.len <= r.text.len` for the entire
> lifetime of the run.

### 3.3 Soft (`expect_*`) vs Hard (`require_*`) Control Flow

Why not use `bail ... to run_case` inside `require_*`?
In Levy (§6.2), `bail expr to target` requires `target` to be statically
resolved and verified on *every* call path. Because `test` is a generic
function taking user closures and helper functions, targeting an internal
generic `testy` symbol with `bail` would leak internal symbols and forbid
reusable assertion helpers shared across tests.

Instead, `std::testy` uses **Levy's native error union (`T ! TestFail`) with `?`**:

```levy
pub enum TestFail { Failed }
```

- **Soft assertions (`expect_*`)** return `bool` (`true` on pass, `false` on
  fail). They record a `FailureRecord` into `t.runner.failures` and let the
  test continue so all mismatches in a case are reported together.
- **Hard assertions (`require_*`)** return `() ! TestFail` (or an unwrapped
  value `T ! TestFail` for `require_some`, `require_ok`, `require_err`!).
  Inside `testy::test_try(r, "name", |t| { ...; return Ok(()); })`, the user
  simply appends `?`:

```levy
testy::test_try(r, "parse config header", |t| {
    let raw = testy::require_ok(t, io::read_file("fixture.cfg"))?;
    let idx = testy::require_some(t, str::find(raw[..], "="))?;
    testy::require_gt(t, idx, 0)?;
    testy::expect_str_eq(t, raw[0..idx], "version");
    return Ok(());
});
```

- **Why this is ideal**:
  1. Every `defer` block in the test and its helper functions runs in exact
     LIFO order on failure.
  2. Helper functions can return `() ! testy::TestFail` (or `T ! testy::TestFail`)
     and compose naturally with `?`.
  3. Zero runtime panic/longjmp overhead; normal data-stack unwind.
  4. Plain `testy::test(r, "name", |t| { ... })` requires no `return Ok(())`
     boilerplate for tests that only use `expect_*` assertions (and also
     provides `testy::has_failed(t) -> bool` for manual early `return;`).

---

## 4. Powerful Feature Set & Public API Surface

### 4.1 Runner Configuration & Entry Points

```levy
pub enum ColorMode {
    Always,         // Emit ANSI SGR color sequences
    Never,          // Pure monochrome 7-bit ASCII (CI / log / golden output)
    HighContrast,   // Bright/bold palette for dark/light accessibility
}

pub enum OutputFormat {
    Tree,           // Default: structured ASCII tree + badges + failure boxes + summary
    Compact,        // Streaming dot/status matrix + failure dossier + summary
    Verbose,        // Tree + notes/steps/assertion counts even for passing tests
    Tap,            // TAP version 13 protocol (stdout)
    Jsonl,          // Structured NDJSON event stream (one JSON object per line)
    Quiet,          // Only failure boxes + final summary line
}

pub struct Config {
    pub title: [:]const u8 = "testy",
    pub color: ColorMode = ColorMode.Always,
    pub format: OutputFormat = OutputFormat.Tree,
    pub max_width: i64 = 80,            // Box & progress bar target width (60..140)
    pub filter: [:]const u8 = "",       // Substring match against "suite::test"
    pub exclude: [:]const u8 = "",      // Substring exclusion filter
    pub tag_filter: [:]const u8 = "",   // Run only tests matching this tag (if non-empty)
    pub fail_fast: bool = false,        // Halt remaining tests after first failure
    pub max_failures: i64 = 0,          // 0 = unlimited; halt after N failed tests
    pub show_notes_on_pass: bool = false,
    pub update_snapshots: bool = false, // Overwrite golden files on mismatch
    pub junit_path: [:]const u8 = "",   // Optional file path to emit JUnit XML report
    pub jsonl_path: [:]const u8 = "",   // Optional file path to emit NDJSON log
    pub default_seed: u64 = 0x9E37_79B9_7F4A_7C15,
}
```

#### Entry Functions

```levy
pub fn default_config() -> Config
pub fn plain_config() -> Config             // ColorMode.Never, OutputFormat.Tree
pub fn ci_config(title: [:]const u8) -> Config

// Run test body, print report, return Summary (caller decides exit code).
pub fn run[F: fn(&Runner)](cfg: Config, body: F) -> Summary

// Convenience: run with default_config().
pub fn run_default[F: fn(&Runner)](body: F) -> Summary

// Run and call `exit(1)` if any test failed or XPass occurred; `exit(0)` otherwise.
pub fn run_and_exit[F: fn(&Runner)](cfg: Config, body: F) -> never

// Helper for callers using `run(...)` directly.
pub fn summary_ok(s: &const Summary) -> bool
pub fn exit_for_summary(s: &const Summary) -> never
```

---

### 4.2 Suites, Cases, Steps, Lifecycle & Filtering

```levy
// Nested suites (up to 32 levels deep; automatic indentation & per-suite rollups).
pub fn suite[F: fn(&Runner)](r: &Runner, name: [:]const u8, body: F)

// Standard test case (soft assertions via expect_*).
pub fn test[F: fn(&Case)](r: &Runner, name: [:]const u8, body: F)

// Fallible test case (supports both expect_* and `require_*?`).
pub fn test_try[F: fn(&Case) -> () ! TestFail](r: &Runner, name: [:]const u8, body: F)

// Tagged test case (selectable via Config.tag_filter, e.g. "slow", "io", "fuzz").
pub fn test_tagged[F: fn(&Case)](r: &Runner, tag: [:]const u8, name: [:]const u8, body: F)

// Structured sub-steps inside a test case (indented breadcrumbs on failure or verbose).
pub fn step[F: fn(&Case)](t: &Case, name: [:]const u8, body: F)
pub fn step_try[F: fn(&Case) -> () ! TestFail](t: &Case, name: [:]const u8, body: F) -> () ! TestFail

// Lifecycle annotations:
pub fn skip(r: &Runner, name: [:]const u8, reason: [:]const u8)
pub fn todo(r: &Runner, name: [:]const u8, reason: [:]const u8)

// Expected failure: passes as [XFAIL] if body fails; fails as [XPASS] if body passes!
pub fn xfail[F: fn(&Case)](r: &Runner, name: [:]const u8, reason: [:]const u8, body: F)

// Conditional skip inside a running test body (marks test Skip if no failures yet).
pub fn skip_now(t: &Case, reason: [:]const u8) -> () ! TestFail

// Scoped RAII fixture: the fixture lives in a `var` local, `teardown` receives
// `&Ctx` (mutable, so it may clear/reset grow-only arenas) and is registered via
// `defer` so it ALWAYS runs; `body` receives `&const Ctx` (read-only view).
pub fn with_fixture[Ctx, S: fn() -> Ctx, T: fn(&Ctx), B: fn(&Runner, &const Ctx)](
    r: &Runner,
    setup: S,
    teardown: T,
    body: B,
)

// Stress/flakiness helper: runs a case N times, stopping on first failure with iteration #.
pub fn repeat[F: fn(&Case, i64)](r: &Runner, name: [:]const u8, times: i64, body: F)

// Diagnostic breadcrumbs attached to the active case (printed on failure or Verbose).
pub fn note(t: &Case, msg: [:]const u8)
pub fn log_kv[T](t: &Case, key: [:]const u8, val: T)
pub fn has_failed(t: &const Case) -> bool
```

---

### 4.3 Comprehensive Assertion Library

Every assertion comes in a **soft** `expect_*` form (returns `bool`, records
failure, keeps running) and a **hard** `require_*` form (returns `() ! TestFail`
or unwrapped `T ! TestFail`, short-circuits via `?`).

#### Boolean & Control

| Soft (`-> bool`) | Hard (`-> () ! TestFail`) | Behavior |
|---|---|---|
| `expect(t, cond, msg)` | `require(t, cond, msg)` | Fails with `msg` if `!cond` |
| `expect_true(t, cond)` | `require_true(t, cond)` | Fails with `expected true, got false` |
| `expect_false(t, cond)` | `require_false(t, cond)` | Fails with `expected false, got true` |
| `fail(t, msg)` | `fail_now(t, msg)` | Unconditionally records failure |

#### Generic Structural Equality & Ordering

Leverages Levy's built-in recursive structural `==`/`!=` and `str(...)`
debug-formatting for primitives, tuples, arrays, slices, structs, and enums:

| Soft (`-> bool`) | Hard (`-> () ! TestFail`) | Notes |
|---|---|---|
| `expect_eq[T](t, actual, expected)` | `require_eq[T](t, actual, expected)` | Fixed or copyable `T` |
| `expect_eq_msg[T](t, actual, expected, msg)` | `require_eq_msg[T](...)` | Adds custom context label |
| `expect_eq_ref[T](t, actual: &const T, expected: &const T)` | `require_eq_ref[T](...)` | Zero-copy compare for non-fixed structs/arrays |
| `expect_ne[T](t, actual, unexpected)` | `require_ne[T](t, actual, unexpected)` | Asserts `actual != unexpected` |
| `expect_lt[T](t, a, b)` / `expect_le[T]` | `require_lt[T]` / `require_le[T]` | Numeric ordering `<`, `<=` |
| `expect_gt[T](t, a, b)` / `expect_ge[T]` | `require_gt[T]` / `require_ge[T]` | Numeric ordering `>`, `>=` |
| `expect_in_range[T](t, v, lo, hi)` | `require_in_range[T](t, v, lo, hi)` | Closed interval `lo <= v && v <= hi` |

#### IEEE-754 Floating Point

```levy
pub fn expect_approx_f64(t: &Case, actual: f64, expected: f64, abs_eps: f64) -> bool
pub fn expect_approx_f32(t: &Case, actual: f32, expected: f32, abs_eps: f32) -> bool
pub fn expect_rel_approx_f64(t: &Case, actual: f64, expected: f64, rel_eps: f64) -> bool
pub fn expect_nan_f64(t: &Case, v: f64) -> bool        // v != v
pub fn expect_finite_f64(t: &Case, v: f64) -> bool     // !(v != v) && (v - v == 0.0)
// Plus require_* mirrors for each.
```

> **Note**: `expect_approx_f64` explicitly rejects `NaN` (fails cleanly with
> `actual = NaN` instead of passing vacuously) and computes `|actual - expected|`
> without depending on C `fabs` (`let d = actual - expected; if d < 0.0 { -d } else { d }`).

#### Strings & Raw Byte Slices (Diff-Powered)

| Soft (`-> bool`) | Diagnostic Rendered on Failure |
|---|---|
| `expect_str_eq(t, actual: [:]const u8, expected: [:]const u8)` | Single-line byte caret diff OR multiline unified LCS diff |
| `expect_str_ne(t, actual, unexpected)` | Shows matching slice |
| `expect_str_contains(t, haystack, needle)` | Shows haystack snippet + missing needle |
| `expect_str_not_contains(t, haystack, needle)` | Highlights first match offset with `^~~~` |
| `expect_str_starts_with(t, s, prefix)` | Highlights divergence offset at start |
| `expect_str_ends_with(t, s, suffix)` | Highlights divergence offset at tail |
| `expect_valid_utf8(t, s)` | Uses `std::str::is_valid_utf8` + pinpoints first invalid byte offset in hex |
| `expect_bytes_eq(t, actual: [:]const u8, expected: [:]const u8)` | 16-byte-per-row side-by-side hex + ASCII dump diff |

#### Slices & Arrays

```levy
pub fn expect_len[T](t: &Case, xs: [:]const T, want: i64) -> bool
pub fn expect_empty[T](t: &Case, xs: [:]const T) -> bool
pub fn expect_slice_eq[T](t: &Case, actual: [:]const T, expected: [:]const T) -> bool
pub fn expect_all[T, F: fn(&const T) -> bool](t: &Case, xs: [:]const T, pred: F, desc: [:]const u8) -> bool
pub fn expect_any[T, F: fn(&const T) -> bool](t: &Case, xs: [:]const T, pred: F, desc: [:]const u8) -> bool
```

On mismatch, `expect_slice_eq` prints length differences, the **first differing
index**, total mismatch count, and a 3-element context window around the
mismatch (`[i-1]`, `[i] <<<`, `[i+1]`).

#### Optionals (`T?`), Error Unions (`T ! E`), and Pools (`Pool[T]` / `T@`)

```levy
// Optionals
pub fn expect_some[T](t: &Case, opt: T?) -> bool
pub fn expect_none[T](t: &Case, opt: T?) -> bool
pub fn expect_some_eq[T](t: &Case, opt: T?, expected: T) -> bool
pub fn require_some[T](t: &Case, opt: T?) -> T ! TestFail       // Unwraps or fails!

// Error Unions
pub fn expect_ok[T, E](t: &Case, res: T ! E) -> bool
pub fn expect_err[T, E](t: &Case, res: T ! E) -> bool
pub fn expect_ok_eq[T, E](t: &Case, res: T ! E, expected: T) -> bool
pub fn expect_err_eq[T, E](t: &Case, res: T ! E, expected: E) -> bool
pub fn require_ok[T, E](t: &Case, res: T ! E) -> T ! TestFail   // Unwraps Ok or fails!
pub fn require_err[T, E](t: &Case, res: T ! E) -> E ! TestFail  // Unwraps Err or fails!

// Generational Pool Handles (M13)
pub fn expect_valid_handle[T](t: &Case, pool: &const Pool[T], h: T@) -> bool
pub fn expect_stale_handle[T](t: &Case, pool: &const Pool[T], h: T@) -> bool
```

---

### 4.4 Table-Driven & 2D Matrix Tests

Table-driven tests eliminate copy-pasted test boilerplate while giving every row
its own isolated `Case` record, failure box, and tree line:

```levy
// Runs `body` once per row in `rows`, naming each subcase via `label(&const row)`.
pub fn table[Row, L: fn(&const Row) -> [+]u8, B: fn(&Case, &const Row)](
    r: &Runner,
    suite_name: [:]const u8,
    rows: [:]const Row,
    label: L,
    body: B,
)

// Simpler variant: auto-labels rows as "#0", "#1", "#2", ...
pub fn table_indexed[Row, B: fn(&Case, &const Row)](
    r: &Runner,
    suite_name: [:]const u8,
    rows: [:]const Row,
    body: B,
)

// 2D Cartesian product over rows x cols, rendered as an ASCII pass/fail matrix grid!
pub fn matrix[A, B, LA: fn(&const A) -> [+]u8, LB: fn(&const B) -> [+]u8, F: fn(&Case, &const A, &const B)](
    r: &Runner,
    suite_name: [:]const u8,
    rows: [:]const A,
    cols: [:]const B,
    row_label: LA,
    col_label: LB,
    body: F,
)
```

---

### 4.5 Contained Abort & Contract Violation Testing (`src/trap.levy`)

One of Levy's most distinctive features (§7.2, M14) is `spawn_contained`: a
worker thread whose `abort(...)`, `assert`, contract violation, bounds failure,
overflow trap, or force-unwrap (`!`) terminates **only that worker** and returns
its exact diagnostic text via `handle.wait_msg(&msg)`.

`std::testy` wraps this into zero-boilerplate negative/trap testing:

```levy
pub enum ContractBlame {
    Any,            // Any runtime abort
    Requires,       // Function precondition (`requires`)
    Ensures,        // Function postcondition (`ensures`)
    EnsuresErr,     // Error postcondition (`ensures_err`)
    Refinement,     // Refinement type boundary check (`{ x: T | P }`)
    Invariant,      // Loop `invariant`
    Decreases,      // Loop `decreases` termination measure
    Assert,         // `assert` statement failure
    Bounds,         // Array/slice out-of-bounds trap
    Overflow,       // Signed integer overflow trap (debug profile)
    Unwrap,         // Force-unwrap `!` on `null` or `Err(...)`
    PoolStale,      // Stale/wrong-pool handle `T@` trap
}

// Joins contained worker; passes iff it aborted AND message contains `expected_substr`.
// Pass "" for `expected_substr` to match any abort message.
pub fn expect_abort(t: &Case, handle: Thread, expected_substr: [:]const u8) -> bool
pub fn require_abort(t: &Case, handle: Thread, expected_substr: [:]const u8) -> () ! TestFail

// Joins contained worker; passes iff it exited cleanly (`ok == true`).
pub fn expect_no_abort(t: &Case, handle: Thread) -> bool

// Joins contained worker; passes iff it aborted with matching Levy §12.6 blame kind.
pub fn expect_trap(t: &Case, handle: Thread, blame: ContractBlame) -> bool
pub fn expect_trap_containing(
    t: &Case,
    handle: Thread,
    blame: ContractBlame,
    expected_substr: [:]const u8,
) -> bool
```

Because `spawn_contained` runs an actual compiled `thread fn`, `testy` tests real
runtime traps in-process (under ASan/UBSan too!) with zero subprocess spawning.

---

### 4.6 Property-Based Testing & Automatic Shrinking (`src/prop.levy`)

`std::testy` includes a self-contained, deterministic property-based testing
engine written in pure Levy using wrapping arithmetic (`+%`, `*%`):

```levy
pub struct Rng {
    state: u64,
}

pub struct PropConfig {
    pub trials: i64 = 100,
    pub seed: u64 = 0,          // 0 = inherit Runner.cfg.default_seed
    pub max_shrinks: i64 = 128,
}

// Deterministic SplitMix64 + XorShift64* PRNG
pub fn rng_new(seed: u64) -> Rng
pub fn rng_u64(rng: &Rng) -> u64
pub fn rng_bool(rng: &Rng) -> bool
pub fn rng_i64_range(rng: &Rng, lo: i64, hi: i64) -> i64    // Inclusive [lo, hi]
pub fn rng_u8_range(rng: &Rng, lo: u8, hi: u8) -> u8
pub fn rng_f64_unit(rng: &Rng) -> f64                       // [0.0, 1.0)
pub fn rng_ascii_str(rng: &Rng, max_len: i64) -> [+]u8
pub fn rng_bytes(rng: &Rng, max_len: i64) -> [+]u8
pub fn rng_i64_array(rng: &Rng, max_len: i64, lo: i64, hi: i64) -> [+]i64

// General property runner (user draws values from &Rng; seed printed on failure).
pub fn prop[F: fn(&Case, &Rng)](
    r: &Runner,
    name: [:]const u8,
    cfg: PropConfig,
    body: F,
)

// Auto-shrinking specialized runners:
// Automatically binary-shrinks failing inputs toward 0 / empty slice!
pub fn for_all_i64[F: fn(&Case, i64)](
    r: &Runner,
    name: [:]const u8,
    lo: i64,
    hi: i64,
    cfg: PropConfig,
    body: F,
)

pub fn for_all_i64_pair[F: fn(&Case, i64, i64)](
    r: &Runner,
    name: [:]const u8,
    lo: i64,
    hi: i64,
    cfg: PropConfig,
    body: F,
)

pub fn for_all_bytes[F: fn(&Case, [:]const u8)](
    r: &Runner,
    name: [:]const u8,
    max_len: i64,
    cfg: PropConfig,
    body: F,
)

pub fn for_all_i64_slice[F: fn(&Case, [:]const i64)](
    r: &Runner,
    name: [:]const u8,
    max_len: i64,
    lo: i64,
    hi: i64,
    cfg: PropConfig,
    body: F,
)
```

#### Shrinking Algorithm (Pure Levy, Zero Heap)

1. **Edge-value seeding (trials 0..k)**: Before pure random sampling,
   `for_all_i64` deterministically probes high-value boundaries (`0`, `1`, `-1`,
   `lo`, `hi`, `lo + 1`, `hi - 1`); `for_all_bytes` probes `""`, single-byte,
   and max-length slices.
2. **Integer shrinking**: On first failure at `x`, performs binary search toward
   `0` (trying `0`, `x / 2`, then halving the failing interval while keeping the
   predicate failing), bounded by `cfg.max_shrinks`.
3. **Slice shrinking**: Two-phase delta debugging:
   - Phase 1: Drop halves/chunks (`len / 2`, prefixes, suffixes, individual
     elements) to minimize length.
   - Phase 2: Shrink each surviving element toward `0` (or `'a'` for ASCII).
4. **Reproducible failure report**: Displays `seed`, `trial`, `original input`,
   **`minimal shrunk input`**, `shrink steps`, and the exact one-line
   `PropConfig { seed: 0x..., .. }` hint to replay deterministically!

---

### 4.7 Golden / Snapshot File Testing (`src/snapshot.levy`)

Built directly on `std::io::read_file` and `std::io::write_file`:

```levy
pub fn expect_snapshot(t: &Case, path: [:]const u8, actual: [:]const u8) -> bool
pub fn require_snapshot(t: &Case, path: [:]const u8, actual: [:]const u8) -> () ! TestFail
```

- **Normal mode (`update_snapshots == false`)**:
  - Reads golden file at `path`.
  - If `IoErr.NotFound`: fails with actionable hint (`missing snapshot '<path>'; set update_snapshots = true to create`).
  - If contents differ: renders full multiline ASCII unified diff (`--- expected` / `+++ actual`) with line numbers and context.
- **Update mode (`update_snapshots == true`)**:
  - Writes `actual` to `path`, marks the test `TestStatus.SnapUpdated` (`[SNAP]`), and reports updated file count in the final summary.

---

### 4.8 Opt-In Parallel Suite Execution (via `std::thread` + `Queue[T]`)

Because `Runner` contains `&` references, `Runner` is intentionally **non-Flat**
and stays on the main thread — guaranteeing zero data races and zero interleaved
terminal output.

For CPU-heavy test suites, `std::testy` provides a **Flat worker protocol** so
users can run independent `thread fn` test jobs across
`thread::hardware_threads()` cores and stream their outcomes back to the main
`Runner` over a `Queue[WorkerOutcome]`:

```levy
pub struct WorkerOutcome {
    pub suite: [..64]u8,
    pub name: [..96]u8,
    pub passed: bool,
    pub checks: i64,
    pub detail: [..256]u8,
}

// Helper for inside a `thread fn` worker to pack a Flat outcome.
pub fn worker_pass(suite: [:]const u8, name: [:]const u8, checks: i64) -> WorkerOutcome
pub fn worker_fail(
    suite: [:]const u8,
    name: [:]const u8,
    checks: i64,
    detail: [:]const u8,
) -> WorkerOutcome

// Drains `count` results from `q` on the main thread, recording & rendering them cleanly.
pub fn collect_worker_results(r: &Runner, q: Queue[WorkerOutcome], count: i64)
```

All terminal writes remain strictly serialized on the main thread, keeping ANSI
escapes and ASCII boxes 100% tear-free.

---

## 5. Structured Output System: ANSI Colors & ASCII Art

A primary goal of `std::testy` is **crystal-clear, structured terminal output**
that reads effortlessly for humans and stays 100% portable across every
terminal, SSH session, CI log viewer, and piped text file.

### 5.1 Pure 7-Bit ASCII Character Grammar (`src/ascii.levy`)

`std::testy` uses **strictly printable 7-bit ASCII (`0x20..0x7E`)** for all
structural graphics — zero Unicode box-drawing characters that break under
non-UTF-8 locales or monospace fallback fonts.

| Element | ASCII Characters | Usage |
|---|---|---|
| Box corners & rules | `+`, `-`, `=`, `\|` | Banner headers, failure boxes, summary tables |
| Tree branches | `\|-- `, `` `-- ``, `\|   ` | Nested `suite` -> `test` -> `step` hierarchy |
| Status badges | `[PASS]`, `[FAIL]`, `[SKIP]`, `[TODO]`, `[XFAIL]`, `[XPASS]`, `[SNAP]` | Fixed-width aligned status tags |
| Feature badges | `[TRAP]`, `[PROP]`, `[TBL]`, `[MTX]` | Specialized test kind indicators |
| Progress / ratio bar | `[################!!~~]` | `#` pass, `!` fail, `~` skip/todo, `.` remaining |
| Diff markers | `---`, `+++`, `@@`, `-`, `+`, `~`, `^` | Expected/actual, unified hunks, inline carets |
| Diagnostic gutters | `\|`, `>`, `*`, `->` | Indented notes, failure callouts, shrink traces |
| Matrix cells | `.` (pass), `X` (fail), `-` (skip) | 2D `testy::matrix` summary grids |
| Compact stream | `.` (pass), `F` (fail), `S` (skip), `T` (todo), `x` (xfail), `X` (xpass) | High-density compact mode |

### 5.2 ANSI SGR Color Palette & Width-Aware Layout (`src/ansi.levy`)

Colors are built in pure Levy using hex escape `\x1b[` (ESC `0x1B`):

| Semantic Token | `ColorMode.Always` (ANSI SGR) | `ColorMode.HighContrast` | `ColorMode.Never` |
|---|---|---|---|
| `Reset` | `\x1b[0m` | `\x1b[0m` | `""` |
| `Bold` | `\x1b[1m` | `\x1b[1m` | `""` |
| `Dim` / Frame / Line# | `\x1b[90m` | `\x1b[37m` | `""` |
| `Pass` (`[PASS]`, `#`) | `\x1b[1;32m` (Bold Green) | `\x1b[1;92m` | `""` |
| `Fail` (`[FAIL]`, `!`) | `\x1b[1;31m` (Bold Red) | `\x1b[1;91m` | `""` |
| `Skip` (`[SKIP]`, `~`) | `\x1b[1;33m` (Bold Yellow) | `\x1b[1;93m` | `""` |
| `Todo` (`[TODO]`) | `\x1b[1;36m` (Bold Cyan) | `\x1b[1;96m` | `""` |
| `XFail` (`[XFAIL]`) | `\x1b[1;35m` (Bold Magenta) | `\x1b[1;95m` | `""` |
| `Suite` / Header | `\x1b[1;37m` (Bold White) | `\x1b[1;97m` | `""` |
| `Tag` / Kind Badge | `\x1b[34m` (Blue) | `\x1b[94m` | `""` |
| `DiffDel` (`-` expected) | `\x1b[31m` (Red) | `\x1b[91m` | `""` |
| `DiffAdd` (`+` actual) | `\x1b[32m` (Green) | `\x1b[92m` | `""` |
| `DiffCaret` (`^~~~`) | `\x1b[1;33m` (Bold Yellow) | `\x1b[1;93m` | `""` |
| `NoteKey` | `\x1b[36m` (Cyan) | `\x1b[96m` | `""` |

#### Visible-Width Alignment Guarantee

ANSI escape bytes must never corrupt box borders (`| ... |`) or right-aligned
columns. `src/ansi.levy` maintains a `StyledLine` helper (or `visible_len(s:
[:]const u8) -> i64` parser that skips `\x1b[...m` CSI sequences) so every box
row pads strictly by **visible ASCII column width**:

```levy
pub fn visible_len(s: [:]const u8) -> i64
pub fn pad_right(out: &[+]u8, s: [:]const u8, width: i64, fill: u8)
pub fn write_styled(out: &[+]u8, mode: ColorMode, style: Style, text: [:]const u8)
pub fn write_box_top(out: &[+]u8, mode: ColorMode, width: i64, border: u8)
pub fn write_box_row(out: &[+]u8, mode: ColorMode, width: i64, left: [:]const u8, right: [:]const u8)
pub fn write_bar(out: &[+]u8, mode: ColorMode, width: i64, pass: i64, fail: i64, skip: i64, total: i64)
```

Every emitted line is built into a local `[+]u8` buffer and flushed via a single
`io::println(buf[..])` call, which is atomic per OS write in `std::io`.

---

### 5.3 Rendered Output Mockups

#### A. Default Structured Tree Report (`OutputFormat.Tree`)

```text
+==============================================================================+
|  TESTY :: levy/std-suite                            [format: tree | ascii]   |
+==============================================================================+

SUITE std::str
  |-- [PASS] trim strips ASCII whitespace                             (3 checks)
  |-- [PASS] split preserves empty trailing field                     (4 checks)
  |-- [PASS] parse_i64 handles boundaries                             (6 checks)
  `-- [FAIL] normalize header line                                    (1/3 fail)

SUITE std::arr
  |-- SUITE sort
  |   |-- [PASS] empty and singleton slices                           (2 checks)
  |   |-- [PASS] [PROP] idempotent & non-decreasing (100 trials)    (200 checks)
  |   `-- [SKIP] bench 1M elements (reason: tag "slow" excluded)
  `-- [TODO] stable merge sort (reason: planned for v1.1)

SUITE contracts & traps
  |-- [PASS] [TRAP] deposit rejects negative amount (blame: requires) (1 check)
  |-- [PASS] [TRAP] slice bounds trap captured safely (blame: bounds) (1 check)
  `-- [XFAIL] overflow in release wrap check (reason: tracked #412)

+------------------------------------------------------------------------------+
|  FAILURES (1)                                                                |
+------------------------------------------------------------------------------+

  [1] std::str :: normalize header line
  +----------------------------------------------------------------------------+
  | FAIL #1  expect_str_eq                                                     |
  |   diff (first mismatch at byte 11):                                        |
  |     expected (-): "Content-Type: text/plain"                               |
  |     actual   (+): "Content-type: text/plain"                               |
  |                   ------------^                                            |
  |                                                                            |
  |   notes:                                                                   |
  |     * input = "  content-type: text/plain\r\n"                             |
  |     * stage = "canonicalize_key"                                           |
  +----------------------------------------------------------------------------+

+==============================================================================+
|  RESULT: [FAIL]   [#######################!!~~]  70.0% pass                  |
+------------------------------------------------------------------------------+
|  Tests  : 10 total |  7 passed |  1 failed |  1 skipped |  1 todo | 1 xfail  |
|  Checks : 220 run  | 219 ok    |  1 failed |  suites: 4                      |
+==============================================================================+
```

*(When `ColorMode.Always` is active: `[PASS]` and `#` render bold green; `[FAIL]`
and `!` bold red; `[SKIP]`/`~` bold yellow; `[TODO]` bold cyan; `[XFAIL]` bold
magenta; box borders dim gray; `-` red, `+` green, `^` bold yellow.)*

#### B. Multiline Unified Diff, Slice Diff, Hex Diff & Property Shrink Trace

**Multiline String / Snapshot Diff (`expect_str_eq` / `expect_snapshot`)**:

```text
  | FAIL #1  expect_snapshot ("tests/snapshots/lexer_basic.snap")              |
  |   --- expected (4 lines)                                                   |
  |   +++ actual   (4 lines)                                                   |
  |   @@ -1,4 +1,4 @@                                                          |
  |     1 | KW_FN "fn"                                                         |
  |     2 | IDENT "main"                                                       |
  |   - 3 | INT "42"                                                           |
  |   + 3 | INT "43"                                                           |
  |     4 | EOF ""                                                             |
  |   hint: re-run with Config { update_snapshots: true, .. } to accept        |
```

**Slice Element Diff (`expect_slice_eq`)**:

```text
  | FAIL #1  expect_slice_eq (len: expected 5, actual 5; 1 mismatch)           |
  |   context around index 2:                                                  |
  |     [1]   expected: 10         actual: 10                                  |
  |     [2] > expected: 20         actual: 25        <<< MISMATCH              |
  |     [3]   expected: 30         actual: 30                                  |
```

**Binary Byte Hex + ASCII Diff (`expect_bytes_eq`)**:

```text
  | FAIL #1  expect_bytes_eq (first diff at offset 0x0004)                     |
  |   offset  expected bytes                    | actual bytes                 |
  |   0000:   4c 65 76 79 20 76 31 00           | 4c 65 76 79 20 76 32 00      |
  |           .  .  .  .  .  .  ^  .            | |Levy v1.| vs |Levy v2.|     |
```

**Property-Based Shrinking Failure (`for_all_i64_slice`)**:

```text
  | FAIL #1  [PROP] sort preserves sum                                         |
  |   failed on trial 14 / 100  (shrunk in 9 steps)                            |
  |     original input : [8421, -301, 0, 99123, -44, 17]                       |
  |     minimal  input : [1, -1]                                               |
  |     assertion      : expect_eq -> expected 0, actual 1                     |
  |   replay: PropConfig { seed: 0x9e3779b97f4a7c15, trials: 100, .. }         |
```

#### C. 2D Matrix Grid (`testy::matrix`)

```text
SUITE parser :: operator matrix [MTX]
  +----------+------+------+------+------+
  | lhs\rhs  |  i8  | i32  | i64  |  u64 |
  +----------+------+------+------+------+
  | add      |  .   |  .   |  .   |  .   |
  | sub      |  .   |  .   |  .   |  .   |
  | mod      |  .   |  X   |  .   |  .   |
  +----------+------+------+------+------+
  legend: '.' pass  'X' fail  '-' skip   (11/12 passed)
```

#### D. Compact Mode (`OutputFormat.Compact`)

```text
testy :: compiler-core  [compact]
  ........F..S...T....x...............   (36 tests)

  [1] lexer :: multiline dedent  (expect_str_eq)
      expected (-): "hello\nworld"
      actual   (+): "hello\n  world"

[FAIL] 32 passed, 1 failed, 1 skipped, 1 todo, 1 xfail  (184 checks)
```

#### E. Machine-Readable Formats (`Tap`, `Jsonl`, `Junit`)

- **TAP v13 (`OutputFormat.Tap`)**:
  ```text
  TAP version 13
  ok 1 - std::str :: trim strips ASCII whitespace
  not ok 2 - std::str :: normalize header line
    ---
    kind: StringDiff
    expected: "Content-Type: text/plain"
    actual: "Content-type: text/plain"
    ...
  ok 3 - std::arr :: bench 1M elements # SKIP tag "slow" excluded
  1..3
  ```
- **NDJSON (`OutputFormat.Jsonl` or `Config.jsonl_path`)**:
  One self-contained JSON object per line (`run_start`, `suite_start`,
  `test_end`, `failure`, `run_end`), serialized in pure Levy with RFC 8259
  string escaping (`\"`, `\\`, `\n`, `\r`, `\t`, `\u00XX`).
- **JUnit XML (`Config.junit_path`)**:
  Written on run completion via `std::io::write_file` with standard
  `<testsuites>`, `<testsuite>`, `<testcase>`, `<failure>`, and `<skipped>`
  elements (with XML entity escaping `&amp;`, `&lt;`, `&gt;`, `&quot;`).

---

## 6. End-to-End Usage Examples (Idiomatic Pure Levy)

### 6.1 Standard Unit Tests, Nested Suites, Fixtures & Hard `require_*`

```levy
import std::testy;
import std::str;
import std::arr;

struct CounterFixture {
    data: [+]i32,
}

fn main() {
    let cfg = testy::Config {
        title: "collections",
        color: testy::ColorMode.Always,
        ..
    };

    testy::run_and_exit(cfg, |r| {
        testy::suite(r, "std::arr", |r| {
            testy::with_fixture(
                r,
                || CounterFixture { data: [3, -1, 3, 0, 2] },
                |fx| fx.data.clear(),
                |r, fx| {
                    testy::test_try(r, "sort & find", |t| {
                        var copy_xs = copy(fx.data);
                        arr::sort(copy_xs[..], |a, b| *a < *b);
                        let want: [i32; 5] = [-1, 0, 2, 3, 3];
                        testy::expect_slice_eq(t, copy_xs[..], want[..]);

                        let idx = testy::require_some(
                            t,
                            arr::find(copy_xs[..], |x| *x == 3),
                        )?;
                        testy::expect_eq(t, idx, 3);
                        return Ok(());
                    });
                },
            );
        });
    });
}
```

### 6.2 Table-Driven Tests, Contained Traps & Property-Based Shrinking

```levy
import std::testy;
import std::str;

struct ParseRow {
    input: [:]const u8,
    expected: i64,
}

fn checked_div(a: i64, b: i64) -> i64
    requires b != 0
{
    return a / b;
}

thread fn trap_div_zero() {
    let _ = checked_div(10, 0);
}

fn main() {
    testy::run_and_exit(testy::default_config(), |r| {
        let rows: [ParseRow; 3] = [
            ParseRow { input: "0", expected: 0 },
            ParseRow { input: "-42", expected: -42 },
            ParseRow { input: "9001", expected: 9001 },
        ];
        testy::table(
            r,
            "str::parse_i64",
            rows[..],
            |row| str("parse(\"", row.input, "\")"),
            |t, row| {
                testy::log_kv(t, "raw", row.input);
                testy::expect_ok_eq(t, str::parse_i64(row.input), row.expected);
            },
        );

        testy::suite(r, "contracts", |r| {
            testy::test(r, "checked_div rejects zero divisor", |t| {
                let h = spawn_contained trap_div_zero();
                testy::expect_trap(t, h, testy::ContractBlame.Requires);
            });
        });

        testy::suite(r, "properties", |r| {
            let pcfg = testy::PropConfig { trials: 200, .. };
            testy::for_all_i64_pair(r, "euclidean mod in [0, |b|)", -1000, 1000, pcfg, |t, a, b| {
                if b == 0 {
                    return;
                }
                let rem = a % b;
                let abs_b = if b < 0 { -b } else { b };
                testy::expect_in_range(t, rem, 0, abs_b - 1);
            });
        });
    });
}
```

---

## 7. Compiler Integration, Extensions & Implementation Roadmap

### 7.1 What Works Today in Levy v1 (M0–M20)

Nearly every building block of `std::testy` already works in the current `levyc`
compiler:

- Multi-file `std/<name>/` packages with `levy.toml` and `pub import` re-exports
  (`M19` / `M20`).
- Generic functions `[T, F: fn(...)]` with monomorphized compile-time closures
  (`M10`).
- Structural `==`/`!=` on generic `T` (deferred to monomorphization) and
  recursive debug formatting in `str`/`format` (`M6` / `M16`).
- Fixed context structs holding `&[+]T` arena references (`M8`, `§10.5`).
- Struct field defaults and `..` literal completion (`M6`).
- `T?`, `T ! E`, `?`, `??`, `defer`, `exit(code)`, `std::io`, `std::str`,
  `std::arr`, `std::thread`, `Queue[T]`, `Pool[T]`, and `spawn_contained` +
  `wait_msg` (`M9`, `M13`, `M14`, `M16`).
- String `\x1b` ANSI escapes (`M1`).
- `levyc test` discovery of `tests/**/*.levy` per package and `[workspace]`
  monorepo member selection (`M21`).

### 7.2 Minimal Compiler Prerequisites (2 Small Touchpoints)

Only **two** small compiler changes are needed to ship `import std::testy;` as a
first-class standard library module:

1. **Register `"testy"` in the module loader**:
   - File: `crates/levy-sema/src/loader.rs`
   - Update `BUILTIN_STD_MODULES`:
     ```rust
     pub const BUILTIN_STD_MODULES: &[&str] = &["io", "str", "arr", "thread", "testy"];
     ```
2. **Allow `Ty::TypeParam` in `is_printable` prior to monomorphization**:
   - File: `crates/levy-sema/src/check_expr.rs` (`fn is_printable`)
   - Today `is_printable` checks concrete types immediately while checking a
     generic template body, which rejects `str(actual)` inside
     `pub fn expect_eq[T](t: &Case, actual: T, expected: T)`.
   - Accepting `Ty::TypeParam { .. }` in `is_printable` during template checking
     (and re-checking concrete substituted types during monomorphization, just
     like `BinOp::Eq` already does) enables generic value rendering across all
     of `std::testy` (`expect_eq`, `expect_slice_eq`, `log_kv`, `expect_some`,
     `expect_ok`, etc.).

*(Also update `std/README.md` and `crates/levyc/tests/m20.rs` so `std/testy` is
built in both debug and release profiles and exercised by `cargo test -p levyc
--test m20`.)*

### 7.3 Optional Future Enhancements (v1.1 — Strictly Non-Blocking)

To keep v1.0 100% pure Levy with zero new C runtime symbols, the following are
deferred to v1.1 once their corresponding std modules exist:

- **Wall-clock timing column (`ms`/`us`)**: Once `std::time::monotonic_ns()`
  exists, `TestRecord` adds `elapsed_ns: i64` and renders right-aligned timing
  badges (`1.4ms`) alongside check counts. In v1.0, check counts `(N checks)`
  fill that column cleanly without placeholder zeros.
- **Automatic TTY / `NO_COLOR` detection**: Once `std::env` / `std::io::is_tty()`
  exists, add `ColorMode.Auto` that respects `NO_COLOR`, `FORCE_COLOR`, and
  `isatty(STDOUT_FILENO)`.
- **Structured test aggregation**: `levyc test` compiles and runs each
  `tests/**/*.levy` file and reports per-file pass/fail; merging Testy suite
  records across files via `OutputFormat.Jsonl` remains a future enhancement.
- **Source location intrinsics (`__file__`, `__line__`)**: When added to Levy,
  `FailureRecord` can automatically display `--> file.levy:42` without manual
  labels.

### 7.4 Phased Implementation Roadmap

| Phase | Scope | Deliverables & Verification |
|---|---|---|
| **Phase 1: Core + ASCII/ANSI Engine** | Loader & `is_printable` prerequisites; `config`, `arena`, `ansi`, `ascii`, `runner`, `report` (Tree + Compact + Quiet) | `levyc check std/testy`, `levyc build std/testy --release`, self-hosted `tests/core.levy` and `tests/formatting.levy` verified under GCC+Clang ASan/UBSan |
| **Phase 2: Rich Assertions & Diffs** | `assert` (`expect_*`/`require_*` for bool, eq, order, float, str, bytes, slice, opt, err, pool) + `diff` (caret, LCS multiline, slice window, hex dump) | `tests/assertions.levy` verifying both passing paths and golden monochrome diff renderings |
| **Phase 3: Levy Superpowers** | `trap` (`spawn_contained` + `ContractBlame`), `prop` (PRNG, generators, auto-shrinking), `snapshot`, `table` & `matrix`, `WorkerOutcome` parallel collector | `tests/traps.levy` (`--contracts=full`), `tests/properties.levy` (deterministic seed + shrink verification) |
| **Phase 4: Exporters & Stdlib Adoption** | `Tap`, `Jsonl`, `Junit` exporters; migrate or add `testy` suites alongside `std/{arr,io,str,thread}/tests/` and integrate into `m20` | `cargo test --workspace` + `./tools/run_tests.sh` green |
