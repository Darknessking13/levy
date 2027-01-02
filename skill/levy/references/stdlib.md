# Levy v1 standard library

Import modules individually, for example `import std::str;`. In a compiler
checkout, inspect `std/<name>/src/lib.levy` for public declarations and
`std/<name>/tests/` for local usage. Avoid private `__levy_*` runtime hooks.

## Bytes, text and parsing

- A literal like `"abc"` has type `[:]const u8`. Indexing yields a byte.
  `s.len`, `str::len(s)` and `str::find(s, pattern)` use byte units. Verify
  `str::is_valid_utf8(s)` when input must be text. Keep slice boundaries on
  whole code points if preserving UTF-8 matters.
- Compare with `str::eq(a, b)`. Other queries: `str::starts_with(s, prefix)`,
  `str::ends_with(s, suffix)`, `str::contains(s, pattern)`. `str::find`
  returns `i64?`; pass a byte slice like `"="` as its pattern.
- `str::trim(s)` borrows a sub-slice. `str::words(s)` splits on ASCII
  whitespace, skipping empty words. `str::split(s, ',')` takes one `u8` and
  preserves empty fields. Both produce `[+][:]const u8`; keep `s` alive.
- `str::parse_i64(s)` and `str::parse_f64(s)` return `i64 ! str::ParseErr`
  and `f64 ! str::ParseErr`. Trim surrounding whitespace where appropriate.
  Error variants are `Empty`, `InvalidDigit` and `Overflow`.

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

## Output and files

`io::print(s)`, `io::println(s)` and `io::eprintln(s)` each take one byte
slice. The built-in `str("x=", x)` builds `[+]u8`. `format(&out, "x=", x)`
appends to an existing `var out: [+]u8`. Both concatenate arguments directly;
there are no `{}` placeholders. Match an optional or error union before printing.

| Call | Result |
| --- | --- |
| `io::read_file(path)`, `io::read_line()` | `[+]u8 ! io::IoErr` |
| `io::write_file(path, data)`, `io::append_file(path, data)` | `() ! io::IoErr` |

Use `match` with `Ok(data)` or `Ok(())`, `Err(io::IoErr.NotFound)`,
`Err(io::IoErr.PermissionDenied)` and a fallback. Other variants are
`IoFailure` and `InvalidUtf8`. The current runtime strips the newline and
returns an empty successful line at clean EOF. A loop that stops only on
`Err` can run forever. Read a known number of lines, define an empty-line
terminator, or read the file if blank lines must be preserved.

## Array algorithms

`arr::find` returns an optional index. `arr::filter` and `arr::map` build
new arrays. `arr::fold` starts from a value of the accumulator type.
Callbacks receive each element by `&const T`. `arr::sort` takes a mutable
slice and a strict less-than predicate. `arr::swap(&a, &b)` swaps two values.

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

## Thread utilities

`import std::thread;` exposes `thread::hardware_threads()` returning `i64`
and `thread::sleep_ms(ms)` taking `i64`. For workers and message passing,
use the [language's concurrency primitives](advanced.md#workers-and-queues).

## Test suites

Use `import std::testy;` in an executable test. Call
`testy::run_and_exit(testy::plain_config(), |r| { ... });` and put soft
checks in `testy::test(r, "name", |t| { testy::expect_eq(t, actual, expected); });`.
For early returns use `testy::test_try`, `testy::require_ok(t, result)?` and
`return Ok(());`. See `std/testy/tests/` and `std/testy/DESIGN.md` in the
compiler checkout for tables, properties, snapshots and contained traps.
