# Advanced Levy patterns

## Contracts and refinements

Validate untrusted input with ordinary control flow and errors. Use contracts
for programmer obligations. `requires` and parameter refinements check the
caller. `ensures` describes a successful result. Write `old(expr)` in a
postcondition for a snapshot from entry. If the function has `ensures` and
can exit with an error, describe that path with `ensures_err` too.

```levy
type Percent = { n: i32 | n >= 0 && n <= 100 };

fn remaining(used: Percent) -> i32
    ensures result >= 0 && result + used == 100
{
    return 100 - used;
}

fn count_down(start: i32) -> i32
    requires start >= 0
    ensures result == 0
{
    var n = start;
    while n > 0
        invariant n >= 0
        decreases n
    {
        n -= 1;
    }
    return n;
}

fn main() {
    let left = remaining(75);
    let end = count_down(left);
    assert left == 25 && end == 0;
}
```

- Keep predicates pure. `pure fn` can also run in ordinary code. Reserve
  `spec fn` for specifications. For tests, evaluate an unannotated helper
  first: `let same = str::eq(a, b); assert same;`.
- `result` belongs in `ensures`; `err` belongs in `ensures_err`, for example
  `ensures_err MathErr.DivZero => err == MathErr.DivZero`. For a loop with
  `invariant`, provide a nonnegative integer `decreases` expression that gets
  strictly smaller each iteration. Keep refinement predicates simple; v1
  excludes quantifiers in types.
- `full` includes postconditions, loop checks and local refinements.
  `requires` keeps entry checks. `off` disables runtime contracts; `assert`
  still runs in all three modes. `prove` reports E0809 in v1.

## Pools and recursion

For linked structures, own a `Pool[T]` in an outer scope, use fixed-size
records and store `T@` handles. A nullable link is `T@?`. After deletion,
use `get` or `valid` when a handle might be stale. `pool[h]` and `free(h)`
abort on invalid handles. Finish using borrowed elements before freeing.

```levy
struct Node { value: i32, next: Node@? }

fn main() {
    var nodes = Pool.[Node].new();
    let tail = nodes.alloc(Node { value: 9, next: null });
    let head = nodes.alloc(Node { value: 4, next: tail });
    if let Some(h) = nodes[head].next {
        if let Some(node) = nodes.get(h) {
            assert node.value == 9;
        }
    }
    nodes.free(tail);
    let stale = !nodes.valid(tail);
    assert stale;
}
```

Use `recursive fn` for a recursive traversal. Keep only fixed-size locals
live across recursive calls. Put a growable scratch buffer in the caller,
pass it by reference, save its length on entry and truncate to that mark
after the last use of each view.

## Workers and queues

Use a non-generic `thread fn` returning unit. The worker has its own copy of
mutable globals. Send flat data: no references, slices, pools or `c_ptr` at
any depth. Use an owned byte buffer for text. Decide how many messages are
expected and how workers stop before adding a blocking receive.

```levy
import std::io;

thread fn worker(out: Queue[i32]) {
    let sent = out.put(42);
    assert sent;
}

fn main() {
    let replies = Queue.[i32].bounded(1);
    let task = spawn worker(replies);
    let answer = replies.get();
    let ok = task.wait();
    assert ok && answer == 42;
    io::println(str(answer));
}
```

`put` can return `false` on a full or closed queue. `get` blocks; `poll()`
and `get_timeout(ms)` return `T?`. For split endpoints, use
`let (tx, rx) = Sender.[i32].new();`, `tx.send(n)` and `rx.recv()`.
Passing an endpoint by value moves it. Join workers with `wait()`. For
`spawn_contained`, use `wait_msg(&out)` with a `[+]u8` buffer and handle
failure before assuming the worker sent a message.

## C interop

Call C with `extern fn abs(x: i32) -> i32;` or name a library with
`extern "m" fn hypot(x: f64, y: f64) -> f64;`. Use `extern struct` for C
layout. Keep `c_ptr` opaque. Check each signature against the C declaration;
Levy byte slices carry a length and do not promise a trailing zero.

To expose a Levy library to C, declare an `export fn` or give the function
an explicit symbol: `export "score_passed" fn passed(score: i32, cutoff: i32) -> bool { return score >= cutoff; }`.
Generate the header with `levyc build --header scores.h` from the library
root. Compile a small C caller against that header, the generated object,
`levy_rt.c` and `levy_contract.c` plus required link libraries. Verify both
the return value and any modified output buffers. Avoid callbacks and enums
at the v1 ABI boundary. `pub` controls visibility to Levy callers.
