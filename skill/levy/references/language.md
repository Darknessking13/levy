# Choosing Levy types and control flow

## Function and data shapes

Use `snake_case` for functions and locals, `PascalCase` for types and variants,
and `UPPER_CASE` for shared constants. Write `fn name(arg: T) -> U { ... }`.
Omit `-> U` for unit `()`. A final expression without `;` supplies a block's
value. Use `return value;` for early exits. Keep executable statements inside
functions.

```levy
import std::io;

struct Reading { value: i32, valid: bool }
enum Status { Missing, Below(i32), Ready }

fn classify(r: Reading, minimum: i32) -> Status {
    if !r.valid { return Status.Missing; }
    if r.value < minimum { return Status.Below(r.value); }
    return Status.Ready;
}

fn main() {
    let sample = Reading { value: 4, valid: true };
    match classify(sample, 5) {
        Status.Missing => io::println("missing"),
        Status.Below(n) => io::println(str("low: ", n)),
        Status.Ready => io::println("ready"),
    }
}
```

Match exhaustively. Guards such as `Status.Below(n) if n < 0` still need a
fallback for that variant. Use `_` only when all remaining cases have the
same meaning. For a pair, return `(a, b)` and bind `let (x, y) = pair;`.

## Choose storage by the operation

| Need | Type | Typical use |
| --- | --- | --- |
| Exactly N fixed-size elements | `[T; N]` | `let xs: [i32; 3] = [1, 2, 3];` or `[0; 3]` |
| At most N, variable length | `[..N]T` | `var tag: [..16]u8 = [];` Check capacity before appending. |
| Frozen length decided at runtime | `[]T` | Construct once. Iterate variable-size elements sequentially. |
| Growable output | `[+]T` | `var out: [+]i64 = [];` then `out.push(n);` or `out.append(xs);` |
| Scratch stack of fixed elements | `[+-]T` | Mark `buf.len`, push work, finish using views, `buf.truncate(mark);` |
| Read or edit existing elements | `[:]const T` or `[:]T` | Pass `xs[..]`, `xs[start..end]` or `xs[start..]`. |
| Change the caller's buffer length | `&[+]T` | Pass `&out` from a `var` binding. |

- `for value, index in xs` binds the element first and the `i64` index second.
  Fixed elements are copied. Use `for &x in xs { *x += 1; }` for in-place
  edits on mutable elements. `0..n` excludes `n`; `1..=n` includes `n`.
- `&x` requires mutable storage. `&const x` borrows read-only. Use `*p` for
  scalar reads and writes; fields, methods and indexing dereference automatically.
- A slice borrows its backing value. Keep that owner in an enclosing scope.
  `copy(slice)` still refers to the same elements. To own a range, append it
  to a fresh buffer and return the buffer. `copy(buffer)` explicitly clones a
  non-fixed owner; prefer a borrow when the caller keeps ownership.
- Use every live view before shrinking or replacing its source. Keep views
  into `[+-]T` local. A struct or tuple may have one resizable field, last;
  keep multiple builders in the caller and pass references to them.

```levy
import std::io;

fn add_positive(out: &[+]i32, input: [:]const i32) {
    for n in input {
        if n > 0 { out.push(n); }
    }
}

fn main() {
    let source = [5, -2, 0, 3];
    var kept: [+]i32 = [];
    add_positive(&kept, source[..]);
    io::println(str(kept));
}
```

## Numeric operations

Use `var total: i64 = 0;` with `i64` inputs. Typed integer widths and signs
must agree. Widen before computing: `(x as i64) * (y as i64)`. A signed
overflow can trap in debug and wrap in release. For integers use `to.[u8](n)`
for a checked cast, `wrap.[u8](n)` for deliberate wrapping, and `+%`, `-%`,
`*%` for wrapping arithmetic. Validate external numbers before narrowing.
Division truncates toward zero and `%` is Euclidean. Guard zero divisors.

## Errors and cleanup

- For absence use `if let Some(i) = pos { ... }`, `match` or a meaningful
  fallback such as `pos ?? return null`. Never interpret a missing index as 0.
- Use `enum LoadErr { Missing, Invalid }` and `T ! LoadErr` when the cause
  matters. Return `Ok(value)` or `Err(LoadErr.Invalid)`. Match to translate
  another module's error into your own. Use `?` only if the enclosing function
  returns an optional for `null`, or an error union with the **same** error type
  for `Err`. See the [parsing library](../examples/scores/src/lib.levy).
- Use `defer cleanup();` for scope cleanup on normal exits, `?` and `bail`.
  Deferred actions run in reverse order. Keep jumps and propagation out of
  cleanup. Aborts bypass cleanup. Use `bail value to target;` only when every
  route to this code passes through an active `target` in the same thread.

## Generic functions and callbacks

Declare `fn id[T](x: T) -> T { return x; }`. Prefer inference. Explicit calls
take a dot: `id.[i64](7)`. Express fixed lengths as `const N: usize` and pass
`const` in an explicit instantiation. Closures can capture locals but cannot
escape into a variable, field, array or function result. Use a generic callable
constraint for a callback and an enum with `match` for stored alternatives.

```levy
fn fill[T, const N: usize](x: T) -> [T; N] { return [x; N]; }

fn twice[T, F: fn(T) -> T](x: T, f: F) -> T { return f(f(x)); }

fn main() {
    let xs = fill.[i32, const 3](4);
    let step = 2;
    let n = twice(xs[0], |x| x + step);
    assert n == 8;
}
```
